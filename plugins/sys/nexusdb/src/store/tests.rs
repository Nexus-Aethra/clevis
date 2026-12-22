use crate::rpc::types::{
    AppliedReplaceRequest, AppliedResourceRecord, AuditAppendRequest, AuditListRequest,
    GrantRecord, PathRecord, PluginRecord,
};
use nexusdb::sql::SqlValue;
use nexusdb::{EmbeddedOptions, NexusDb};

use super::schema::sql;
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
        assert_eq!(store.schema_status().unwrap().current_version, 3);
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
                artifact_hash: "abc".into(),
                state_schema: 1,
                priority: 3,
                concurrency: 2,
                declared_mount: Some("/demo".into()),
                trust_class: "ordinary".into(),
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
        store
            .append_audit(&AuditAppendRequest {
                timestamp_ms: 456,
                actor: "cli".into(),
                action: "reload".into(),
                target: "demo".into(),
                outcome: "ok".into(),
                detail: "old=1 new=2".into(),
            })
            .unwrap();
        store
            .replace_applied(&AppliedReplaceRequest {
                namespace: "default".into(),
                resources: vec![AppliedResourceRecord {
                    namespace: "default".into(),
                    kind: "Plugin".into(),
                    name: "demo".into(),
                    spec_hash: "deadbeef".into(),
                }],
            })
            .unwrap();
        store
            .put_scope_policy(&crate::rpc::types::ScopePolicyRecord {
                scope: "/team/alpha".into(),
                required_trust: "ordinary".into(),
                default_grants: vec!["/shared".into()],
                updated_at: 99,
            })
            .unwrap();
        store
            .put_scope_policy(&crate::rpc::types::ScopePolicyRecord {
                scope: "/team/alpha".into(),
                required_trust: "ordinary".into(),
                default_grants: vec!["/team/alpha/a".into()],
                updated_at: 100,
            })
            .unwrap();
        store
            .put_scope_policy(&crate::rpc::types::ScopePolicyRecord {
                scope: "/system".into(),
                required_trust: "system".into(),
                default_grants: vec!["/system/agent-b".into()],
                updated_at: 101,
            })
            .unwrap();
        assert!(store.delete_scope_policy("/team/alpha").unwrap());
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
        assert_eq!(control.plugins[0].artifact_hash, "abc");
        assert_eq!(control.plugins[0].state_schema, 1);
        assert_eq!(control.plugins[0].priority, 3);
        assert_eq!(control.plugins[0].concurrency, 2);
        assert_eq!(control.plugins[0].trust_class, "ordinary");
        assert_eq!(control.paths.len(), 1);
        assert_eq!(control.grants.len(), 1);
        let snapshot = store.latest_snapshot().unwrap();
        assert!(snapshot.found);
        assert_eq!(snapshot.seq, 1);
        assert_eq!(snapshot.reason, "test");
        let by_seq = store.get_snapshot(1).unwrap();
        assert!(by_seq.found);
        assert_eq!(by_seq.payload, br#"{"ok":true}"#);
        let audit = store
            .list_audit(&AuditListRequest {
                limit: 10,
                plugin_id: Some("demo".into()),
                action: None,
            })
            .unwrap();
        assert_eq!(audit.len(), 1);
        assert_eq!(audit[0].action, "reload");
        assert_eq!(audit[0].detail, "old=1 new=2");
        let applied = store
            .load_applied(&crate::rpc::types::AppliedLoadRequest {})
            .unwrap();
        assert_eq!(applied.resources.len(), 1);
        assert_eq!(applied.resources[0].spec_hash, "deadbeef");
        let policies = store.load_scope_policies().unwrap();
        assert!(!policies
            .policies
            .iter()
            .any(|policy| policy.scope == "/team/alpha"));
        assert!(
            policies.policies.iter().any(|policy| {
                policy.scope == "/system"
                    && policy.default_grants == vec!["/system/agent-b".to_string()]
            }),
            "{:?}",
            policies.policies
        );
        store.close().unwrap();
    }
}

