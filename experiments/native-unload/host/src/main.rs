use libloading::os::unix::{Library, RTLD_LOCAL, RTLD_NOW};
use serde::Serialize;
use std::ffi::c_void;
use std::os::raw::c_int;
use std::path::{Path, PathBuf};

#[repr(C)]
#[derive(Clone, Copy)]
struct PluginApi {
    init: unsafe extern "C" fn() -> *mut c_void,
    run: unsafe extern "C" fn(*mut c_void, u32, usize) -> c_int,
    destroy: unsafe extern "C" fn(*mut c_void),
}

#[derive(Debug, Clone, Serialize)]
struct Metrics {
    rss_kb: u64,
    private_dirty_kb: u64,
    maps_contains_plugin: bool,
}

#[derive(Debug, Clone, Serialize)]
struct Sample {
    iteration: usize,
    run_status: c_int,
    before: Metrics,
    after: Metrics,
}

#[derive(Debug, Serialize)]
struct Report {
    plugin: String,
    mode: u32,
    size: usize,
    iterations: usize,
    trim: bool,
    nodelete: bool,
    rss_delta_kb: i64,
    private_dirty_delta_kb: i64,
    maps_after: bool,
    samples: Vec<Sample>,
}

struct Args {
    plugin: PathBuf,
    mode: u32,
    size: usize,
    iterations: usize,
    trim: bool,
    nodelete: bool,
    out: Option<PathBuf>,
}

fn parse_args() -> Result<Args, String> {
    let mut args = std::env::args().skip(1);
    let mut plugin = PathBuf::from("target/release/libclevis_unload_plugin.so");
    let mut mode = 0;
    let mut size = 1024 * 1024;
    let mut iterations = 100;
    let mut trim = false;
    let mut nodelete = false;
    let mut out = None;

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--plugin" => {
                plugin = PathBuf::from(args.next().ok_or("--plugin requires a path")?);
            }
            "--mode" => {
                mode = args
                    .next()
                    .ok_or("--mode requires a number")?
                    .parse()
                    .map_err(|_| "invalid mode")?;
            }
            "--size" => {
                size = args
                    .next()
                    .ok_or("--size requires a number")?
                    .parse()
                    .map_err(|_| "invalid size")?;
            }
            "--iterations" => {
                iterations = args
                    .next()
                    .ok_or("--iterations requires a number")?
                    .parse()
                    .map_err(|_| "invalid iterations")?;
            }
            "--trim" => trim = true,
            "--nodelete" => nodelete = true,
            "--out" => {
                out = Some(PathBuf::from(args.next().ok_or("--out requires a path")?));
            }
            "--help" | "-h" => {
                println!("usage: clevis-unload-host --plugin PATH [--mode N] [--size BYTES] [--iterations N] [--trim] [--nodelete] [--out FILE]");
                std::process::exit(0);
            }
            other => return Err(format!("unknown argument: {other}")),
        }
    }

    Ok(Args {
        plugin,
        mode,
        size,
        iterations,
        trim,
        nodelete,
        out,
    })
}

fn status_kb(key: &str) -> u64 {
    let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    for line in status.lines() {
        if let Some(rest) = line.strip_prefix(key) {
            return rest
                .split_whitespace()
                .next()
                .and_then(|v| v.parse().ok())
                .unwrap_or(0);
        }
    }
    0
}

fn private_dirty_kb() -> u64 {
    let smaps = std::fs::read_to_string("/proc/self/smaps_rollup").unwrap_or_default();
    for line in smaps.lines() {
        if let Some(rest) = line.strip_prefix("Private_Dirty:") {
            return rest
                .split_whitespace()
                .next()
                .and_then(|v| v.parse().ok())
                .unwrap_or(0);
        }
    }
    0
}

fn maps_contains_plugin(plugin: &Path) -> bool {
    let maps = std::fs::read_to_string("/proc/self/maps").unwrap_or_default();
    let needle = plugin.to_string_lossy();
    maps.lines().any(|line| line.contains(&*needle))
}

fn metrics(plugin: &Path) -> Metrics {
    Metrics {
        rss_kb: status_kb("VmRSS:"),
        private_dirty_kb: private_dirty_kb(),
        maps_contains_plugin: maps_contains_plugin(plugin),
    }
}

fn run(args: Args) -> Result<(Report, Option<PathBuf>), String> {
    let out = args.out.clone();
    let plugin =
        std::fs::canonicalize(&args.plugin).map_err(|e| format!("canonicalize failed: {e}"))?;
    let mut samples = Vec::with_capacity(args.iterations);

    for iteration in 0..args.iterations {
        let before = metrics(&plugin);
        let mut flags = RTLD_LOCAL | RTLD_NOW;
        if args.nodelete {
            flags |= libc::RTLD_NODELETE;
        }
        let lib = unsafe { Library::open(Some(&plugin), flags) }
            .map_err(|e| format!("dlopen failed: {e}"))?;
        let entry: libloading::os::unix::Symbol<unsafe extern "C" fn() -> PluginApi> = unsafe {
            lib.get(b"clevis_experiment_entry\0")
                .map_err(|e| format!("symbol lookup failed: {e}"))?
        };
        let api = unsafe { entry() };
        let instance = unsafe { (api.init)() };
        if instance.is_null() {
            return Err("plugin init returned null".into());
        }
        let run_status = unsafe { (api.run)(instance, args.mode, args.size) };
        unsafe { (api.destroy)(instance) };
        drop(lib);
        if args.trim {
            unsafe {
                libc::malloc_trim(0);
            }
        }
        let after = metrics(&plugin);
        samples.push(Sample {
            iteration,
            run_status,
            before,
            after,
        });
    }

    let first = samples.first().ok_or("no samples")?;
    let last = samples.last().ok_or("no samples")?;
    Ok((
        Report {
            plugin: plugin.to_string_lossy().into_owned(),
            mode: args.mode,
            size: args.size,
            iterations: args.iterations,
            trim: args.trim,
            nodelete: args.nodelete,
            rss_delta_kb: last.after.rss_kb as i64 - first.before.rss_kb as i64,
            private_dirty_delta_kb: last.after.private_dirty_kb as i64
                - first.before.private_dirty_kb as i64,
            maps_after: last.after.maps_contains_plugin,
            samples,
        },
        out,
    ))
}

fn main() {
    let args = match parse_args() {
        Ok(args) => args,
        Err(err) => {
            eprintln!("error: {err}");
            std::process::exit(2);
        }
    };
    let (report, out) = match run(args) {
        Ok(result) => result,
        Err(err) => {
            eprintln!("error: {err}");
            std::process::exit(1);
        }
    };
    let json = serde_json::to_string_pretty(&report).expect("serialize report");
    if let Some(path) = &out {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        std::fs::write(path, &json).expect("write report");
    } else {
        println!("{json}");
    }
}
