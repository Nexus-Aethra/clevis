use clevis_rpc::{decode_typed, encode_typed, interface_catalog, ReloadRequest};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

use crate::adapter::{
    invoke_typed, KvDeleteRequest, KvGetRequest, KvGetResponse, KvListRequest, KvListResponse,
    KvSetRequest, RecordDeleteRequest, RecordGetRequest, RecordGetResponse, RecordListRequest,
    RecordListResponse, RecordPutRequest, KV_SERVICE, RECORD_SERVICE,
};
use crate::config::HostConfig;
use crate::rpc_util::invoke_payload;
use crate::system::HostSystem;

#[derive(Debug, Serialize, Deserialize)]
struct RememberMessage {
    key: String,
    value: String,
}

pub fn state_demo(args: &[String]) -> Result<(), String> {
    let mut a_v2 = clevis_core::plugin_library_path(
        std::path::Path::new("target/release"),
        "clevis_plugin_a_v2",
    );
    let mut remaining = Vec::new();
    let mut index = 0;
    while index < args.len() {
        if args[index] == "--a-v2" {
            index += 1;
            a_v2 = PathBuf::from(args.get(index).ok_or("--a-v2 requires a path")?);
        } else {
            remaining.push(args[index].clone());
        }
        index += 1;
    }
    let (config, leftover) = HostConfig::resolve(&remaining)?;
    if !leftover.is_empty() {
        return Err(format!("unknown option: {}", leftover[0]));
    }

    let previous_seq;
    {
        let mut system = HostSystem::start(config.clone())?;
        println!("loaded services: {}", system.runtime.services().join(", "));
        if !system
            .runtime
            .services()
            .iter()
            .any(|service| service == "/system/nexusdb/host")
        {
            return Err("nexusdb system plugin was not mounted by default".into());
        }
        let service_a = system
            .service_for("plugin-a")
            .ok_or("plugin-a was not discovered")?;
        system.runtime.grant("demo", service_a.clone());
        system.sync_grants_and_snapshot("grant")?;

        let remember = RememberMessage {
            key: "greeting".into(),
            value: "hello persistence".into(),
        };
        let payload = encode_typed(&remember).map_err(|e| e.to_string())?;
        let reply = invoke_payload(&system.runtime, "demo", &service_a, "remember", payload, 1)?;
        let reply: RememberMessage = decode_typed(&reply).map_err(|e| e.to_string())?;
        println!("remember: {}={}", reply.key, reply.value);
        if reply.value != "hello persistence" {
            return Err("remember response mismatch".into());
        }

        // Revoke a permission and verify it takes effect immediately, then restore it.
        system.runtime.revoke("demo", &service_a);
        system.sync_grants_and_snapshot("revoke")?;
        let denied_payload = encode_typed(&RememberMessage {
            key: "greeting".into(),
            value: String::new(),
        })
        .map_err(|e| e.to_string())?;
        if invoke_payload(
            &system.runtime,
            "demo",
            &service_a,
            "recall",
            denied_payload,
            9,
        )
        .is_ok()
        {
            return Err("revoked permission was not enforced".into());
        }
        system.runtime.grant("demo", service_a.clone());
        system.sync_grants_and_snapshot("grant")?;

        let manifest_path = system
            .manifest_path_for("plugin-a")
            .ok_or("missing plugin-a manifest path")?;
        let manifest = system
            .manifests
            .get("plugin-a")
            .cloned()
            .ok_or("missing plugin-a manifest")?;
        let record = system
            .plugins
            .get("plugin-a")
            .cloned()
            .ok_or("missing plugin-a record")?;
        let effective = manifest.effective_services(record.mount.as_deref());
        let services: Vec<String> = effective
            .iter()
            .map(|service| service.effective_path.clone())
            .collect();
        let logical_services: Vec<String> = effective
            .iter()
            .map(|service| service.logical_path.clone())
            .collect();
        let imports: Vec<String> = manifest
            .imports
            .iter()
            .map(|import| import.path.clone())
            .collect();
        system
            .runtime
            .reload_plugin(ReloadRequest {
                plugin_id: "plugin-a".into(),
                services,
                logical_services,
                imports: Some(imports),
                interfaces: interface_catalog(&manifest, record.mount.as_deref()),
                library_path: a_v2.to_string_lossy().into_owned(),
                config: Vec::new(),
                version: manifest.plugin.version.clone(),
                declared_mount: manifest.plugin.mount.clone(),
                mount: record.mount.clone(),
                interface_hash: manifest.interface_hash(),
                state_schema: manifest.plugin.state_schema,
                priority: manifest.plugin.priority,
                concurrency: manifest.plugin.concurrency,
                system: false,
                backend: manifest.plugin.backend.clone(),
            })
            .map_err(|error| error.to_string())?;
        system.record_reload(
            "plugin-a",
            &a_v2.to_string_lossy(),
            &manifest_path.to_string_lossy(),
            "reload",
        )?;

        let recall = RememberMessage {
            key: "greeting".into(),
            value: String::new(),
        };
        let payload = encode_typed(&recall).map_err(|e| e.to_string())?;
        let reply = invoke_payload(&system.runtime, "demo", &service_a, "recall", payload, 2)?;
        let reply: RememberMessage = decode_typed(&reply).map_err(|e| e.to_string())?;
        println!("recall after reload: {}={}", reply.key, reply.value);
        if reply.value != "hello persistence" {
            return Err("state lost across reload".into());
        }

        // SQL-backed versioned record service.
        let record_payload = encode_typed(&RememberMessage {
            key: "record".into(),
            value: "structured value".into(),
        })
        .map_err(|e| e.to_string())?;
        let put: bool = invoke_typed(
            &system.runtime,
            "host",
            RECORD_SERVICE,
            "put",
            &RecordPutRequest {
                namespace: "demo".into(),
                key: "profile".into(),
                schema_version: 1,
                payload: record_payload.clone(),
            },
        )?;
        if !put {
            return Err("record put returned false".into());
        }
        let got: RecordGetResponse = invoke_typed(
            &system.runtime,
            "host",
            RECORD_SERVICE,
            "get",
            &RecordGetRequest {
                namespace: "demo".into(),
                key: "profile".into(),
            },
        )?;
        if !got.found || got.schema_version != 1 || got.payload != record_payload {
            return Err("record roundtrip mismatch".into());
        }
        let listed: RecordListResponse = invoke_typed(
            &system.runtime,
            "host",
            RECORD_SERVICE,
            "list",
            &RecordListRequest {
                namespace: "demo".into(),
                prefix: "prof".into(),
            },
        )?;
        if listed.keys != vec!["profile".to_string()] {
            return Err(format!("unexpected record list: {:?}", listed.keys));
        }

        // KV-backed raw service.
        let set: bool = invoke_typed(
            &system.runtime,
            "host",
            KV_SERVICE,
            "set",
            &KvSetRequest {
                namespace: "demo".into(),
                key: b"raw-key".to_vec(),
                value: b"raw-value".to_vec(),
            },
        )?;
        if !set {
            return Err("kv set returned false".into());
        }
        let got: KvGetResponse = invoke_typed(
            &system.runtime,
            "host",
            KV_SERVICE,
            "get",
            &KvGetRequest {
                namespace: "demo".into(),
                key: b"raw-key".to_vec(),
            },
        )?;
        if !got.found || got.value != b"raw-value" {
            return Err("kv roundtrip mismatch".into());
        }
        let listed: KvListResponse = invoke_typed(
            &system.runtime,
            "host",
            KV_SERVICE,
            "list",
            &KvListRequest {
                namespace: "demo".into(),
                prefix: b"raw".to_vec(),
            },
        )?;
        if listed.keys != vec![b"raw-key".to_vec()] {
            return Err(format!("unexpected kv list: {:?}", listed.keys));
        }

        let control = system
            .control
            .load()
            .map_err(|e| format!("load control plane: {e}"))?;
        if !control
            .plugins
            .iter()
            .any(|record| record.plugin_id == "plugin-a")
        {
            return Err("plugin-a missing from control plane".into());
        }
        if !control.paths.iter().any(|path| path.path == service_a) {
            return Err("plugin-a path missing from control plane".into());
        }
        if !control
            .paths
            .iter()
            .any(|path| path.path == "/system/nexusdb")
        {
            return Err("nexusdb mount path missing from control plane".into());
        }
        if !control.grants.iter().any(|grant| {
            grant.plugin_id == "demo" && grant.services.iter().any(|s| s == &service_a)
        }) {
            return Err("demo grant missing from control plane".into());
        }
        let latest = system
            .control
            .latest_snapshot()
            .map_err(|e| format!("latest snapshot: {e}"))?
            .ok_or("no snapshot recorded")?;
        previous_seq = latest.seq;
        if latest.seq == 0 || latest.reason != "reload" {
            return Err(format!(
                "unexpected latest snapshot: seq={} reason={}",
                latest.seq, latest.reason
            ));
        }
        let history = system
            .control
            .list_snapshots(64)
            .map_err(|e| format!("list snapshots: {e}"))?;
        if history.is_empty() {
            return Err("snapshot history is empty".into());
        }
        println!(
            "control plane: plugins={} paths={} grants={} snapshots={}",
            control.plugins.len(),
            control.paths.len(),
            control.grants.len(),
            history.len()
        );
    }

    {
        let system = HostSystem::start(config)?;
        let service_a = system
            .service_for("plugin-a")
            .ok_or("plugin-a was not discovered after restart")?;
        let recall = RememberMessage {
            key: "greeting".into(),
            value: String::new(),
        };
        let payload = encode_typed(&recall).map_err(|e| e.to_string())?;
        let reply = invoke_payload(&system.runtime, "demo", &service_a, "recall", payload, 3)?;
        let reply: RememberMessage = decode_typed(&reply).map_err(|e| e.to_string())?;
        println!("recall after reopen: {}={}", reply.key, reply.value);
        if reply.value != "hello persistence" {
            return Err("state lost after reopen".into());
        }

        let got: RecordGetResponse = invoke_typed(
            &system.runtime,
            "host",
            RECORD_SERVICE,
            "get",
            &RecordGetRequest {
                namespace: "demo".into(),
                key: "profile".into(),
            },
        )?;
        if !got.found || got.schema_version != 1 {
            return Err("record lost after reopen".into());
        }
        let expected = encode_typed(&RememberMessage {
            key: "record".into(),
            value: "structured value".into(),
        })
        .map_err(|e| e.to_string())?;
        if got.payload != expected {
            return Err("record payload changed after reopen".into());
        }

        let got: KvGetResponse = invoke_typed(
            &system.runtime,
            "host",
            KV_SERVICE,
            "get",
            &KvGetRequest {
                namespace: "demo".into(),
                key: b"raw-key".to_vec(),
            },
        )?;
        if !got.found || got.value != b"raw-value" {
            return Err("kv value lost after reopen".into());
        }

        let deleted: bool = invoke_typed(
            &system.runtime,
            "host",
            RECORD_SERVICE,
            "delete",
            &RecordDeleteRequest {
                namespace: "demo".into(),
                key: "profile".into(),
            },
        )?;
        if !deleted {
            return Err("record delete returned false".into());
        }
        let deleted: bool = invoke_typed(
            &system.runtime,
            "host",
            KV_SERVICE,
            "delete",
            &KvDeleteRequest {
                namespace: "demo".into(),
                key: b"raw-key".to_vec(),
            },
        )?;
        if !deleted {
            return Err("kv delete returned false".into());
        }

        let latest = system
            .control
            .latest_snapshot()
            .map_err(|e| format!("latest snapshot: {e}"))?
            .ok_or("no snapshot after restart")?;
        if latest.seq <= previous_seq || latest.reason != "startup" {
            return Err(format!(
                "unexpected restart snapshot: seq={} previous={} reason={}",
                latest.seq, previous_seq, latest.reason
            ));
        }
        println!("startup snapshot seq: {}", latest.seq);
    }
    println!("structured state persistence check passed");
    Ok(())
}
