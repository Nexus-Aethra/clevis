use super::*;
use crate::autostart_store::{self, RecordLookup};
use clevis_package::{PackageBuildOptions, PackageFormat};
use clevis_registry::{
    autostart_file_name, sanitize_package_component, AutostartRecord, RegistryListRequest,
    RegistryListResponse, RegistryLocalizedText, RegistryPackageMetadata, RegistryResolveRequest,
    RegistryResolveResponse, REGISTRY_SERVICE,
};
use serde_json::Value;
use std::path::PathBuf;

#[derive(Debug, Serialize)]
struct LaunchEntriesResponse {
    autostart_dir: String,
    entries: Vec<LaunchEntryView>,
}

#[derive(Debug, Serialize)]
struct LaunchEntryView {
    owner: String,
    id: String,
    kind: String,
    title: String,
    description: String,
    localized: Vec<RegistryLocalizedText>,
    enabled: bool,
    target_service: String,
    target_method: String,
    order: u32,
    package: RegistryPackageMetadata,
    socket: String,
    autostart: LaunchAutostartView,
}

#[derive(Debug, Serialize)]
struct LaunchAutostartView {
    registered: bool,
    active: bool,
    record: Option<AutostartRecord>,
}

pub(crate) fn launch_entries(system: &HostSystem, payload: &[u8]) -> Result<Vec<u8>, String> {
    let _: EmptyPayload = parse_payload(payload)?;
    let response: RegistryListResponse = invoke_typed(
        &system.runtime,
        "cli",
        REGISTRY_SERVICE,
        "list",
        &RegistryListRequest {
            owner: String::new(),
            kind: "launch".to_string(),
            prefix: String::new(),
        },
    )?;
    let mut entries = response.entries;
    entries.sort_by(|left, right| {
        left.order
            .cmp(&right.order)
            .then_with(|| left.owner.cmp(&right.owner))
            .then_with(|| left.id.cmp(&right.id))
    });
    let views = entries
        .into_iter()
        .map(|entry| {
            let active_target = !entry.target_service.is_empty() && !entry.target_method.is_empty();
            let autostart =
                match autostart_store::lookup_record(&system.config.autostart_dir, &entry.id) {
                    RecordLookup::Valid(record) => LaunchAutostartView {
                        registered: true,
                        active: entry.enabled && active_target,
                        record: Some(record),
                    },
                    RecordLookup::Missing => LaunchAutostartView {
                        registered: false,
                        active: false,
                        record: None,
                    },
                    RecordLookup::Invalid(error) => {
                        eprintln!(
                            "launch.entries: autostart record for {} ignored: {error}",
                            entry.id
                        );
                        LaunchAutostartView {
                            registered: false,
                            active: false,
                            record: None,
                        }
                    }
                };
            LaunchEntryView {
                owner: entry.owner,
                id: entry.id,
                kind: entry.kind,
                title: entry.title,
                description: entry.description,
                localized: entry.localized,
                enabled: entry.enabled,
                target_service: entry.target_service,
                target_method: entry.target_method,
                order: entry.order,
                package: entry.package,
                socket: entry.socket,
                autostart,
            }
        })
        .collect();
    to_json(&LaunchEntriesResponse {
        autostart_dir: autostart_store::absolute_display(&system.config.autostart_dir),
        entries: views,
    })
}

#[derive(Debug, Deserialize, Default)]
struct LaunchPackagePayload {
    #[serde(default)]
    id: String,
    #[serde(default)]
    formats: Option<Vec<String>>,
    #[serde(default)]
    format: Option<String>,
    #[serde(default)]
    out_dir: Option<String>,
}

#[derive(Debug, Serialize)]
struct LaunchPackageResponse {
    ok: bool,
    id: String,
    owner: String,
    formats: Vec<String>,
    out_dir: String,
    packages: Vec<clevis_package::BuiltPackage>,
}

pub(crate) fn launch_package(
    system: &HostSystem,
    actor: &str,
    payload: &[u8],
) -> Result<Vec<u8>, String> {
    let request: LaunchPackagePayload = match parse_payload(payload) {
        Ok(request) => request,
        Err(error) => {
            system.audit(actor, "registry.package", "", "denied", &error);
            return Err(error);
        }
    };
    let id = request.id.trim().to_string();
    match build_launch_package(system, &id, &request) {
        Ok((response, detail)) => {
            let bytes = to_json(&response)?;
            system.audit(actor, "registry.package", &id, "ok", &detail);
            Ok(bytes)
        }
        Err(error) => {
            system.audit(actor, "registry.package", &id, "denied", &error);
            Err(error)
        }
    }
}

