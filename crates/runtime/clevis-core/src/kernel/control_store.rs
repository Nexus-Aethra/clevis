//! Persistence for kernel control metadata on the embedded `clevis-store`
//! engine.
//!
//! All kernel-owned control data (kernel service pins, mapping registry,
//! v-kernel records, explicit grants, current v-kernel pointer, and audit
//! entries) lives in one dedicated store at
//! `<data_dir>/stores/kernel-control/db/`. Legacy JSON files are imported
//! once when the control store is first initialized; after that this store is
//! the single authoritative source.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use clevis_rpc::PermissionStore;
use clevis_store::{StoreError, TableSchema};
use serde::de::DeserializeOwned;
use serde::Serialize;

use super::super::CoreError;
use super::audit::AuditEntry;
use super::mapping::MappingRegistry;
use super::meta::{CurrentMeta, KernelMeta, VKernelRecord};
use super::scope::{AppliedRecord, ScopePolicy};
use super::store::StoreManager as KernelStoreManager;

pub(crate) const KERNEL_CONTROL_STORE_UID: &str = "kernel-control";
pub(crate) const CONTROL_FORMAT_VERSION: u32 = 1;

pub(crate) const TABLE_META: &str = "meta";
pub(crate) const TABLE_VKERNELS: &str = "vkernels";
pub(crate) const TABLE_GRANTS: &str = "grants";
pub(crate) const TABLE_MAPPING: &str = "mapping";
pub(crate) const TABLE_AUDIT: &str = "audit";
/// Scope (path node attribute) policies: per-v-kernel `required_trust`,
/// `default_grants` and the declarative `execution` target. Optional table:
/// control stores created before this table existed gain it lazily.
pub(crate) const TABLE_SCOPES: &str = "scopes";
/// Applied apply-manifest resource records (spec hashes for idempotence and
/// prune). Optional table, same lazy-creation rule as `scopes`.
pub(crate) const TABLE_APPLIED: &str = "applied";

const KEY_FORMAT_VERSION: &[u8] = b"format_version";
const KEY_KERNEL_META: &[u8] = b"kernel_meta";
const KEY_CURRENT: &[u8] = b"current";
const KEY_MAPPING: &[u8] = b"registry";

pub(crate) const CODE_META_CORRUPT: &str = "KERNEL_META_CORRUPT";
pub(crate) const CODE_META_WRITE: &str = "KERNEL_META_WRITE_FAILED";
const CODE_AUDIT_CORRUPT: &str = "DATA_DIR_CORRUPT";
const CODE_AUDIT_WRITE: &str = "AUDIT_WRITE_FAILED";

const TABLES: &[&str] = &[
    TABLE_META,
    TABLE_VKERNELS,
    TABLE_GRANTS,
    TABLE_MAPPING,
    TABLE_AUDIT,
];
/// Tables added after the first control-store format. A pre-existing store
/// without them is not corrupt: `open` creates them in place.
const OPTIONAL_TABLES: &[&str] = &[TABLE_SCOPES, TABLE_APPLIED];

enum ControlOp {
    Put {
        table: &'static str,
        key: Vec<u8>,
        value: Vec<u8>,
    },
    Delete {
        table: &'static str,
        key: Vec<u8>,
    },
}

fn map_store_error(code: &str, action: &str, error: StoreError) -> CoreError {
    CoreError::kernel(
        code,
        format!(
            "{action}: {} ({})",
            error.public_code(),
            error.public_message()
        ),
    )
}

fn encode<T: Serialize + ?Sized>(value: &T, code: &str, what: &str) -> Result<Vec<u8>, CoreError> {
    serde_json::to_vec(value)
        .map_err(|error| CoreError::kernel(code, format!("encode {what}: {error}")))
}

fn decode<T: DeserializeOwned>(bytes: &[u8], code: &str, what: &str) -> Result<T, CoreError> {
    serde_json::from_slice(bytes)
        .map_err(|error| CoreError::kernel(code, format!("parse {what}: {error}")))
}

fn valid_grant_part(value: &str) -> bool {
    !value.is_empty() && !value.contains('\0')
}

fn grant_key(vk_id: &str, caller: &str, canonical_path: &str) -> Vec<u8> {
    let mut key = Vec::with_capacity(vk_id.len() + caller.len() + canonical_path.len() + 12);
    for part in [vk_id, caller, canonical_path] {
        let len = u32::try_from(part.len()).expect("grant key segment exceeds u32");
        key.extend_from_slice(&len.to_be_bytes());
        key.extend_from_slice(part.as_bytes());
    }
    key
}

fn grant_prefix(vk_id: &str) -> Vec<u8> {
    let mut prefix = Vec::with_capacity(vk_id.len() + 4);
    let len = u32::try_from(vk_id.len()).expect("grant key prefix exceeds u32");
    prefix.extend_from_slice(&len.to_be_bytes());
    prefix.extend_from_slice(vk_id.as_bytes());
    prefix
}

