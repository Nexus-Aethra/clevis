#[rustfmt::skip]
#[path = "generated/rpc/mod.rs"]
mod rpc;

use clevis_manifest::normalize_path;
use clevis_plugin_sdk::{export_plugin, HostContext, Plugin};
use clevis_rpc::{decode_typed, encode_typed, RpcError, RpcRequest};
use rpc::imports::common_storage::Client as StorageClient;
use rpc::provides::common_registry;
use rpc::types::*;

const STORAGE_PATH: &str = "/common/registry";
const KEY_PREFIX: &str = "entry/";
const ADMIN_CALLERS: &[&str] = &["host", "cli", "cli-control"];

struct RegistryPlugin {
    host: HostContext,
}

impl Plugin for RegistryPlugin {
    const INTERFACE_HASH: u64 = rpc::INTERFACE_HASH;
    const STATE_SCHEMA: u32 = rpc::STATE_SCHEMA;
    const CAPABILITIES: u64 = clevis_plugin_sdk::clevis_abi::CAP_SYNC;

    fn new(host: HostContext, _config: &[u8]) -> Result<Self, RpcError> {
        Ok(Self { host })
    }

    fn invoke(&mut self, request: RpcRequest) -> Result<Vec<u8>, RpcError> {
        match (request.service.as_str(), request.method.as_str()) {
            (common_registry::PATH, common_registry::REGISTER) => {
                let input: RegistryRegisterRequest = decode_typed(&request.payload)?;
                let entry = self.build_entry(input)?;
                self.register_entry(entry)?;
                encode_typed(&true)
            }
            (common_registry::PATH, common_registry::REMOVE) => {
                let input: RegistryRemoveRequest = decode_typed(&request.payload)?;
                let owner = self.resolve_remove_owner(&input.owner)?;
                validate_component("owner", &owner)?;
                validate_component("id", &input.id)?;
                let deleted = StorageClient::new(&self.host).delete(&StorageDeleteRequest {
                    path: STORAGE_PATH.into(),
                    key: entry_key(&owner, &input.id),
                })?;
                encode_typed(&deleted)
            }
            (common_registry::PATH, common_registry::LIST) => {
                let input: RegistryListRequest = decode_typed(&request.payload)?;
                let mut entries = self.load_entries()?;
                entries.retain(|entry| {
                    (input.owner.is_empty() || entry.owner == input.owner)
                        && (input.kind.is_empty() || entry.kind == input.kind)
                        && (input.prefix.is_empty() || entry.id.starts_with(&input.prefix))
                });
                entries.sort_by(|left, right| {
                    left.order
                        .cmp(&right.order)
                        .then_with(|| left.owner.cmp(&right.owner))
                        .then_with(|| left.id.cmp(&right.id))
                });
                encode_typed(&RegistryListResponse { entries })
            }
            (common_registry::PATH, common_registry::RESOLVE) => {
                let input: RegistryResolveRequest = decode_typed(&request.payload)?;
                validate_component("id", &input.id)?;
                let entries = self.load_entries()?;
                let entry = entries
                    .into_iter()
                    .filter(|entry| entry.id == input.id && entry.kind == "launch")
                    .min_by(|left, right| left.owner.cmp(&right.owner));
                match entry {
                    Some(entry) => encode_typed(&RegistryResolveResponse { found: true, entry }),
                    None => encode_typed(&RegistryResolveResponse {
                        found: false,
                        entry: empty_entry(),
                    }),
                }
            }
            _ => Err(RpcError::new("NOT_FOUND", "unknown registry method")),
        }
    }
}

impl RegistryPlugin {
    fn build_entry(&self, input: RegistryRegisterRequest) -> Result<RegistryEntry, RpcError> {
        let caller = self.host.caller_id()?;
        let caller_mount = self.host.caller_mount()?.unwrap_or_default();
        let requested = input.owner.trim();
        let privileged = ADMIN_CALLERS.contains(&caller.as_str());
        let owner = if requested.is_empty() {
            caller.clone()
        } else if requested == caller || privileged {
            requested.to_string()
        } else {
            return Err(RpcError::new(
                "PERMISSION_DENIED",
                format!("caller {caller} cannot modify registry namespace {requested}"),
            ));
        };
        validate_component("owner", &owner)?;
        validate_component("id", &input.id)?;
        let kind = if input.kind.trim().is_empty() {
            "launch".to_string()
        } else {
            validate_component("kind", input.kind.trim())?;
            input.kind.trim().to_string()
        };
        if input.payload.len() > 64 * 1024 {
            return Err(RpcError::new("BAD_REQUEST", "payload exceeds 64 KiB"));
        }
        let target_service = if input.target_service.trim().is_empty() {
            String::new()
        } else {
            normalize_path(input.target_service.trim())
                .ok_or_else(|| RpcError::new("BAD_REQUEST", "invalid target service path"))?
        };
        let target_method = input.target_method.trim().to_string();
        if !target_service.is_empty() && target_method.is_empty() {
            return Err(RpcError::new(
                "BAD_REQUEST",
                "target method is required when target service is set",
            ));
        }
        let title = if input.title.trim().is_empty() {
            input.id.clone()
        } else {
            input.title.trim().to_string()
        };
        let owner_mount = if owner == caller {
            caller_mount
        } else {
            String::new()
        };
        Ok(RegistryEntry {
            owner,
            owner_mount,
            id: input.id,
            kind,
            title,
            description: input.description,
            icon: input.icon,
            target_service,
            target_method,
            payload: input.payload,
            order: input.order,
            enabled: input.enabled,
        })
    }