#[test]
fn migrates_legacy_v1_database_to_v3() {
    let dir = TempDir::new();
    {
        let mut options = EmbeddedOptions::new(dir.0.clone());
        options.num_shards = 1;
        let db = NexusDb::open(options).unwrap();
        let database = db.ensure_database(DB_NAME).unwrap();
        let table = database.create_table(KV_TABLE).unwrap();
        let mut session = db.sql(DB_NAME).unwrap();
        for statement in [
            "CREATE TABLE plugins (
                plugin_id TEXT PRIMARY KEY,
                version TEXT NOT NULL,
                mount TEXT,
                manifest_path TEXT NOT NULL,
                library_path TEXT NOT NULL,
                enabled BOOLEAN NOT NULL,
                auto_load BOOLEAN NOT NULL,
                updated_at BIGINT NOT NULL
            )",
            "CREATE TABLE paths (
                path TEXT PRIMARY KEY,
                plugin_id TEXT NOT NULL,
                kind TEXT NOT NULL,
                version INT NOT NULL
            )",
            "CREATE TABLE grants (
                plugin_id TEXT NOT NULL,
                service TEXT NOT NULL,
                UNIQUE(plugin_id, service)
            )",
            "CREATE TABLE records (
                namespace TEXT NOT NULL,
                record_key TEXT NOT NULL,
                format_version INT NOT NULL,
                schema_version INT NOT NULL,
                payload BLOB NOT NULL,
                updated_at BIGINT NOT NULL,
                UNIQUE(namespace, record_key)
            )",
            "CREATE TABLE snapshots (
                seq BIGINT PRIMARY KEY,
                timestamp_ms BIGINT NOT NULL,
                reason TEXT NOT NULL,
                payload TEXT NOT NULL
            )",
            "CREATE TABLE meta (
                meta_key TEXT PRIMARY KEY,
                meta_value TEXT NOT NULL
            )",
        ] {
            sql(session.execute(statement, &[])).unwrap();
        }
        sql(session.execute(
            "INSERT INTO meta (meta_key, meta_value) VALUES (?, ?)",
            &[SqlValue::from("schema_version"), SqlValue::from("1")],
        ))
        .unwrap();
        sql(session.execute(
            "INSERT INTO plugins (plugin_id, version, mount, manifest_path, library_path, enabled, auto_load, updated_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
            &[
                SqlValue::from("legacy"),
                SqlValue::from("0.1.0"),
                SqlValue::from(Some("/legacy".to_string())),
                SqlValue::from("legacy/plugin.clevis"),
                SqlValue::from("legacy/liblegacy.so"),
                SqlValue::from(true),
                SqlValue::from(true),
                SqlValue::from(1i64),
            ],
        ))
        .unwrap();
        drop(session);
        drop(table);
        drop(database);
        db.close().unwrap();
    }
    {
        let store = Store::open(&dir.0).unwrap();
        let status = store.schema_status().unwrap();
        assert_eq!(status.current_version, 3);
        assert!(status.pending.is_empty());
        let control = store.load_control().unwrap();
        assert_eq!(control.plugins.len(), 1);
        let record = &control.plugins[0];
        assert_eq!(record.plugin_id, "legacy");
        assert_eq!(record.artifact_hash, "");
        assert_eq!(record.state_schema, 1);
        assert_eq!(record.priority, 0);
        assert_eq!(record.concurrency, 1);
        assert_eq!(record.declared_mount.as_deref(), Some("/legacy"));
        assert_eq!(record.trust_class, "ordinary");
        let policies = store.load_scope_policies().unwrap();
        assert!(policies
            .policies
            .iter()
            .any(|policy| policy.scope == "/system" && policy.required_trust == "system"));
        store
            .append_audit(&AuditAppendRequest {
                timestamp_ms: 1,
                actor: "cli".into(),
                action: "migrate".into(),
                target: "sql".into(),
                outcome: "ok".into(),
                detail: String::new(),
            })
            .unwrap();
        assert_eq!(
            store
                .list_audit(&AuditListRequest {
                    limit: 5,
                    plugin_id: None,
                    action: None,
                })
                .unwrap()
                .len(),
            1
        );
        store.close().unwrap();
    }
}

#[test]
fn migrates_v2_database_to_v3_without_trust_from_mount() {
    let dir = TempDir::new();
    {
        let mut options = EmbeddedOptions::new(dir.0.clone());
        options.num_shards = 1;
        let db = NexusDb::open(options).unwrap();
        let database = db.ensure_database(DB_NAME).unwrap();
        let table = database.create_table(KV_TABLE).unwrap();
        let mut session = db.sql(DB_NAME).unwrap();
        for statement in [
            "CREATE TABLE meta (
                meta_key TEXT PRIMARY KEY,
                meta_value TEXT NOT NULL
            )",
            "CREATE TABLE plugins (
                plugin_id TEXT PRIMARY KEY,
                version TEXT NOT NULL,
                mount TEXT,
                manifest_path TEXT NOT NULL,
                library_path TEXT NOT NULL,
                enabled BOOLEAN NOT NULL,
                auto_load BOOLEAN NOT NULL,
                artifact_hash TEXT NOT NULL,
                state_schema INT NOT NULL,
                priority INT NOT NULL,
                concurrency INT NOT NULL,
                declared_mount TEXT,
                updated_at BIGINT NOT NULL
            )",
        ] {
            sql(session.execute(statement, &[])).unwrap();
        }
        sql(session.execute(
            "INSERT INTO meta (meta_key, meta_value) VALUES (?, ?)",
            &[SqlValue::from("schema_version"), SqlValue::from("2")],
        ))
        .unwrap();
        sql(session.execute(
            "INSERT INTO plugins (plugin_id, version, mount, manifest_path, library_path, enabled, auto_load, artifact_hash, state_schema, priority, concurrency, declared_mount, updated_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            &[
                SqlValue::from("legacy-system-path"),
                SqlValue::from("0.1.0"),
                SqlValue::from(Some("/system/legacy".to_string())),
                SqlValue::from("legacy/plugin.clevis"),
                SqlValue::from("legacy/liblegacy.so"),
                SqlValue::from(true),
                SqlValue::from(true),
                SqlValue::from("abc"),
                SqlValue::from(1i64),
                SqlValue::from(0i64),
                SqlValue::from(1i64),
                SqlValue::from(Some("/system/legacy".to_string())),
                SqlValue::from(1i64),
            ],
        ))
        .unwrap();
        drop(session);
        drop(table);
        drop(database);
        db.close().unwrap();
    }
    let store = Store::open(&dir.0).unwrap();
    let status = store.schema_status().unwrap();
    assert_eq!(status.current_version, 3);
    assert!(status.pending.is_empty());
    let control = store.load_control().unwrap();
    let record = control
        .plugins
        .iter()
        .find(|record| record.plugin_id == "legacy-system-path")
        .unwrap();
    // A legacy mount path must never grant system trust implicitly.
    assert_eq!(record.trust_class, "ordinary");
    let policies = store.load_scope_policies().unwrap();
    assert!(policies
        .policies
        .iter()
        .any(|policy| { policy.scope == "/system" && policy.required_trust == "system" }));
    store.close().unwrap();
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