fn parse_scope_key(key: &[u8]) -> Option<(&str, &str)> {
    fn take<'a>(rest: &mut &'a [u8]) -> Option<&'a str> {
        if rest.len() < 4 {
            return None;
        }
        let len = u32::from_be_bytes([rest[0], rest[1], rest[2], rest[3]]) as usize;
        let body = &rest[4..];
        if body.len() < len {
            return None;
        }
        let (value, tail) = body.split_at(len);
        *rest = tail;
        std::str::from_utf8(value).ok()
    }
    let mut rest = key;
    let vk = take(&mut rest)?;
    let scope = take(&mut rest)?;
    if !rest.is_empty() || !valid_grant_part(vk) || !valid_grant_part(scope) {
        return None;
    }
    Some((vk, scope))
}

fn parse_grant_key(key: &[u8]) -> Option<(&str, &str, &str)> {
    fn take<'a>(rest: &mut &'a [u8]) -> Option<&'a str> {
        if rest.len() < 4 {
            return None;
        }
        let len = u32::from_be_bytes([rest[0], rest[1], rest[2], rest[3]]) as usize;
        let body = &rest[4..];
        if body.len() < len {
            return None;
        }
        let (value, tail) = body.split_at(len);
        *rest = tail;
        std::str::from_utf8(value).ok()
    }
    let mut rest = key;
    let vk = take(&mut rest)?;
    let caller = take(&mut rest)?;
    let path = take(&mut rest)?;
    if !rest.is_empty()
        || !valid_grant_part(vk)
        || !valid_grant_part(caller)
        || !valid_grant_part(path)
    {
        return None;
    }
    Some((vk, caller, path))
}

pub(crate) struct ControlStore {
    store: Arc<clevis_store::Store>,
    write_lock: Mutex<()>,
}

impl ControlStore {
    pub fn open(stores: &KernelStoreManager) -> Result<(Self, bool), CoreError> {
        let uid = KERNEL_CONTROL_STORE_UID;
        let created = !stores.store_exists(uid);
        if created {
            stores.create_store(uid).map_err(|error| {
                map_store_error(CODE_META_WRITE, "create kernel control store", error)
            })?;
        }
        let opened = (|| -> Result<Self, CoreError> {
            let store = stores.open_store(uid).map_err(|error| {
                map_store_error(CODE_META_CORRUPT, "open kernel control store", error)
            })?;
            for table in TABLES.iter().chain(OPTIONAL_TABLES.iter()) {
                let exists = store.table_exists(table).map_err(|error| {
                    map_store_error(CODE_META_CORRUPT, "inspect kernel control tables", error)
                })?;
                if exists {
                    continue;
                }
                // Core tables missing from an existing store mean the store
                // was truncated or written by a foreign tool: fail closed.
                // Optional tables added in later formats are created lazily
                // so older data directories keep opening.
                if !created && !OPTIONAL_TABLES.contains(table) {
                    return Err(CoreError::kernel(
                        CODE_META_CORRUPT,
                        format!("kernel control store is missing table {table}"),
                    ));
                }
                store
                    .create_table(
                        table,
                        TableSchema {
                            version: 1,
                            columns: Vec::new(),
                        },
                    )
                    .map_err(|error| {
                        map_store_error(CODE_META_WRITE, "create kernel control table", error)
                    })?;
            }
            Ok(Self {
                store,
                write_lock: Mutex::new(()),
            })
        })();
        match opened {
            Ok(store) => Ok((store, created)),
            Err(error) => {
                if created {
                    let _ = stores.close_store(uid);
                    let _ = stores.remove_store(uid);
                }
                Err(error)
            }
        }
    }

