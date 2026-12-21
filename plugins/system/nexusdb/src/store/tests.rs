use crate::rpc::types::{GrantRecord, PathRecord, PluginRecord};

use super::*;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let path =
            std::env::temp_dir().join(format!("clevis-nexusdb-test-{}-{id}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        Self(path)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn sql_and_kv_survive_reopen() {
    let dir = TempDir::new();
    {
        let store = Store::open(&dir.0).unwrap();
        store.host_set(b"state\0demo\0greeting", b"hello").unwrap();
        store.kv_set("demo", b"k", b"v").unwrap();
        store.record_put("demo", "profile", 2, b"payload").unwrap();
        store
            .put_plugin(&PluginRecord {
                plugin_id: "demo".into(),
                version: "0.1.0".into(),
                mount: Some("/demo".into()),
                manifest_path: "demo/plugin.clevis".into(),
                library_path: "demo/libdemo.so".into(),
                enabled: true,
                auto_load: true,
            })
            .unwrap();
        store
            .replace_paths(
                "demo",
                &[PathRecord {
                    path: "/demo".into(),
                    plugin_id: "demo".into(),
                    kind: "mount".into(),
                    version: 1,
                }],
            )
            .unwrap();
        store
            .replace_grants(&[GrantRecord {
                plugin_id: "demo".into(),
                services: vec!["/demo/x".into()],
            }])
            .unwrap();
        store
            .append_snapshot(123, "test", br#"{"ok":true}"#)
            .unwrap();
        store.close().unwrap();
    }
    {
        let store = Store::open(&dir.0).unwrap();
        assert_eq!(
            store.host_get(b"state\0demo\0greeting").unwrap(),
            Some(b"hello".to_vec())
        );
        assert_eq!(store.kv_get("demo", b"k").unwrap(), Some(b"v".to_vec()));
        let record = store.record_get("demo", "profile").unwrap();
        assert!(record.found);
        assert_eq!(record.schema_version, 2);
        assert_eq!(record.payload, b"payload");
        let control = store.load_control().unwrap();
        assert_eq!(control.plugins.len(), 1);
        assert_eq!(control.paths.len(), 1);
        assert_eq!(control.grants.len(), 1);
        let snapshot = store.latest_snapshot().unwrap();
        assert!(snapshot.found);
        assert_eq!(snapshot.seq, 1);
        assert_eq!(snapshot.reason, "test");
        store.close().unwrap();
    }
}

#[test]
fn shard_count_is_locked_to_data_dir() {
    let dir = TempDir::new();
    {
        let store = Store::open_with_shards(&dir.0, 1).unwrap();
        store.kv_set("demo", b"k", b"v").unwrap();
        store.close().unwrap();
    }
    let error = match Store::open_with_shards(&dir.0, 2) {
        Ok(_) => panic!("changing shard count on existing data dir must fail"),
        Err(error) => error.to_string(),
    };
    assert!(error.contains("shard count mismatch"), "{error}");
    {
        let store = Store::open_with_shards(&dir.0, 1).unwrap();
        assert_eq!(store.kv_get("demo", b"k").unwrap(), Some(b"v".to_vec()));
        store.close().unwrap();
    }

    if std::thread::available_parallelism()
        .map(|value| value.get() >= 2)
        .unwrap_or(false)
    {
        let multi = TempDir::new();
        {
            let store = Store::open_with_shards(&multi.0, 2).unwrap();
            store.kv_set("demo", b"a", b"1").unwrap();
            store.kv_set("demo", b"b", b"2").unwrap();
            store.close().unwrap();
        }
        let error = match Store::open_with_shards(&multi.0, 1) {
            Ok(_) => panic!("reducing shard count on existing data dir must fail"),
            Err(error) => error.to_string(),
        };
        assert!(error.contains("shard count mismatch"), "{error}");
        let store = Store::open_with_shards(&multi.0, 2).unwrap();
        assert_eq!(store.kv_get("demo", b"a").unwrap(), Some(b"1".to_vec()));
        assert_eq!(store.kv_get("demo", b"b").unwrap(), Some(b"2".to_vec()));
        store.close().unwrap();
    }
}
