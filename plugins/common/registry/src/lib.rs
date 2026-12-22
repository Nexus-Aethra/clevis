#[rustfmt::skip]
#[path = "generated/rpc/mod.rs"]
mod rpc;

use clevis_manifest::normalize_path;
use clevis_plugin_sdk::{export_plugin, HostContext, Plugin};
use clevis_registry::{
    normalize_locale, RegistryEntry, RegistryEntryV1, RegistryListRequest, RegistryListResponse,
    RegistryLocalizedText, RegistryPackageMetadata, RegistryRegisterRequest, RegistryRemoveRequest,
    RegistryResolveRequest, RegistryResolveResponse, MAX_ICON_PNG_BYTES,
};
use clevis_rpc::{decode_typed, encode_typed, RpcError, RpcRequest};
use rpc::imports::common_storage::Client as StorageClient;
use rpc::provides::common_registry;
use rpc::types::{StorageDeleteRequest, StorageGetRequest, StorageListRequest, StoragePutRequest};

const STORAGE_PATH: &str = "/common/registry";
const KEY_PREFIX_V1: &str = "entry/";
const KEY_PREFIX_V2: &str = "entry-v2/";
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
                let client = StorageClient::new(&self.host);
                let removed_v2 = client.delete(&StorageDeleteRequest {
                    path: STORAGE_PATH.into(),
                    key: entry_key_v2(&owner, &input.id),
                })?;
                let removed_v1 = client.delete(&StorageDeleteRequest {
                    path: STORAGE_PATH.into(),
                    key: entry_key_v1(&owner, &input.id),
                })?;
                encode_typed(&(removed_v2 || removed_v1))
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
                        entry: RegistryEntry::empty(),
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
        validate_text("title", &input.title, 256, false)?;
        validate_text("description", &input.description, 4096, true)?;
        validate_text("icon", &input.icon, 128, false)?;
        validate_text("socket", &input.socket, 1024, false)?;
        validate_localized(&input.localized)?;
        validate_png(&input.icon_png)?;
        let package = input.package.normalized(&input.id);
        validate_package(&package)?;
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
            localized: input.localized,
            icon_png: input.icon_png,
            package,
            socket: input.socket,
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
        let client = StorageClient::new(&self.host);
        let stored = client.put(&StoragePutRequest {
            path: STORAGE_PATH.into(),
            key: entry_key_v2(&entry.owner, &entry.id),
            payload,
        })?;
        if !stored {
            return Err(RpcError::new("STORE", "storage put returned false"));
        }
        let _ = client.delete(&StorageDeleteRequest {
            path: STORAGE_PATH.into(),
            key: entry_key_v1(&entry.owner, &entry.id),
        });
        Ok(())
    }

    fn load_entries(&self) -> Result<Vec<RegistryEntry>, RpcError> {
        let client = StorageClient::new(&self.host);
        let mut entries = Vec::new();
        let mut seen = std::collections::HashSet::new();
        let v2_keys = client
            .list(&StorageListRequest {
                path: STORAGE_PATH.into(),
                prefix: KEY_PREFIX_V2.into(),
            })?
            .keys;
        for key in v2_keys {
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
            seen.insert((entry.owner.clone(), entry.id.clone()));
            entries.push(entry);
        }
        let v1_keys = client
            .list(&StorageListRequest {
                path: STORAGE_PATH.into(),
                prefix: KEY_PREFIX_V1.into(),
            })?
            .keys;
        for key in v1_keys {
            let response = client.get(&StorageGetRequest {
                path: STORAGE_PATH.into(),
                key: key.clone(),
            })?;
            if !response.found {
                continue;
            }
            let legacy: RegistryEntryV1 = decode_typed(&response.payload).map_err(|error| {
                RpcError::new(
                    "CORRUPT",
                    format!("failed to decode legacy registry entry {key}: {error}"),
                )
            })?;
            if seen.contains(&(legacy.owner.clone(), legacy.id.clone())) {
                continue;
            }
            let mut entry = RegistryEntry::from(legacy);
            entry.package = entry.package.normalized(&entry.id);
            let migrated = encode_typed(&entry)?;
            let stored = client.put(&StoragePutRequest {
                path: STORAGE_PATH.into(),
                key: entry_key_v2(&entry.owner, &entry.id),
                payload: migrated,
            })?;
            if !stored {
                return Err(RpcError::new(
                    "STORE",
                    "registry migration put returned false",
                ));
            }
            let _ = client.delete(&StorageDeleteRequest {
                path: STORAGE_PATH.into(),
                key,
            });
            seen.insert((entry.owner.clone(), entry.id.clone()));
            entries.push(entry);
        }
        Ok(entries)
    }
}