    fn lock_writer(&self) -> Result<std::sync::MutexGuard<'_, ()>, CoreError> {
        self.write_lock
            .lock()
            .map_err(|_| CoreError::kernel("KERNEL_BUSY", "kernel control store lock poisoned"))
    }

    fn apply_ops_unlocked(
        &self,
        ops: Vec<ControlOp>,
        code: &str,
        what: &str,
    ) -> Result<(), CoreError> {
        if ops.is_empty() {
            return Ok(());
        }
        if ops.len() == 1 {
            return match ops.into_iter().next().expect("single op") {
                ControlOp::Put { table, key, value } => self
                    .store
                    .put(table, &key, &value)
                    .map_err(|error| map_store_error(code, what, error)),
                ControlOp::Delete { table, key } => {
                    let _ = self
                        .store
                        .delete(table, &key)
                        .map_err(|error| map_store_error(code, what, error))?;
                    Ok(())
                }
            };
        }
        let tx_id = self
            .store
            .begin_tx()
            .map_err(|error| map_store_error(code, what, error))?;
        let result = (|| -> Result<(), CoreError> {
            for op in ops {
                match op {
                    ControlOp::Put { table, key, value } => {
                        self.store
                            .tx_put(tx_id, table, &key, &value)
                            .map_err(|error| map_store_error(code, what, error))?;
                    }
                    ControlOp::Delete { table, key } => {
                        let _ = self
                            .store
                            .tx_delete(tx_id, table, &key)
                            .map_err(|error| map_store_error(code, what, error))?;
                    }
                }
            }
            self.store
                .commit_tx(tx_id)
                .map_err(|error| map_store_error(code, what, error))?;
            Ok(())
        })();
        if result.is_err() {
            let _ = self.store.abort_tx(tx_id);
        }
        result
    }

    fn apply_ops(&self, ops: Vec<ControlOp>, code: &str, what: &str) -> Result<(), CoreError> {
        let _guard = self.lock_writer()?;
        self.apply_ops_unlocked(ops, code, what)
    }

    fn get_raw(
        &self,
        table: &str,
        key: &[u8],
        code: &str,
        what: &str,
    ) -> Result<Option<Vec<u8>>, CoreError> {
        self.store
            .get(table, key)
            .map_err(|error| map_store_error(code, what, error))
    }

    fn put_raw(
        &self,
        table: &str,
        key: &[u8],
        value: &[u8],
        code: &str,
        what: &str,
    ) -> Result<(), CoreError> {
        let _guard = self.lock_writer()?;
        self.store
            .put(table, key, value)
            .map_err(|error| map_store_error(code, what, error))
    }

    pub fn format_version(&self) -> Result<Option<u32>, CoreError> {
        match self.get_raw(
            TABLE_META,
            KEY_FORMAT_VERSION,
            CODE_META_CORRUPT,
            "read kernel control format",
        )? {
            Some(bytes) => Ok(Some(decode(
                &bytes,
                CODE_META_CORRUPT,
                "kernel control format_version",
            )?)),
            None => Ok(None),
        }
    }

    pub fn seed_initial(
        &self,
        meta: &KernelMeta,
        mapping: &MappingRegistry,
        current: &CurrentMeta,
        records: &BTreeMap<String, VKernelRecord>,
        grants: &BTreeMap<String, PermissionStore>,
        audit: &[AuditEntry],
    ) -> Result<(), CoreError> {
        let mut ops = Vec::new();
        ops.push(ControlOp::Put {
            table: TABLE_META,
            key: KEY_FORMAT_VERSION.to_vec(),
            value: encode(
                &CONTROL_FORMAT_VERSION,
                CODE_META_WRITE,
                "control format_version",
            )?,
        });
        ops.push(ControlOp::Put {
            table: TABLE_META,
            key: KEY_KERNEL_META.to_vec(),
            value: encode(meta, CODE_META_WRITE, "kernel meta")?,
        });
        ops.push(ControlOp::Put {
            table: TABLE_META,
            key: KEY_CURRENT.to_vec(),
            value: encode(current, CODE_META_WRITE, "current v-kernel")?,
        });
        ops.push(ControlOp::Put {
            table: TABLE_MAPPING,
            key: KEY_MAPPING.to_vec(),
            value: mapping.to_bytes()?,
        });
        for (id, record) in records {
            ops.push(ControlOp::Put {
                table: TABLE_VKERNELS,
                key: id.as_bytes().to_vec(),
                value: encode(record, CODE_META_WRITE, "v-kernel record")?,
            });
        }
        for (vk_id, store) in grants {
            if !valid_grant_part(vk_id) {
                continue;
            }
            for (caller, paths) in &store.grants {
                if !valid_grant_part(caller) {
                    continue;
                }
                for path in paths {
                    let Some(canonical) = clevis_rpc::canonical_grant_path(path) else {
                        continue;
                    };
                    if !valid_grant_part(&canonical) {
                        continue;
                    }
                    ops.push(ControlOp::Put {
                        table: TABLE_GRANTS,
                        key: grant_key(vk_id, caller, &canonical),
                        value: b"1".to_vec(),
                    });
                }
            }
        }
        for entry in audit {
            ops.push(ControlOp::Put {
                table: TABLE_AUDIT,
                key: entry.seq.to_be_bytes().to_vec(),
                value: encode(entry, CODE_META_WRITE, "audit entry")?,
            });
        }
        self.apply_ops(ops, CODE_META_WRITE, "seed kernel control store")
    }

    pub fn load_kernel_meta(&self) -> Result<Option<KernelMeta>, CoreError> {
        match self.get_raw(
            TABLE_META,
            KEY_KERNEL_META,
            CODE_META_CORRUPT,
            "read kernel meta",
        )? {
            Some(bytes) => Ok(Some(decode(&bytes, CODE_META_CORRUPT, "kernel meta")?)),
            None => Ok(None),
        }
    }

    pub fn save_kernel_meta(&self, meta: &KernelMeta) -> Result<(), CoreError> {
        let bytes = encode(meta, CODE_META_WRITE, "kernel meta")?;
        self.put_raw(
            TABLE_META,
            KEY_KERNEL_META,
            &bytes,
            CODE_META_WRITE,
            "write kernel meta",
        )
    }

    pub fn load_current(&self) -> Result<Option<CurrentMeta>, CoreError> {
        match self.get_raw(
            TABLE_META,
            KEY_CURRENT,
            CODE_META_CORRUPT,
            "read current v-kernel",
        )? {
            Some(bytes) => Ok(Some(decode(&bytes, CODE_META_CORRUPT, "current v-kernel")?)),
            None => Ok(None),
        }
    }

    pub fn save_current(&self, current: &CurrentMeta) -> Result<(), CoreError> {
        let bytes = encode(current, CODE_META_WRITE, "current v-kernel")?;
        self.put_raw(
            TABLE_META,
            KEY_CURRENT,
            &bytes,
            CODE_META_WRITE,
            "write current v-kernel",
        )
    }

    pub fn load_mapping(&self) -> Result<Option<MappingRegistry>, CoreError> {
        match self.get_raw(
            TABLE_MAPPING,
            KEY_MAPPING,
            "KERNEL_MAPPING_CORRUPT",
            "read mapping registry",
        )? {
            Some(bytes) => Ok(Some(MappingRegistry::from_bytes(&bytes)?)),
            None => Ok(None),
        }
    }

    pub fn save_mapping(&self, mapping: &MappingRegistry) -> Result<(), CoreError> {
        let bytes = mapping.to_bytes()?;
        self.put_raw(
            TABLE_MAPPING,
            KEY_MAPPING,
            &bytes,
            CODE_META_WRITE,
            "write mapping registry",
        )
    }

    pub fn save_vkernel(&self, record: &VKernelRecord) -> Result<(), CoreError> {
        let bytes = encode(record, CODE_META_WRITE, "v-kernel record")?;
        self.put_raw(
            TABLE_VKERNELS,
            record.id.as_bytes(),
            &bytes,
            CODE_META_WRITE,
            "write v-kernel record",
        )
    }

    pub fn save_vkernel_and_mapping(
        &self,
        record: &VKernelRecord,
        mapping: &MappingRegistry,
    ) -> Result<(), CoreError> {
        let ops = vec![
            ControlOp::Put {
                table: TABLE_VKERNELS,
                key: record.id.as_bytes().to_vec(),
                value: encode(record, CODE_META_WRITE, "v-kernel record")?,
            },
            ControlOp::Put {
                table: TABLE_MAPPING,
                key: KEY_MAPPING.to_vec(),
                value: mapping.to_bytes()?,
            },
        ];
        self.apply_ops(ops, CODE_META_WRITE, "write v-kernel record and mapping")
    }

    fn grant_keys_for_vkernel(&self, vk_id: &str) -> Result<Vec<Vec<u8>>, CoreError> {
        let prefix = grant_prefix(vk_id);
        self.store
            .list(TABLE_GRANTS, &prefix, 0)
            .map_err(|error| map_store_error(CODE_META_WRITE, "list v-kernel grants", error))
    }

    pub fn delete_vkernel(
        &self,
        vk_id: &str,
        mapping: Option<&MappingRegistry>,
    ) -> Result<(), CoreError> {
        let _guard = self.lock_writer()?;
        let mut ops = Vec::new();
        if let Some(mapping) = mapping {
            ops.push(ControlOp::Put {
                table: TABLE_MAPPING,
                key: KEY_MAPPING.to_vec(),
                value: mapping.to_bytes()?,
            });
        }
        ops.push(ControlOp::Delete {
            table: TABLE_VKERNELS,
            key: vk_id.as_bytes().to_vec(),
        });
        for key in self.grant_keys_for_vkernel(vk_id)? {
            ops.push(ControlOp::Delete {
                table: TABLE_GRANTS,
                key,
            });
        }
        self.apply_ops_unlocked(ops, CODE_META_WRITE, "delete v-kernel record")
    }

    pub fn load_vkernels(&self) -> Result<BTreeMap<String, VKernelRecord>, CoreError> {
        let rows = self
            .store
            .list_rows(TABLE_VKERNELS)
            .map_err(|error| map_store_error(CODE_META_CORRUPT, "read v-kernel records", error))?;
        let mut records = BTreeMap::new();
        for (key, value) in rows {
            let key_str = std::str::from_utf8(&key).map_err(|_| {
                CoreError::kernel(CODE_META_CORRUPT, "v-kernel record key is not UTF-8")
            })?;
            let record: VKernelRecord = decode(&value, CODE_META_CORRUPT, "v-kernel record")?;
            if record.id != key_str {
                return Err(CoreError::kernel(
                    CODE_META_CORRUPT,
                    format!(
                        "v-kernel record id {} does not match table key {key_str}",
                        record.id
                    ),
                ));
            }
            records.insert(key_str.to_string(), record);
        }
        Ok(records)
    }

    pub fn load_grants(&self) -> Result<BTreeMap<String, PermissionStore>, CoreError> {
        let rows = self
            .store
            .list_rows(TABLE_GRANTS)
            .map_err(|error| map_store_error(CODE_META_CORRUPT, "read v-kernel grants", error))?;
        let mut grants: BTreeMap<String, PermissionStore> = BTreeMap::new();
        for (key, _value) in rows {
            let Some((vk_id, caller, path)) = parse_grant_key(&key) else {
                return Err(CoreError::kernel(
                    CODE_META_CORRUPT,
                    "invalid grant row key in kernel control store",
                ));
            };
            grants
                .entry(vk_id.to_string())
                .or_default()
                .grant(caller.to_string(), path.to_string());
        }
        Ok(grants)
    }

    pub fn save_grant(
        &self,
        vk_id: &str,
        caller: &str,
        canonical_path: &str,
    ) -> Result<(), CoreError> {
        if !valid_grant_part(vk_id)
            || !valid_grant_part(caller)
            || !valid_grant_part(canonical_path)
        {
            return Err(CoreError::kernel(
                "DATA_VALIDATION",
                "grant key parts must be non-empty and must not contain NUL",
            ));
        }
        let key = grant_key(vk_id, caller, canonical_path);
        self.put_raw(
            TABLE_GRANTS,
            &key,
            b"1",
            CODE_META_WRITE,
            "write v-kernel grant",
        )
    }

    pub fn revoke_grant(
        &self,
        vk_id: &str,
        caller: &str,
        canonical_path: &str,
    ) -> Result<bool, CoreError> {
        let _guard = self.lock_writer()?;
        let key = grant_key(vk_id, caller, canonical_path);
        self.store
            .delete(TABLE_GRANTS, &key)
            .map_err(|error| map_store_error(CODE_META_WRITE, "delete v-kernel grant", error))
    }

    pub fn load_audit_entries(&self) -> Result<Vec<AuditEntry>, CoreError> {
        let rows = self
            .store
            .list_rows(TABLE_AUDIT)
            .map_err(|error| map_store_error(CODE_AUDIT_CORRUPT, "read audit entries", error))?;
        let mut entries = Vec::with_capacity(rows.len());
        for (_key, value) in rows {
            entries.push(decode::<AuditEntry>(
                &value,
                CODE_AUDIT_CORRUPT,
                "audit entry",
            )?);
        }
        Ok(entries)
    }
    /// Returns up to `limit` audit entries newest-first (descending seq key),
    /// decoding only rows visited by the reverse scan and keeping those that
    /// pass `matches`. Avoids cloning and decoding the whole audit table.
    pub fn load_audit_entries_desc(
        &self,
        limit: usize,
        mut matches: impl FnMut(&AuditEntry) -> bool,
    ) -> Result<Vec<AuditEntry>, CoreError> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let mut entries = Vec::with_capacity(limit.min(512));
        let mut decode_error: Option<CoreError> = None;
        self.store
            .visit_rows_rev(TABLE_AUDIT, |_key, value| {
                if entries.len() >= limit {
                    return false;
                }
                match decode::<AuditEntry>(value, CODE_AUDIT_CORRUPT, "audit entry") {
                    Ok(entry) => {
                        if matches(&entry) {
                            entries.push(entry);
                        }
                        entries.len() < limit
                    }
                    Err(error) => {
                        decode_error = Some(error);
                        false
                    }
                }
            })
            .map_err(|error| map_store_error(CODE_AUDIT_CORRUPT, "read audit entries", error))?;
        if let Some(error) = decode_error {
            return Err(error);
        }
        Ok(entries)
    }

    /// Returns the sequence number of the newest audit entry without reading
    /// the rest of the table.
    pub fn latest_audit_seq(&self) -> Result<Option<u64>, CoreError> {
        let mut latest = None;
        self.store
            .visit_rows_rev(TABLE_AUDIT, |key, _value| {
                if let Ok(bytes) = <[u8; 8]>::try_from(key) {
                    latest = Some(u64::from_be_bytes(bytes));
                    return false;
                }
                // Skip malformed non-8-byte keys instead of misreading the table.
                true
            })
            .map_err(|error| map_store_error(CODE_AUDIT_CORRUPT, "read latest audit seq", error))?;
        Ok(latest)
    }

    /// Writes a full snapshot and truncates the WAL. Callers use this after
    /// large deletions so replay does not have to re-apply them forever.
    pub fn checkpoint(&self) -> Result<(), CoreError> {
        let _guard = self.lock_writer()?;
        self.store.checkpoint().map_err(|error| {
            map_store_error(CODE_META_WRITE, "checkpoint kernel control store", error)
        })
    }

    /// Deletes the oldest audit rows until at most `keep` remain, returning
    /// how many rows were removed. Deletes are batched into bounded WAL
    /// records so retention does not create unbounded write amplification.
    pub fn prune_audit_to(&self, keep: usize) -> Result<usize, CoreError> {
        const PRUNE_BATCH: usize = 65_536;
        let _guard = self.lock_writer()?;
        let mut remaining = self
            .store
            .row_count(TABLE_AUDIT)
            .map_err(|error| map_store_error(CODE_AUDIT_CORRUPT, "count audit entries", error))?
            .saturating_sub(keep);
        let mut removed = 0usize;
        while remaining > 0 {
            let batch = remaining.min(PRUNE_BATCH);
            let keys = self
                .store
                .list(TABLE_AUDIT, &[], batch as u32)
                .map_err(|error| map_store_error(CODE_AUDIT_CORRUPT, "list audit keys", error))?;
            if keys.is_empty() {
                break;
            }
            let actual = keys.len();
            let ops = keys
                .into_iter()
                .map(|key| ControlOp::Delete {
                    table: TABLE_AUDIT,
                    key,
                })
                .collect();
            self.apply_ops_unlocked(ops, CODE_AUDIT_WRITE, "prune audit entries")?;
            removed += actual;
            remaining = remaining.saturating_sub(actual);
        }
        Ok(removed)
    }

    pub fn append_audit(&self, entry: &AuditEntry) -> Result<(), CoreError> {
        let bytes = encode(entry, CODE_AUDIT_WRITE, "audit entry")?;
        self.put_raw(
            TABLE_AUDIT,
            &entry.seq.to_be_bytes(),
            &bytes,
            CODE_AUDIT_WRITE,
            "write audit entry",
        )
    }

    #[allow(dead_code)]
    pub(crate) fn raw_rows(&self, table: &str) -> Result<Vec<(Vec<u8>, Vec<u8>)>, CoreError> {
        self.store
            .list_rows(table)
            .map_err(|error| map_store_error(CODE_META_CORRUPT, "read kernel control table", error))
    }

    #[allow(dead_code)]
    pub(crate) fn raw_put(&self, table: &str, key: &[u8], value: &[u8]) -> Result<(), CoreError> {
        self.put_raw(
            table,
            key,
            value,
            CODE_META_WRITE,
            "write kernel control table",
        )
    }

    // ------------------------------------------------------------------
    // Scope (path node attribute) policies.

    fn scope_key(&self, vk_id: &str, scope: &str) -> Result<Vec<u8>, CoreError> {
        if !valid_grant_part(vk_id) || !valid_grant_part(scope) {
            return Err(CoreError::kernel(
                "DATA_VALIDATION",
                "scope key parts must be non-empty and must not contain NUL",
            ));
        }
        let mut key = Vec::with_capacity(vk_id.len() + scope.len() + 8);
        for part in [vk_id, scope] {
            let len = u32::try_from(part.len()).expect("scope key segment exceeds u32");
            key.extend_from_slice(&len.to_be_bytes());
            key.extend_from_slice(part.as_bytes());
        }
        Ok(key)
    }

    pub fn load_scope(&self, vk_id: &str, scope: &str) -> Result<Option<ScopePolicy>, CoreError> {
        let key = self.scope_key(vk_id, scope)?;
        match self.get_raw(TABLE_SCOPES, &key, CODE_META_CORRUPT, "read scope policy")? {
            Some(bytes) => Ok(Some(decode(&bytes, CODE_META_CORRUPT, "scope policy")?)),
            None => Ok(None),
        }
    }

    pub fn save_scope(&self, vk_id: &str, policy: &ScopePolicy) -> Result<(), CoreError> {
        let key = self.scope_key(vk_id, &policy.scope)?;
        let bytes = encode(policy, CODE_META_WRITE, "scope policy")?;
        self.put_raw(
            TABLE_SCOPES,
            &key,
            &bytes,
            CODE_META_WRITE,
            "write scope policy",
        )
    }

    pub fn delete_scope(&self, vk_id: &str, scope: &str) -> Result<bool, CoreError> {
        let key = self.scope_key(vk_id, scope)?;
        let _guard = self.lock_writer()?;
        self.store
            .delete(TABLE_SCOPES, &key)
            .map_err(|error| map_store_error(CODE_META_WRITE, "delete scope policy", error))
    }

    pub fn load_scopes_for(&self, vk_id: &str) -> Result<Vec<ScopePolicy>, CoreError> {
        let rows = self
            .store
            .list_rows(TABLE_SCOPES)
            .map_err(|error| map_store_error(CODE_META_CORRUPT, "list scope policies", error))?;
        let mut policies = Vec::with_capacity(rows.len());
        for (raw_key, value) in rows {
            let Some((row_vk, row_scope)) = parse_scope_key(&raw_key) else {
                return Err(CoreError::kernel(
                    CODE_META_CORRUPT,
                    "invalid scope row key in kernel control store",
                ));
            };
            if row_vk != vk_id {
                continue;
            }
            let mut policy: ScopePolicy = decode(&value, CODE_META_CORRUPT, "scope policy")?;
            policy.scope = row_scope.to_string();
            policies.push(policy);
        }
        policies.sort_by(|left, right| left.scope.cmp(&right.scope));
        Ok(policies)
    }

    // ------------------------------------------------------------------
    // Applied manifest resource records.

    fn applied_key(
        &self,
        vk_id: &str,
        kind: &str,
        namespace: &str,
        name: &str,
    ) -> Result<Vec<u8>, CoreError> {
        for part in [vk_id, kind, namespace, name] {
            if !valid_grant_part(part) {
                return Err(CoreError::kernel(
                    "DATA_VALIDATION",
                    "applied key parts must be non-empty and must not contain NUL",
                ));
            }
        }
        let mut key = Vec::new();
        for part in [vk_id, kind, namespace, name] {
            let len = u32::try_from(part.len()).expect("applied key segment exceeds u32");
            key.extend_from_slice(&len.to_be_bytes());
            key.extend_from_slice(part.as_bytes());
        }
        Ok(key)
    }

    #[allow(dead_code)]
    pub fn save_applied(
        &self,
        vk_id: &str,
        kind: &str,
        namespace: &str,
        name: &str,
        record: &AppliedRecord,
    ) -> Result<(), CoreError> {
        let key = self.applied_key(vk_id, kind, namespace, name)?;
        let bytes = encode(record, CODE_META_WRITE, "applied resource record")?;
        self.put_raw(
            TABLE_APPLIED,
            &key,
            &bytes,
            CODE_META_WRITE,
            "write applied resource record",
        )
    }

    pub fn load_applied(
        &self,
        vk_id: &str,
        kind: &str,
        namespace: &str,
        name: &str,
    ) -> Result<Option<AppliedRecord>, CoreError> {
        let key = self.applied_key(vk_id, kind, namespace, name)?;
        match self.get_raw(
            TABLE_APPLIED,
            &key,
            CODE_META_CORRUPT,
            "read applied resource record",
        )? {
            Some(bytes) => Ok(Some(decode(
                &bytes,
                CODE_META_CORRUPT,
                "applied resource record",
            )?)),
            None => Ok(None),
        }
    }

    #[allow(dead_code)]
    pub fn delete_applied(
        &self,
        vk_id: &str,
        kind: &str,
        namespace: &str,
        name: &str,
    ) -> Result<(), CoreError> {
        let key = self.applied_key(vk_id, kind, namespace, name)?;
        let _guard = self.lock_writer()?;
        self.store
            .delete(TABLE_APPLIED, &key)
            .map(|_| ())
            .map_err(|error| {
                map_store_error(CODE_META_WRITE, "delete applied resource record", error)
            })
    }

    pub fn load_applied_for(
        &self,
        vk_id: &str,
    ) -> Result<Vec<(String, String, String, AppliedRecord)>, CoreError> {
        let rows = self
            .store
            .list_rows(TABLE_APPLIED)
            .map_err(|error| map_store_error(CODE_META_CORRUPT, "list applied resources", error))?;
        let mut records = Vec::with_capacity(rows.len());
        for (raw_key, value) in rows {
            let mut rest: &[u8] = &raw_key;
            let mut parts = Vec::with_capacity(4);
            let mut ok = true;
            while !rest.is_empty() {
                if rest.len() < 4 {
                    ok = false;
                    break;
                }
                let seg_len = u32::from_be_bytes([rest[0], rest[1], rest[2], rest[3]]) as usize;
                let body = &rest[4..];
                if body.len() < seg_len {
                    ok = false;
                    break;
                }
                let (segment, tail) = body.split_at(seg_len);
                match std::str::from_utf8(segment) {
                    Ok(text) => parts.push(text.to_string()),
                    Err(_) => {
                        ok = false;
                        break;
                    }
                }
                rest = tail;
            }
            if !ok || parts.len() != 4 {
                return Err(CoreError::kernel(
                    CODE_META_CORRUPT,
                    "invalid applied row key in kernel control store",
                ));
            }
            if parts[0] != vk_id {
                continue;
            }
            let record: AppliedRecord =
                decode(&value, CODE_META_CORRUPT, "applied resource record")?;
            records.push((parts[1].clone(), parts[2].clone(), parts[3].clone(), record));
        }
        Ok(records)
    }
}

