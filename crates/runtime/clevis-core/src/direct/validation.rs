use super::types::{DirectError, DirectExecution, ServiceRecord};
use clevis_abi::{
    ClevisDirectDescriptor, ClevisDirectService, DirectDescriptorFn, DIRECT_ABI_VERSION,
    DIRECT_HOST_SERVICES_ABI_VERSION, DIRECT_STATUS_INVALID_ARGUMENT, DIRECT_STATUS_OK,
};
use clevis_manifest::{
    is_path_within, normalize_path, DirectProvideSpec, Manifest, DIRECT_TRUST_TRUSTED_NATIVE,
};
use clevis_trust::hex_encode;
use libloading::Library;

/// Shared policy check usable by a future Runtime hook: only native same
/// process plugins with trusted-native direct declarations may use direct ABI.
/// This entry point applies ordinary-plugin (non-system) path boundaries.
pub fn validate_direct_policy(
    manifest: &Manifest,
    execution: &DirectExecution,
) -> Result<(), DirectError> {
    validate_direct_policy_with_options(manifest, execution, false)
}

pub(crate) fn validate_direct_policy_with_options(
    manifest: &Manifest,
    execution: &DirectExecution,
    is_system: bool,
) -> Result<(), DirectError> {
    execution.validate()?;
    if manifest.plugin.backend != "native" {
        return Err(DirectError::PolicyDenied(format!(
            "backend {} cannot use direct ABI (native required)",
            manifest.plugin.backend
        )));
    }
    if manifest.plugin.layer != clevis_manifest::Layer::VKernel {
        return Err(DirectError::PolicyDenied(
            "direct declarations are restricted to layer v-kernel in v0".into(),
        ));
    }
    for spec in &manifest.direct_provides {
        if spec.trust != DIRECT_TRUST_TRUSTED_NATIVE {
            return Err(DirectError::PolicyDenied(format!(
                "direct provide {} trust {} is not trusted-native",
                spec.path, spec.trust
            )));
        }
        if spec.direct_abi_version != DIRECT_ABI_VERSION {
            return Err(DirectError::AbiMismatch(format!(
                "provide {} requests direct ABI {}, host supports {}",
                spec.path, spec.direct_abi_version, DIRECT_ABI_VERSION
            )));
        }
    }
    for spec in &manifest.direct_imports {
        if spec.trust != DIRECT_TRUST_TRUSTED_NATIVE {
            return Err(DirectError::PolicyDenied(format!(
                "direct import {} trust {} is not trusted-native",
                spec.path, spec.trust
            )));
        }
        if spec.direct_abi_version != DIRECT_ABI_VERSION {
            return Err(DirectError::AbiMismatch(format!(
                "import {} requests direct ABI {}, host supports {}",
                spec.path, spec.direct_abi_version, DIRECT_ABI_VERSION
            )));
        }
    }
    validate_direct_paths(manifest, is_system)
}

fn validate_direct_paths(manifest: &Manifest, is_system: bool) -> Result<(), DirectError> {
    let mount = manifest
        .plugin
        .mount
        .as_deref()
        .map(|mount| {
            let normalized = normalize_path(mount)
                .ok_or_else(|| DirectError::PolicyDenied(format!("invalid mount path: {mount}")))?;
            if clevis_rpc::is_lifecycle_namespace(&normalized) {
                return Err(DirectError::PolicyDenied(format!(
                    "direct plugin cannot mount reserved lifecycle path {normalized}"
                )));
            }
            let trusted_mount = normalized == "/system"
                || normalized.starts_with("/system/")
                || normalized == "/common"
                || normalized.starts_with("/common/");
            if is_system && !trusted_mount {
                return Err(DirectError::PolicyDenied(format!(
                    "system direct plugin requires a /system or /common mount, got {normalized}"
                )));
            }
            if !is_system && clevis_rpc::is_protected_shared_path(&normalized) {
                return Err(DirectError::PolicyDenied(format!(
                    "ordinary direct plugin cannot mount protected shared path {normalized}"
                )));
            }
            Ok(normalized)
        })
        .transpose()?;
    if mount.is_none() && !is_system && !manifest.direct_provides.is_empty() {
        return Err(DirectError::PolicyDenied(
            "ordinary direct plugin requires a mount grant for its direct services".into(),
        ));
    }
    for spec in &manifest.direct_provides {
        let path = normalize_path(&spec.path).ok_or_else(|| {
            DirectError::PolicyDenied(format!("invalid direct path: {}", spec.path))
        })?;
        if clevis_rpc::is_lifecycle_namespace(&path) {
            return Err(DirectError::PolicyDenied(format!(
                "direct provide cannot use reserved lifecycle path {path}"
            )));
        }
        if is_system {
            if !(clevis_rpc::is_system_path(&path) || clevis_rpc::is_common_path(&path)) {
                return Err(DirectError::PolicyDenied(format!(
                    "system direct plugin service outside /system or /common: {path}"
                )));
            }
        } else {
            if clevis_rpc::is_protected_shared_path(&path) {
                return Err(DirectError::PolicyDenied(format!(
                    "ordinary direct plugin cannot provide protected shared service {path}"
                )));
            }
            if let Some(mount) = &mount {
                if !is_path_within(mount, &path) {
                    return Err(DirectError::PolicyDenied(format!(
                        "direct provide {path} is outside mount grant {mount}"
                    )));
                }
            }
        }
    }
    for spec in &manifest.direct_imports {
        let path = normalize_path(&spec.path).ok_or_else(|| {
            DirectError::PolicyDenied(format!("invalid direct path: {}", spec.path))
        })?;
        if clevis_rpc::is_lifecycle_namespace(&path) {
            return Err(DirectError::PolicyDenied(format!(
                "direct import cannot use reserved lifecycle path {path}"
            )));
        }
        if !is_system && clevis_rpc::is_protected_shared_path(&path) {
            return Err(DirectError::PolicyDenied(format!(
                "ordinary direct plugin cannot import protected shared service {path}"
            )));
        }
    }
    Ok(())
}