fn build_launch_package(
    system: &HostSystem,
    id: &str,
    request: &LaunchPackagePayload,
) -> Result<(LaunchPackageResponse, String), String> {
    if id.is_empty() {
        return Err("launch.package requires a non-empty registry entry id".to_string());
    }
    let formats = parse_package_formats(request.formats.as_deref(), request.format.as_deref())?;
    let resolved: RegistryResolveResponse = invoke_typed(
        &system.runtime,
        "cli",
        REGISTRY_SERVICE,
        "resolve",
        &RegistryResolveRequest { id: id.to_string() },
    )?;
    if !resolved.found {
        return Err(format!("launch entry not found: {id}"));
    }
    let entry = resolved.entry;
    let clevis_binary = resolve_clevis_binary()?;
    let windows_clevis_binary = std::env::var("CLEVIS_WINDOWS_CLEVIS_BIN")
        .ok()
        .filter(|value| !value.is_empty())
        .map(PathBuf::from);
    let out_base = resolve_out_dir(system, &entry.id, request.out_dir.as_deref())?;
    std::fs::create_dir_all(&out_base)
        .map_err(|error| format!("create out_dir {}: {error}", out_base.display()))?;
    let out_dir = std::fs::canonicalize(&out_base)
        .map_err(|error| format!("resolve out_dir {}: {error}", out_base.display()))?;
    let out_dir_text = out_dir.to_string_lossy().into_owned();
    let options = PackageBuildOptions {
        out_dir: out_dir.clone(),
        clevis_binary,
        socket: system.config.control_socket.to_string_lossy().into_owned(),
        name: None,
        version: None,
        release: "1".to_string(),
        vendor: None,
        homepage: None,
        license: None,
        icon_png: None,
        windows_clevis_binary,
        autostart_dir: system.config.autostart_dir.clone(),
    };
    let built = clevis_package::build_packages(&entry, &formats, &options)
        .map_err(|error| format!("package build failed: {error}"))?;
    let built_formats: Vec<String> = built.iter().map(|package| package.format.clone()).collect();
    let detail = format!(
        "formats={} out_dir={} packages={}",
        built_formats.join(","),
        out_dir_text,
        built
            .iter()
            .map(|package| package.path.display().to_string())
            .collect::<Vec<_>>()
            .join(",")
    );
    Ok((
        LaunchPackageResponse {
            ok: true,
            id: entry.id,
            owner: entry.owner,
            formats: built_formats,
            out_dir: out_dir_text,
            packages: built,
        },
        detail,
    ))
}

fn parse_package_formats(
    formats: Option<&[String]>,
    format: Option<&str>,
) -> Result<Vec<PackageFormat>, String> {
    let mut raw: Vec<String> = Vec::new();
    if let Some(formats) = formats {
        raw.extend(formats.iter().cloned());
    }
    if let Some(format) = format {
        raw.push(format.to_string());
    }
    if raw.is_empty() {
        raw.push("portable".to_string());
    }
    let mut parsed = Vec::new();
    for value in raw {
        let value = value.trim();
        if value.is_empty() {
            return Err("package format must not be empty".to_string());
        }
        if value.eq_ignore_ascii_case("all") {
            for format in [
                PackageFormat::Deb,
                PackageFormat::Rpm,
                PackageFormat::Windows,
                PackageFormat::Portable,
            ] {
                if !parsed.contains(&format) {
                    parsed.push(format);
                }
            }
            continue;
        }
        let format = PackageFormat::parse(value)?;
        if !parsed.contains(&format) {
            parsed.push(format);
        }
    }
    Ok(parsed)
}

fn resolve_clevis_binary() -> Result<PathBuf, String> {
    if let Ok(value) = std::env::var("CLEVIS_CLI_BIN") {
        if !value.trim().is_empty() {
            let path = PathBuf::from(&value);
            if path.is_file() {
                return Ok(path);
            }
        }
    }
    let binary_name = clevis_platform::paths::clevis_binary_name();
    if let Ok(executable) = std::env::current_exe() {
        let sibling = executable.with_file_name(&binary_name);
        if sibling.is_file() {
            return Ok(sibling);
        }
    }
    Err(format!(
        "{binary_name} CLI binary not found: place {binary_name} next to the host executable or set CLEVIS_CLI_BIN"
    ))
}

fn resolve_out_dir(
    system: &HostSystem,
    entry_id: &str,
    requested: Option<&str>,
) -> Result<PathBuf, String> {
    if let Some(raw) = requested {
        if raw.chars().any(char::is_control) {
            return Err("invalid out_dir: path contains control characters".to_string());
        }
        if !raw.trim().is_empty() {
            let path = PathBuf::from(raw);
            if path.is_absolute() {
                return Ok(path);
            }
            let cwd =
                std::env::current_dir().map_err(|error| format!("resolve out_dir: {error}"))?;
            return Ok(cwd.join(path));
        }
    }
    Ok(system
        .config
        .data_dir
        .join("packages")
        .join(sanitize_package_component(entry_id)))
}