/// One atomic control-store mutation used by the declarative apply pipeline.
pub(crate) enum ControlMutation {
    PutScope {
        vk_id: String,
        policy: ScopePolicy,
    },
    DeleteScope {
        vk_id: String,
        scope: String,
    },
    PutApplied {
        vk_id: String,
        kind: String,
        namespace: String,
        name: String,
        record: AppliedRecord,
    },
    DeleteApplied {
        vk_id: String,
        kind: String,
        namespace: String,
        name: String,
    },
    PutGrant {
        vk_id: String,
        caller: String,
        path: String,
    },
}

impl ControlStore {
    /// Applies a batch of scope/applied/grant mutations in a single store
    /// transaction so a manifest is either fully applied or untouched.
    pub(crate) fn commit_mutations(
        &self,
        mutations: Vec<ControlMutation>,
    ) -> Result<(), CoreError> {
        let mut ops = Vec::with_capacity(mutations.len());
        for mutation in mutations {
            match mutation {
                ControlMutation::PutScope { vk_id, policy } => {
                    let key = self.scope_key(&vk_id, &policy.scope)?;
                    ops.push(ControlOp::Put {
                        table: TABLE_SCOPES,
                        key,
                        value: encode(&policy, CODE_META_WRITE, "scope policy")?,
                    });
                }
                ControlMutation::DeleteScope { vk_id, scope } => {
                    let key = self.scope_key(&vk_id, &scope)?;
                    ops.push(ControlOp::Delete {
                        table: TABLE_SCOPES,
                        key,
                    });
                }
                ControlMutation::PutApplied {
                    vk_id,
                    kind,
                    namespace,
                    name,
                    record,
                } => {
                    let key = self.applied_key(&vk_id, &kind, &namespace, &name)?;
                    ops.push(ControlOp::Put {
                        table: TABLE_APPLIED,
                        key,
                        value: encode(&record, CODE_META_WRITE, "applied resource record")?,
                    });
                }
                ControlMutation::DeleteApplied {
                    vk_id,
                    kind,
                    namespace,
                    name,
                } => {
                    let key = self.applied_key(&vk_id, &kind, &namespace, &name)?;
                    ops.push(ControlOp::Delete {
                        table: TABLE_APPLIED,
                        key,
                    });
                }
                ControlMutation::PutGrant {
                    vk_id,
                    caller,
                    path,
                } => {
                    if !valid_grant_part(&vk_id)
                        || !valid_grant_part(&caller)
                        || !valid_grant_part(&path)
                    {
                        return Err(CoreError::kernel(
                            "DATA_VALIDATION",
                            "grant key parts must be non-empty and must not contain NUL",
                        ));
                    }
                    ops.push(ControlOp::Put {
                        table: TABLE_GRANTS,
                        key: grant_key(&vk_id, &caller, &path),
                        value: b"1".to_vec(),
                    });
                }
            }
        }
        self.apply_ops(ops, CODE_META_WRITE, "commit apply mutations")
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel::audit::AuditEntry;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn test_control() -> (ControlStore, std::path::PathBuf) {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "clevis-control-audit-{}-{nanos}",
            std::process::id()
        ));
        let stores = KernelStoreManager::new(&dir);
        let (store, _created) = ControlStore::open(&stores).unwrap();
        (store, dir)
    }

    fn audit_entry(seq: u64, op: &str) -> AuditEntry {
        AuditEntry {
            seq,
            ts_ms: 1000 + seq,
            vkernel: "default".into(),
            actor: "cli".into(),
            op: op.into(),
            object: "plugin".into(),
            store_uid: None,
            physical_table: None,
            outcome: "ok".into(),
            detail: String::new(),
        }
    }

    #[test]
    fn audit_desc_scan_filters_and_prunes_to_bound() {
        let (store, dir) = test_control();
        for seq in 1..=30u64 {
            let op = if seq % 2 == 0 { "odd.op" } else { "even.op" };
            store.append_audit(&audit_entry(seq, op)).unwrap();
        }
        assert_eq!(store.latest_audit_seq().unwrap(), Some(30));

        let newest = store.load_audit_entries_desc(5, |_| true).unwrap();
        let seqs: Vec<u64> = newest.iter().map(|entry| entry.seq).collect();
        assert_eq!(seqs, vec![30, 29, 28, 27, 26]);
        assert_eq!(store.load_audit_entries_desc(0, |_| true).unwrap().len(), 0);
        let filtered = store
            .load_audit_entries_desc(3, |entry| entry.op == "odd.op")
            .unwrap();
        let seqs: Vec<u64> = filtered.iter().map(|entry| entry.seq).collect();
        assert_eq!(seqs, vec![30, 28, 26]);

        // Pruning removes the oldest rows and keeps the newest ones + seq.
        assert_eq!(store.prune_audit_to(10).unwrap(), 20);
        let kept = store.load_audit_entries_desc(100, |_| true).unwrap();
        assert_eq!(kept.len(), 10);
        assert_eq!(kept.first().unwrap().seq, 30);
        assert_eq!(kept.last().unwrap().seq, 21);
        assert_eq!(store.latest_audit_seq().unwrap(), Some(30));
        assert_eq!(store.prune_audit_to(10).unwrap(), 0);

        drop(store);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
