use clevis_core::{PermissionStore, PluginSpec, Runtime};
use clevis_manifest::Manifest;
use clevis_rpc::ReloadRequest;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use crate::rpc_util::invoke;

#[derive(Clone)]
struct DemoConfig {
    plugin_a: PathBuf,
    plugin_b: PathBuf,
    manifest_a: PathBuf,
    manifest_b: PathBuf,
    plugin_a_v2: Option<PathBuf>,
}

fn parse_demo_args(args: &[String]) -> Result<DemoConfig, String> {
    let mut config = DemoConfig {
        plugin_a: PathBuf::from("target/release/libclevis_plugin_a.so"),
        plugin_b: PathBuf::from("target/release/libclevis_plugin_b.so"),
        manifest_a: PathBuf::from("plugins/plugin-a/plugin.clevis"),
        manifest_b: PathBuf::from("plugins/plugin-b/plugin.clevis"),
        plugin_a_v2: None,
    };
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--a" | "--a-v1" => {
                index += 1;
                config.plugin_a = PathBuf::from(args.get(index).ok_or("--a requires a path")?);
            }
            "--a-v2" => {
                index += 1;
                config.plugin_a_v2 = Some(PathBuf::from(
                    args.get(index).ok_or("--a-v2 requires a path")?,
                ));
            }
            "--b" => {
                index += 1;
                config.plugin_b = PathBuf::from(args.get(index).ok_or("--b requires a path")?);
            }
            "--a-manifest" => {
                index += 1;
                config.manifest_a =
                    PathBuf::from(args.get(index).ok_or("--a-manifest requires a path")?);
            }
            "--b-manifest" => {
                index += 1;
                config.manifest_b =
                    PathBuf::from(args.get(index).ok_or("--b-manifest requires a path")?);
            }
            "--permissions" => {
                // Accepted for compatibility with older scripts; permissions now live in DB.
                index += 1;
                let _ = args.get(index).ok_or("--permissions requires a path")?;
            }
            other => return Err(format!("unknown option: {other}")),
        }
        index += 1;
    }
    Ok(config)
}

fn load_demo_runtime(
    config: &DemoConfig,
    retire_delay: Duration,
) -> Result<(Arc<Runtime>, Manifest, Manifest), String> {
    let manifest_a = Manifest::load(&config.manifest_a).map_err(|e| e.to_string())?;
    let manifest_b = Manifest::load(&config.manifest_b).map_err(|e| e.to_string())?;
    let mut store = PermissionStore::default();
    store.grant("demo", &manifest_a.provides[0].path);
    store.grant("demo", &manifest_b.provides[0].path);
    store.grant(manifest_a.plugin.id.clone(), &manifest_b.provides[0].path);
    store.grant(manifest_b.plugin.id.clone(), &manifest_a.provides[0].path);
    let runtime = Arc::new(Runtime::with_policy(
        store,
        retire_delay,
        Duration::from_secs(5),
    ));
    runtime
        .load_plugin(
            &config.plugin_a,
            PluginSpec {
                services: manifest_a.service_paths(),
                id: manifest_a.plugin.id.clone(),
                reloadable: true,
                persist_config: true,
            },
            b"{}",
        )
        .map_err(|e| e.to_string())?;
    runtime
        .load_plugin(
            &config.plugin_b,
            PluginSpec {
                services: manifest_b.service_paths(),
                id: manifest_b.plugin.id.clone(),
                reloadable: true,
                persist_config: true,
            },
            b"{}",
        )
        .map_err(|e| e.to_string())?;
    Ok((runtime, manifest_a, manifest_b))
}

pub fn demo(args: &[String]) -> Result<(), String> {
    let config = parse_demo_args(args)?;
    let (runtime, manifest_a, manifest_b) = load_demo_runtime(&config, Duration::from_secs(5))?;
    let service_a = &manifest_a.provides[0].path;
    let service_b = &manifest_b.provides[0].path;
    let method_a_to_b = manifest_a
        .provides
        .iter()
        .flat_map(|item| item.methods.iter())
        .find(|method| method.name == "call_b")
        .ok_or("plugin A does not provide call_b")?
        .name
        .clone();
    let method_b_to_a = manifest_b
        .provides
        .iter()
        .flat_map(|item| item.methods.iter())
        .find(|method| method.name == "call_a")
        .ok_or("plugin B does not provide call_a")?
        .name
        .clone();

    println!("loaded services: {}", runtime.services().join(", "));
    let a_to_b = invoke(&runtime, "demo", service_a, &method_a_to_b, 1)?;
    let b_to_a = invoke(&runtime, "demo", service_b, &method_b_to_a, 2)?;
    println!("A -> B: {}", String::from_utf8_lossy(&a_to_b));
    println!("B -> A: {}", String::from_utf8_lossy(&b_to_a));
    if a_to_b != b"A -> B: pong B" || b_to_a != b"B -> A: pong A" {
        return Err("unexpected RPC response".into());
    }
    println!("end-to-end RPC check passed");
    Ok(())
}