pub(super) fn descriptor_symbol(manifest: &Manifest) -> Result<String, DirectError> {
    let mut symbols: Option<&str> = None;
    for spec in &manifest.direct_provides {
        match symbols {
            None => symbols = Some(spec.symbol.as_str()),
            Some(existing) if existing != spec.symbol => {
                return Err(DirectError::InvalidDescriptor(format!(
                    "direct provides disagree on descriptor symbol: {existing} vs {}",
                    spec.symbol
                )));
            }
            _ => {}
        }
    }
    let symbol = symbols.unwrap_or("clevis_plugin_direct_v1");
    Ok(format!("{symbol}\0"))
}

fn decode_utf8(bytes: &[u8], label: &str) -> Result<String, DirectError> {
    std::str::from_utf8(bytes)
        .map(|value| value.to_string())
        .map_err(|error| DirectError::InvalidDescriptor(format!("{label} is not UTF-8: {error}")))
}

fn decode_bytes<'a>(
    ptr: *const u8,
    len: usize,
    label: &str,
    max_len: usize,
) -> Result<&'a [u8], DirectError> {
    if len > max_len {
        return Err(DirectError::InvalidDescriptor(format!(
            "{label} length {len} exceeds {max_len}"
        )));
    }
    if len == 0 {
        return Ok(&[]);
    }
    if ptr.is_null() {
        return Err(DirectError::InvalidDescriptor(format!(
            "{label} pointer is null with length {len}"
        )));
    }
    Ok(unsafe { std::slice::from_raw_parts(ptr, len) })
}

pub(super) fn decode_id_version(
    descriptor: &ClevisDirectDescriptor,
) -> Result<(String, String), DirectError> {
    let id_bytes = decode_bytes(
        descriptor.plugin_id_ptr,
        descriptor.plugin_id_len,
        "plugin_id",
        256,
    )?;
    let version_bytes = decode_bytes(
        descriptor.version_ptr,
        descriptor.version_len,
        "version",
        128,
    )?;
    let id = decode_utf8(id_bytes, "plugin_id")?;
    let version = decode_utf8(version_bytes, "version")?;
    if id.is_empty() || version.is_empty() {
        return Err(DirectError::InvalidDescriptor(
            "plugin id/version must not be empty".into(),
        ));
    }
    Ok((id, version))
}