    fn resolve_remove_owner(&self, requested: &str) -> Result<String, RpcError> {
        let caller = self.host.caller_id()?;
        let requested = requested.trim();
        if requested.is_empty() {
            return Ok(caller);
        }
        if requested == caller || ADMIN_CALLERS.contains(&caller.as_str()) {
            return Ok(requested.to_string());
        }
        Err(RpcError::new(
            "PERMISSION_DENIED",
            format!("caller {caller} cannot remove entries owned by {requested}"),
        ))
    }

    fn register_entry(&self, entry: RegistryEntry) -> Result<(), RpcError> {
        if entry.kind == "launch" {
            for existing in self.load_entries()? {
                if existing.kind == "launch"
                    && existing.id == entry.id
                    && existing.owner != entry.owner
                {
                    return Err(RpcError::new(
                        "CONFLICT",
                        format!(
                            "launch entry {} is already registered by {}",
                            entry.id, existing.owner
                        ),
                    ));
                }
            }
        }
        let payload = encode_typed(&entry)?;
        let stored = StorageClient::new(&self.host).put(&StoragePutRequest {
            path: STORAGE_PATH.into(),
            key: entry_key(&entry.owner, &entry.id),
            payload,
        })?;
        if stored {
            Ok(())
        } else {
            Err(RpcError::new("STORE", "storage put returned false"))
        }
    }

    fn load_entries(&self) -> Result<Vec<RegistryEntry>, RpcError> {
        let client = StorageClient::new(&self.host);
        let keys = client
            .list(&StorageListRequest {
                path: STORAGE_PATH.into(),
                prefix: KEY_PREFIX.into(),
            })?
            .keys;
        let mut entries = Vec::with_capacity(keys.len());
        for key in keys {
            let response = client.get(&StorageGetRequest {
                path: STORAGE_PATH.into(),
                key: key.clone(),
            })?;
            if !response.found {
                continue;
            }
            let entry: RegistryEntry = decode_typed(&response.payload).map_err(|error| {
                RpcError::new(
                    "CORRUPT",
                    format!("failed to decode registry entry {key}: {error}"),
                )
            })?;
            entries.push(entry);
        }
        Ok(entries)
    }
}

fn entry_key(owner: &str, id: &str) -> String {
    format!("{KEY_PREFIX}{owner}/{id}")
}

fn validate_component(label: &str, value: &str) -> Result<(), RpcError> {
    if value.is_empty()
        || value.len() > 128
        || !value
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-'))
    {
        return Err(RpcError::new(
            "BAD_REQUEST",
            format!("invalid registry {label}: {value}"),
        ));
    }
    Ok(())
}

fn empty_entry() -> RegistryEntry {
    RegistryEntry {
        owner: String::new(),
        owner_mount: String::new(),
        id: String::new(),
        kind: String::new(),
        title: String::new(),
        description: String::new(),
        icon: String::new(),
        target_service: String::new(),
        target_method: String::new(),
        payload: Vec::new(),
        order: 0,
        enabled: false,
    }
}

export_plugin!(RegistryPlugin, "registry", "0.1.0");

#[cfg(test)]
mod tests {
    use super::{entry_key, validate_component};

    #[test]
    fn registry_components_and_keys_are_strict() {
        assert!(validate_component("owner", "storage-demo").is_ok());
        assert!(validate_component("id", "system.status").is_ok());
        assert!(validate_component("id", "bad/id").is_err());
        assert!(validate_component("owner", "").is_err());
        assert_eq!(
            entry_key("demo", "system.status"),
            "entry/demo/system.status"
        );
    }
}