pub fn reload_demo(args: &[String]) -> Result<(), String> {
    let config = parse_demo_args(args)?;
    let plugin_a_v2 = config
        .plugin_a_v2
        .clone()
        .ok_or("reload-demo requires --a-v2")?;
    let (runtime, manifest_a, _manifest_b) = load_demo_runtime(&config, Duration::from_secs(10))?;
    let service_a = manifest_a.provides[0].path.clone();

    let before = invoke(&runtime, "demo", &service_a, "ping", 1)?;
    println!("before reload: {}", String::from_utf8_lossy(&before));
    if before != b"pong A" {
        return Err("unexpected v1 response".into());
    }

    let slow_runtime = runtime.clone();
    let slow_service = service_a.clone();
    let slow_call =
        std::thread::spawn(move || invoke(&slow_runtime, "demo", &slow_service, "slow_ping", 100));
    std::thread::sleep(Duration::from_millis(100));
    let in_flight = runtime.status().map_err(|e| e.to_string())?;
    println!(
        "in-flight status: {}",
        serde_json::to_string(&in_flight).unwrap()
    );

    let report = runtime
        .reload_plugin(ReloadRequest {
            plugin_id: manifest_a.plugin.id.clone(),
            services: manifest_a.service_paths(),
            library_path: plugin_a_v2.to_string_lossy().into_owned(),
            config: b"{}".to_vec(),
        })
        .map_err(|e| e.to_string())?;
    println!(
        "reload committed: old={} new={} status={}",
        report.old_generation, report.new_generation, report.status
    );

    let after = invoke(&runtime, "demo", &service_a, "ping", 2)?;
    println!("after reload: {}", String::from_utf8_lossy(&after));
    if after != b"pong A v2" {
        return Err("unexpected v2 response".into());
    }
    let slow_result = slow_call
        .join()
        .map_err(|_| "slow call thread panicked")??;
    println!(
        "old in-flight call: {}",
        String::from_utf8_lossy(&slow_result)
    );
    if slow_result != b"pong A slow" {
        return Err("old in-flight call did not finish on v1".into());
    }

    let failed = runtime.reload_plugin(ReloadRequest {
        plugin_id: manifest_a.plugin.id.clone(),
        services: manifest_a.service_paths(),
        library_path: "/definitely/missing/plugin.so".into(),
        config: b"{}".to_vec(),
    });
    if failed.is_ok() {
        return Err("missing candidate unexpectedly loaded".into());
    }
    let still_v2 = invoke(&runtime, "demo", &service_a, "ping", 3)?;
    if still_v2 != b"pong A v2" {
        return Err("failed reload changed current generation".into());
    }
    println!("failed candidate kept current generation");

    runtime
        .rollback_plugin(&manifest_a.plugin.id)
        .map_err(|e| e.to_string())?;
    let rolled_back = invoke(&runtime, "demo", &service_a, "ping", 4)?;
    println!("after rollback: {}", String::from_utf8_lossy(&rolled_back));
    if rolled_back != b"pong A" {
        return Err("rollback did not restore v1".into());
    }

    let status = runtime.status().map_err(|e| e.to_string())?;
    println!("status: {}", serde_json::to_string(&status).unwrap());
    println!("hot reload check passed");
    Ok(())
}

pub fn retire_demo(args: &[String]) -> Result<(), String> {
    let config = parse_demo_args(args)?;
    let plugin_a_v2 = config
        .plugin_a_v2
        .clone()
        .ok_or("retire-demo requires --a-v2")?;
    let (runtime, manifest_a, _manifest_b) =
        load_demo_runtime(&config, Duration::from_millis(100))?;
    let report = runtime
        .reload_plugin(ReloadRequest {
            plugin_id: manifest_a.plugin.id.clone(),
            services: manifest_a.service_paths(),
            library_path: plugin_a_v2.to_string_lossy().into_owned(),
            config: b"{}".to_vec(),
        })
        .map_err(|e| e.to_string())?;
    std::thread::sleep(Duration::from_millis(800));
    let status = runtime.status().map_err(|e| e.to_string())?;
    let old = status
        .retired
        .iter()
        .find(|generation| generation.id == report.old_generation)
        .ok_or("old generation missing from retired list")?;
    println!(
        "retire result: generation={} state={} active_calls={}",
        old.id, old.state, old.active_calls
    );
    if old.state != "unloaded" && old.state != "resident_retired" {
        return Err(format!("old generation did not retire: {}", old.state));
    }
    if old.state == "unloaded" {
        let maps = std::fs::read_to_string("/proc/self/maps").map_err(|e| e.to_string())?;
        let old_path = config.plugin_a.to_string_lossy();
        if maps.contains(&*old_path) {
            return Err("old library path is still present in /proc/self/maps".into());
        }
        println!("old library path removed from /proc/self/maps");
    }
    println!("retire check passed");
    Ok(())
}
