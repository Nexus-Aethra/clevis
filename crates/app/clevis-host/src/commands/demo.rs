use clevis_core::{PermissionStore, PluginSpec, Runtime};
use clevis_manifest::Manifest;
use clevis_rpc::{ReloadRequest, RpcRequest, RPC_VERSION};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::rpc_util::invoke;

#[derive(Clone)]
struct DemoConfig {
    plugin_a: PathBuf,
    plugin_b: PathBuf,
    manifest_a: PathBuf,
    manifest_b: PathBuf,
    plugin_a_v2: Option<PathBuf>,
    iterations: usize,
}

fn parse_demo_args(args: &[String]) -> Result<DemoConfig, String> {
    let mut config = DemoConfig {
        plugin_a: clevis_core::plugin_library_path(
            std::path::Path::new("target/release"),
            "clevis_plugin_a",
        ),
        plugin_b: clevis_core::plugin_library_path(
            std::path::Path::new("target/release"),
            "clevis_plugin_b",
        ),
        manifest_a: PathBuf::from("plugins/example/plugin-a/plugin.clevis"),
        manifest_b: PathBuf::from("plugins/example/plugin-b/plugin.clevis"),
        plugin_a_v2: None,
        iterations: 500,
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
            "--iterations" => {
                index += 1;
                let raw = args.get(index).ok_or("--iterations requires a value")?;
                config.iterations = raw
                    .parse()
                    .map_err(|_| format!("invalid --iterations: {raw}"))?;
            }
            "--permissions" => {
                index += 1;
                let _ = args.get(index).ok_or("--permissions requires a path")?;
            }
            other => return Err(format!("unknown option: {other}")),
        }
        index += 1;
    }
    Ok(config)
}

fn plugin_spec(manifest: &Manifest) -> PluginSpec {
    let effective = manifest.effective_services(None);
    let services: Vec<String> = effective
        .iter()
        .map(|service| service.effective_path.clone())
        .collect();
    let logical_services: Vec<String> = effective
        .iter()
        .map(|service| service.logical_path.clone())
        .collect();
    PluginSpec {
        id: manifest.plugin.id.clone(),
        version: manifest.plugin.version.clone(),
        services,
        logical_services,
        imports: manifest
            .imports
            .iter()
            .map(|import| import.path.clone())
            .collect(),
        interfaces: clevis_rpc::interface_catalog(manifest, None),
        declared_mount: manifest.plugin.mount.clone(),
        mount: manifest.plugin.mount.clone(),
        interface_hash: manifest.interface_hash(),
        state_schema: manifest.plugin.state_schema,
        priority: manifest.plugin.priority,
        concurrency: manifest.plugin.concurrency,
        system: false,
        layer: manifest.plugin.layer,
        backend: manifest.plugin.backend.clone(),
        reloadable: true,
        persist_config: true,
        migrate_from_schema: None,
    }
}

fn reload_request(manifest: &Manifest, library_path: String, config: Vec<u8>) -> ReloadRequest {
    let spec = plugin_spec(manifest);
    ReloadRequest {
        plugin_id: spec.id.clone(),
        services: spec.services,
        logical_services: spec.logical_services,
        imports: Some(spec.imports),
        interfaces: spec.interfaces,
        library_path,
        config,
        version: spec.version,
        declared_mount: spec.declared_mount,
        mount: spec.mount,
        interface_hash: spec.interface_hash,
        state_schema: spec.state_schema,
        priority: spec.priority,
        concurrency: spec.concurrency,
        system: false,
        backend: spec.backend,
    }
}