#[derive(Debug, Deserialize, Default)]
struct EmptyPayload {}

#[derive(Debug, Deserialize, Default)]
struct AutostartEnablePayload {
    #[serde(default)]
    id: String,
    #[serde(default)]
    source: Option<String>,
}

#[derive(Debug, Deserialize, Default)]
struct AutostartDisablePayload {
    #[serde(default)]
    id: String,
}

#[derive(Debug, Serialize)]
struct AutostartListResponse {
    directory: String,
    entries: Vec<AutostartRecord>,
}

pub(crate) fn autostart_list(system: &HostSystem, payload: &[u8]) -> Result<Vec<u8>, String> {
    let _: EmptyPayload = parse_payload(payload)?;
    let scanned = autostart_store::scan_record_files(&system.config.autostart_dir)?;
    let mut entries = Vec::new();
    for (file_name, result) in scanned {
        match result {
            Ok(record) => match autostart_file_name(&record.entry_id) {
                Ok(expected) if expected == file_name => entries.push(record),
                Ok(expected) => eprintln!(
                    "autostart.list: ignoring {file_name}: file name does not match entry {} (expected {expected})",
                    record.entry_id
                ),
                Err(error) => {
                    eprintln!("autostart.list: ignoring {file_name}: {error}");
                }
            },
            Err(error) => eprintln!("autostart.list: ignoring {file_name}: {error}"),
        }
    }
    entries.sort_by(|left, right| left.entry_id.cmp(&right.entry_id));
    to_json(&AutostartListResponse {
        directory: autostart_store::absolute_display(&system.config.autostart_dir),
        entries,
    })
}

pub(crate) fn autostart_enable(
    system: &HostSystem,
    _actor: &str,
    payload: &[u8],
) -> Result<Vec<u8>, String> {
    let request: AutostartEnablePayload = match parse_payload(payload) {
        Ok(request) => request,
        Err(error) => {
            system.audit(
                "autostart",
                "autostart",
                "",
                "denied",
                &format!("enable: {error}"),
            );
            return Err(error);
        }
    };
    let id = request.id.trim().to_string();
    let source = request.source.unwrap_or_else(|| "control".to_string());
    match enable_autostart(system, &id, &source) {
        Ok(response) => {
            system.audit(
                "autostart",
                "autostart",
                &id,
                "ok",
                &format!("enable source={source}"),
            );
            to_json(&response)
        }
        Err(error) => {
            system.audit(
                "autostart",
                "autostart",
                &id,
                "denied",
                &format!("enable source={source}: {error}"),
            );
            Err(error)
        }
    }
}

fn enable_autostart(system: &HostSystem, id: &str, source: &str) -> Result<Value, String> {
    autostart_file_name(id)?;
    let resolved: RegistryResolveResponse = invoke_typed(
        &system.runtime,
        "cli",
        REGISTRY_SERVICE,
        "resolve",
        &RegistryResolveRequest { id: id.to_string() },
    )?;
    if !resolved.found {
        return Err(format!("launch entry not found: {id}"));
    }
    if resolved.entry.kind != "launch" {
        return Err(format!("registry entry {id} is not a launch entry"));
    }
    let record = AutostartRecord::new(&resolved.entry, source, now_ms());
    record.validate()?;
    autostart_store::write_record(&system.config.autostart_dir, &record)?;
    Ok(json!({
        "ok": true,
        "id": record.entry_id,
        "directory": autostart_store::absolute_display(&system.config.autostart_dir),
        "record": record
    }))
}

pub(crate) fn autostart_disable(
    system: &HostSystem,
    _actor: &str,
    payload: &[u8],
) -> Result<Vec<u8>, String> {
    let request: AutostartDisablePayload = match parse_payload(payload) {
        Ok(request) => request,
        Err(error) => {
            system.audit(
                "autostart",
                "autostart",
                "",
                "denied",
                &format!("disable: {error}"),
            );
            return Err(error);
        }
    };
    let id = request.id.trim().to_string();
    match disable_autostart(system, &id) {
        Ok(response) => {
            system.audit("autostart", "autostart", &id, "ok", "disable");
            to_json(&response)
        }
        Err(error) => {
            system.audit(
                "autostart",
                "autostart",
                &id,
                "denied",
                &format!("disable: {error}"),
            );
            Err(error)
        }
    }
}

fn disable_autostart(system: &HostSystem, id: &str) -> Result<Value, String> {
    autostart_file_name(id)?;
    let removed = autostart_store::remove_record(&system.config.autostart_dir, id)?;
    Ok(json!({
        "ok": true,
        "id": id,
        "directory": autostart_store::absolute_display(&system.config.autostart_dir),
        "removed": removed
    }))
}