fn entry_key_v1(owner: &str, id: &str) -> String {
    format!("{KEY_PREFIX_V1}{owner}/{id}")
}

fn entry_key_v2(owner: &str, id: &str) -> String {
    format!("{KEY_PREFIX_V2}{owner}/{id}")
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

fn validate_text(
    label: &str,
    value: &str,
    max: usize,
    allow_newlines: bool,
) -> Result<(), RpcError> {
    if value.len() > max
        || value
            .chars()
            .any(|ch| ch.is_control() && !(allow_newlines && matches!(ch, '\n' | '\r' | '\t')))
    {
        return Err(RpcError::new(
            "BAD_REQUEST",
            format!("invalid registry {label}: text is too long or contains control characters"),
        ));
    }
    Ok(())
}

fn validate_localized(values: &[RegistryLocalizedText]) -> Result<(), RpcError> {
    if values.len() > 32 {
        return Err(RpcError::new("BAD_REQUEST", "localized entries exceed 32"));
    }
    let mut seen = std::collections::HashSet::new();
    for value in values {
        let locale = normalize_locale(&value.locale);
        if locale.is_empty()
            || locale.len() > 32
            || !locale
                .chars()
                .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_'))
        {
            return Err(RpcError::new("BAD_REQUEST", "invalid localized locale"));
        }
        if !seen.insert(locale) {
            return Err(RpcError::new("BAD_REQUEST", "duplicate localized locale"));
        }
        validate_text("localized title", &value.title, 256, false)?;
        validate_text("localized description", &value.description, 4096, true)?;
    }
    Ok(())
}

fn validate_png(bytes: &[u8]) -> Result<(), RpcError> {
    if bytes.is_empty() {
        return Ok(());
    }
    if bytes.len() > MAX_ICON_PNG_BYTES {
        return Err(RpcError::new("BAD_REQUEST", "icon PNG exceeds 512 KiB"));
    }
    let signature: [u8; 8] = [137, 80, 78, 71, 13, 10, 26, 10];
    if bytes.len() < 33 || !bytes.starts_with(&signature) || &bytes[12..16] != b"IHDR" {
        return Err(RpcError::new("BAD_REQUEST", "icon must be a valid PNG"));
    }
    Ok(())
}

fn validate_package(package: &RegistryPackageMetadata) -> Result<(), RpcError> {
    validate_text("package name", &package.name, 128, false)?;
    validate_text("package version", &package.version, 64, false)?;
    validate_text("package vendor", &package.vendor, 256, false)?;
    validate_text("package homepage", &package.homepage, 1024, false)?;
    validate_text("package license", &package.license, 128, false)?;
    validate_text("package categories", &package.categories, 512, false)?;
    if !package.name.trim().is_empty()
        && (!package
            .name
            .starts_with(|ch: char| ch.is_ascii_alphanumeric())
            || !package
                .name
                .chars()
                .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '-' | '+')))
    {
        return Err(RpcError::new("BAD_REQUEST", "invalid package name"));
    }
    if !package.version.trim().is_empty()
        && (!package
            .version
            .starts_with(|ch: char| ch.is_ascii_alphanumeric())
            || !package.version.chars().all(|ch| {
                ch.is_ascii_alphanumeric() || matches!(ch, '.' | '-' | '_' | '+' | '~' | ':')
            }))
    {
        return Err(RpcError::new("BAD_REQUEST", "invalid package version"));
    }
    Ok(())
}

export_plugin!(RegistryPlugin, "registry", "0.2.0");

#[cfg(test)]
mod tests {
    use super::{entry_key_v1, entry_key_v2, validate_component};

    #[test]
    fn registry_components_and_keys_are_strict() {
        assert!(validate_component("owner", "storage-demo").is_ok());
        assert!(validate_component("id", "system.status").is_ok());
        assert!(validate_component("id", "bad/id").is_err());
        assert!(validate_component("owner", "").is_err());
        assert_eq!(
            entry_key_v1("demo", "system.status"),
            "entry/demo/system.status"
        );
        assert_eq!(
            entry_key_v2("demo", "system.status"),
            "entry-v2/demo/system.status"
        );
    }
}