fn load_demo_runtime(
    config: &DemoConfig,
    retire_delay: Duration,
) -> Result<(Arc<Runtime>, Manifest, Manifest), String> {
    let manifest_a = Manifest::load(&config.manifest_a).map_err(|e| e.to_string())?;
    let manifest_b = Manifest::load(&config.manifest_b).map_err(|e| e.to_string())?;
    let mut store = PermissionStore::default();
    let service_a = manifest_a.effective_services(None)[0]
        .effective_path
        .clone();
    let service_b = manifest_b.effective_services(None)[0]
        .effective_path
        .clone();
    store.grant("demo", &service_a);
    store.grant("demo", &service_b);
    store.grant("demo", "/demo/events");
    store.grant(manifest_a.plugin.id.clone(), &service_b);
    store.grant(manifest_b.plugin.id.clone(), &service_a);
    let runtime = Arc::new(Runtime::with_policy(
        store,
        retire_delay,
        Duration::from_secs(5),
    ));
    runtime
        .load_plugin(&config.plugin_a, plugin_spec(&manifest_a), b"{}")
        .map_err(|e| e.to_string())?;
    runtime
        .load_plugin(&config.plugin_b, plugin_spec(&manifest_b), b"{}")
        .map_err(|e| e.to_string())?;
    Ok((runtime, manifest_a, manifest_b))
}

pub fn demo(args: &[String]) -> Result<(), String> {
    let config = parse_demo_args(args)?;
    let (runtime, manifest_a, manifest_b) = load_demo_runtime(&config, Duration::from_secs(5))?;
    let service_a = manifest_a.effective_services(None)[0]
        .effective_path
        .clone();
    let service_b = manifest_b.effective_services(None)[0]
        .effective_path
        .clone();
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
    let a_to_b = invoke(&runtime, "demo", &service_a, &method_a_to_b, 1)?;
    let b_to_a = invoke(&runtime, "demo", &service_b, &method_b_to_a, 2)?;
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
    let service_a = manifest_a.effective_services(None)[0]
        .effective_path
        .clone();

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
        .reload_plugin(reload_request(
            &manifest_a,
            plugin_a_v2.to_string_lossy().into_owned(),
            b"{}".to_vec(),
        ))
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

    let missing_library = std::env::temp_dir()
        .join("clevis-definitely-missing")
        .join(clevis_platform::fs::dynamic_library_filename("plugin"));
    let failed = runtime.reload_plugin(reload_request(
        &manifest_a,
        missing_library.to_string_lossy().into_owned(),
        b"{}".to_vec(),
    ));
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
        .reload_plugin(reload_request(
            &manifest_a,
            plugin_a_v2.to_string_lossy().into_owned(),
            b"{}".to_vec(),
        ))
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
        #[cfg(target_os = "linux")]
        {
            let maps = std::fs::read_to_string("/proc/self/maps").map_err(|e| e.to_string())?;
            let old_path = config.plugin_a.to_string_lossy();
            if maps.contains(&*old_path) {
                return Err("old library path is still present in /proc/self/maps".into());
            }
            println!("old library path removed from /proc/self/maps");
        }
        #[cfg(not(target_os = "linux"))]
        {
            println!(
                "old generation unloaded (library mapping inspection is Linux-only): {}",
                config.plugin_a.display()
            );
        }
    }
    println!("retire check passed");
    Ok(())
}