pub(super) fn validate_descriptor(
    library: &Library,
    manifest: &Manifest,
    artifact_hash: &str,
    symbol: &str,
) -> Result<(ClevisDirectDescriptor, Vec<ServiceRecord>), DirectError> {
    let descriptor_fn = unsafe {
        library
            .get::<DirectDescriptorFn>(symbol.as_bytes())
            .map_err(|error| {
                DirectError::Load(format!("missing direct symbol {symbol}: {error}"))
            })?
    };
    let descriptor_ptr =
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe { descriptor_fn() }))
            .map_err(|_| DirectError::Load("direct descriptor function panicked".into()))?;
    if descriptor_ptr.is_null() {
        return Err(DirectError::InvalidDescriptor(
            "clevis_plugin_direct_v1 returned null".into(),
        ));
    }
    let descriptor = unsafe { *descriptor_ptr };
    if (descriptor.struct_size as usize) < std::mem::size_of::<ClevisDirectDescriptor>() {
        return Err(DirectError::InvalidDescriptor(format!(
            "descriptor struct_size {} is smaller than {}",
            descriptor.struct_size,
            std::mem::size_of::<ClevisDirectDescriptor>()
        )));
    }
    if descriptor.direct_abi_version != DIRECT_ABI_VERSION {
        return Err(DirectError::AbiMismatch(format!(
            "plugin direct ABI {} does not match host {}",
            descriptor.direct_abi_version, DIRECT_ABI_VERSION
        )));
    }
    if descriptor.interface_hash != manifest.interface_hash() {
        return Err(DirectError::InterfaceHashMismatch {
            expected: manifest.interface_hash(),
            actual: descriptor.interface_hash,
        });
    }
    if descriptor.host_services_abi_version != 0
        && descriptor.host_services_abi_version != DIRECT_HOST_SERVICES_ABI_VERSION
    {
        return Err(DirectError::AbiMismatch(format!(
            "plugin host services ABI {} is unsupported (host {})",
            descriptor.host_services_abi_version, DIRECT_HOST_SERVICES_ABI_VERSION
        )));
    }
    let embedded = descriptor.artifact_hash;
    if embedded.iter().any(|byte| *byte != 0) {
        let embedded_hex = hex_encode(&embedded);
        if !embedded_hex.eq_ignore_ascii_case(artifact_hash) {
            return Err(DirectError::ArtifactHashMismatch {
                expected: embedded_hex,
                actual: artifact_hash.to_string(),
            });
        }
    }
    let (plugin_id, version) = decode_id_version(&descriptor)?;
    if plugin_id != manifest.plugin.id || version != manifest.plugin.version {
        return Err(DirectError::InvalidDescriptor(format!(
            "descriptor identity {} {} does not match manifest {} {}",
            plugin_id, version, manifest.plugin.id, manifest.plugin.version
        )));
    }
    let service_count = descriptor.service_count as usize;
    if service_count > 1024 {
        return Err(DirectError::InvalidDescriptor(format!(
            "service_count {service_count} exceeds 1024"
        )));
    }
    if service_count > 0 && descriptor.services.is_null() {
        return Err(DirectError::InvalidDescriptor(
            "services pointer is null with non-zero service_count".into(),
        ));
    }
    let mut records = Vec::with_capacity(service_count);
    for index in 0..service_count {
        let service = unsafe { *descriptor.services.add(index) };
        if (service.struct_size as usize) < std::mem::size_of::<ClevisDirectService>() {
            return Err(DirectError::InvalidDescriptor(format!(
                "service {index} struct_size {} is smaller than {}",
                service.struct_size,
                std::mem::size_of::<ClevisDirectService>()
            )));
        }
        let path_bytes = decode_bytes(service.path_ptr, service.path_len, "service path", 1024)?;
        let path = decode_utf8(path_bytes, "service path")?;
        let manifest_spec: &DirectProvideSpec = manifest
            .direct_provides
            .iter()
            .find(|spec| spec.path == path)
            .ok_or_else(|| {
                DirectError::InvalidDescriptor(format!(
                    "descriptor exposes undeclared direct service {path}"
                ))
            })?;
        if manifest_spec.api_version != service.api_version {
            return Err(DirectError::InvalidDescriptor(format!(
                "service {path} api version {} != manifest {}",
                service.api_version, manifest_spec.api_version
            )));
        }
        if service.vtable.is_null() || service.vtable_size < 8 {
            return Err(DirectError::InvalidDescriptor(format!(
                "service {path} has invalid vtable ptr/size"
            )));
        }
        if records
            .iter()
            .any(|existing: &ServiceRecord| existing.path == path)
        {
            return Err(DirectError::InvalidDescriptor(format!(
                "duplicate direct service {path} in descriptor"
            )));
        }
        let header = unsafe {
            let words = service.vtable as *const u32;
            [
                std::ptr::read_unaligned(words),
                std::ptr::read_unaligned(words.add(1)),
            ]
        };
        if header[0] < 8 || header[1] != DIRECT_ABI_VERSION {
            return Err(DirectError::AbiMismatch(format!(
                "service {path} vtable header struct_size={} abi={} (host abi={})",
                header[0], header[1], DIRECT_ABI_VERSION
            )));
        }
        if service.vtable_size < header[0] as usize {
            return Err(DirectError::InvalidDescriptor(format!(
                "service {path} vtable_size {} < struct_size {}",
                service.vtable_size, header[0]
            )));
        }
        if !manifest_spec.symbol.trim().is_empty() && descriptor_symbol(manifest)? != symbol {
            return Err(DirectError::InvalidDescriptor(
                "direct provide symbol mismatch".into(),
            ));
        }
        records.push(ServiceRecord {
            path,
            api_version: service.api_version,
            vtable: service.vtable,
            vtable_size: service.vtable_size,
            capabilities: service.capabilities,
        });
    }
    for spec in &manifest.direct_provides {
        if !records
            .iter()
            .any(|record| record.path == spec.path && record.api_version == spec.api_version)
        {
            return Err(DirectError::InvalidDescriptor(format!(
                "manifest direct provide {} v{} is not present in descriptor",
                spec.path, spec.api_version
            )));
        }
    }
    Ok((descriptor, records))
}

// Keep the ABI status constants exercised by this module's API contract.
const _: () = {
    assert!(DIRECT_STATUS_OK == 0);
    assert!(DIRECT_STATUS_INVALID_ARGUMENT == 1);
};