pub fn bench(args: &[String]) -> Result<(), String> {
    let config = parse_demo_args(args)?;
    let (runtime, manifest_a, _manifest_b) = load_demo_runtime(&config, Duration::from_secs(2))?;
    let service_a = manifest_a.effective_services(None)[0]
        .effective_path
        .clone();
    let iterations = config.iterations.max(1);

    // Sync benchmark across 8 threads.
    let start = Instant::now();
    let mut handles = Vec::new();
    for _ in 0..8 {
        let runtime = runtime.clone();
        let service = service_a.clone();
        handles.push(std::thread::spawn(move || -> Result<usize, String> {
            let mut completed = 0usize;
            for index in 0..iterations {
                let response = runtime
                    .invoke(
                        "demo",
                        RpcRequest {
                            version: RPC_VERSION,
                            id: index as u64,
                            service: service.clone(),
                            method: "ping".into(),
                            payload: Vec::new(),
                        },
                    )
                    .map_err(|e| e.to_string())?;
                if !response.ok {
                    return Err("ping failed".into());
                }
                completed += 1;
            }
            Ok(completed)
        }));
    }
    let mut total = 0usize;
    for handle in handles {
        total += handle.join().map_err(|_| "bench thread panicked")??;
    }
    let elapsed = start.elapsed();
    let rps = total as f64 / elapsed.as_secs_f64();

    // Concurrent slow calls should overlap with the instance pool (plugin-a concurrency 4).
    let slow_start = Instant::now();
    let mut slow_handles = Vec::new();
    for _ in 0..2 {
        let runtime = runtime.clone();
        let service = service_a.clone();
        slow_handles.push(std::thread::spawn(move || {
            invoke(&runtime, "demo", &service, "slow_ping", 0)
        }));
    }
    for handle in slow_handles {
        let _ = handle.join().map_err(|_| "slow thread panicked")??;
    }
    let slow_elapsed = slow_start.elapsed();
    if slow_elapsed >= Duration::from_millis(1000) {
        return Err(format!(
            "plugin instance pool did not overlap slow calls: {:?}",
            slow_elapsed
        ));
    }

    // Async task path.
    let task_id = runtime
        .invoke_async(
            "demo",
            RpcRequest {
                version: RPC_VERSION,
                id: 9001,
                service: service_a.clone(),
                method: "ping".into(),
                payload: Vec::new(),
            },
        )
        .map_err(|e| e.to_string())?;
    let task_response = runtime
        .await_task("demo", task_id)
        .map_err(|e| e.to_string())?;
    if !task_response.ok || task_response.payload != b"pong A" {
        return Err("async ping failed".into());
    }

    // Streaming path.
    let stream_id = runtime
        .open_stream(
            "demo",
            RpcRequest {
                version: RPC_VERSION,
                id: 9002,
                service: service_a.clone(),
                method: "chunks".into(),
                payload: b"bench".to_vec(),
            },
        )
        .map_err(|e| e.to_string())?;
    let mut chunks = Vec::new();
    while let Some(chunk) = runtime
        .stream_next("demo", stream_id)
        .map_err(|e| e.to_string())?
    {
        chunks.push(String::from_utf8_lossy(&chunk).into_owned());
    }
    if chunks.len() != 3 || chunks[0] != "chunk-1:bench" {
        return Err(format!("unexpected stream chunks: {chunks:?}"));
    }

    // Event bus and shared region paths.
    let subscription = runtime
        .subscribe_event("demo", None, "/demo/events/**")
        .map_err(|e| e.to_string())?;
    let delivered = runtime
        .publish_event("demo", "/demo/events/ping", b"event-data")
        .map_err(|e| e.to_string())?;
    if delivered != 1 {
        return Err("event was not delivered".into());
    }
    let event = runtime
        .peek_event("demo", subscription, Duration::from_millis(50))
        .map_err(|e| e.to_string())?
        .ok_or("event missing")?;
    if event != b"event-data" {
        return Err("event payload mismatch".into());
    }
    runtime
        .advance_event("demo", subscription)
        .map_err(|e| e.to_string())?;
    runtime
        .unsubscribe_event("demo", subscription)
        .map_err(|e| e.to_string())?;

    let region = runtime
        .create_region("demo", 1, 4096)
        .map_err(|e| e.to_string())?;
    let (ptr, len) = runtime
        .map_region(region, "demo", 1)
        .map_err(|e| e.to_string())?;
    unsafe {
        std::ptr::copy_nonoverlapping(b"zero-copy".as_ptr(), ptr, 9);
        let view = std::slice::from_raw_parts(ptr, len);
        if &view[..9] != b"zero-copy" {
            return Err("shared region view mismatch".into());
        }
    }
    if !runtime.unmap_region(region, "demo", 1) {
        return Err("shared region unmap failed".into());
    }

    println!(
        "bench: iterations={} completed={} elapsed_ms={} rps={:.0} slow_parallel_ms={}",
        iterations,
        total,
        elapsed.as_millis(),
        rps,
        slow_elapsed.as_millis()
    );
    println!("async/stream/event/shm checks passed");
    Ok(())
}
