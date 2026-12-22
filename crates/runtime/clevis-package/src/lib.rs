mod deb;
mod desktop;
mod icon;
mod portable;
mod rpm_package;
mod windows;

use clevis_registry::{sanitize_package_component, RegistryEntry};
use clevis_trust::{hex_encode, sha256_bytes};
use serde::Serialize;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

pub(crate) use desktop::{desktop_entry, launcher_script};
pub use icon::{default_icon_png, png_to_ico};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PackageFormat {
    Deb,
    Rpm,
    Windows,
    Portable,
}

impl PackageFormat {
    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "deb" => Ok(Self::Deb),
            "rpm" => Ok(Self::Rpm),
            "windows" | "win" | "nsis" => Ok(Self::Windows),
            "portable" | "tar.gz" | "targz" => Ok(Self::Portable),
            other => Err(format!("unsupported package format: {other}")),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Deb => "deb",
            Self::Rpm => "rpm",
            Self::Windows => "windows",
            Self::Portable => "portable",
        }
    }
}

#[derive(Clone, Debug)]
pub struct PackageBuildOptions {
    pub out_dir: PathBuf,
    pub clevis_binary: PathBuf,
    pub socket: String,
    pub name: Option<String>,
    pub version: Option<String>,
    pub release: String,
    pub vendor: Option<String>,
    pub homepage: Option<String>,
    pub license: Option<String>,
    pub icon_png: Option<Vec<u8>>,
    pub windows_clevis_binary: Option<PathBuf>,
}

impl Default for PackageBuildOptions {
    fn default() -> Self {
        Self {
            out_dir: PathBuf::from("dist"),
            clevis_binary: PathBuf::new(),
            socket: String::new(),
            name: None,
            version: None,
            release: "1".to_string(),
            vendor: None,
            homepage: None,
            license: None,
            icon_png: None,
            windows_clevis_binary: None,
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct BuiltPackage {
    pub format: String,
    pub path: PathBuf,
    pub sha256: String,
    pub install_root: String,
    pub desktop_entry: String,
}

pub(crate) struct PreparedEntry {
    pub entry: RegistryEntry,
    pub package_name: String,
    pub version: String,
    pub release: String,
    pub vendor: String,
    pub homepage: String,
    pub license: String,
    pub categories: String,
    pub slug: String,
    pub icon_png: Vec<u8>,
    pub socket: String,
    pub install_root: String,
    pub desktop_path: String,
}

pub fn build_packages(
    entry: &RegistryEntry,
    formats: &[PackageFormat],
    options: &PackageBuildOptions,
) -> Result<Vec<BuiltPackage>, String> {
    if entry.kind != "launch" {
        return Err(format!("registry entry {} is not a launch entry", entry.id));
    }
    if !entry.enabled {
        return Err(format!("registry entry {} is disabled", entry.id));
    }
    if formats.is_empty() {
        return Err("at least one package format is required".to_string());
    }
    if !options.clevis_binary.is_file() {
        return Err(format!(
            "clevis binary not found: {}",
            options.clevis_binary.display()
        ));
    }
    fs::create_dir_all(&options.out_dir)
        .map_err(|error| format!("create {}: {error}", options.out_dir.display()))?;
    let prepared = prepare_entry(entry, options)?;
    let mut built = Vec::new();
    for format in formats {
        let package = match format {
            PackageFormat::Deb => deb::build(&prepared, options)?,
            PackageFormat::Rpm => rpm_package::build(&prepared, options)?,
            PackageFormat::Windows => windows::build(&prepared, options)?,
            PackageFormat::Portable => portable::build(&prepared, options)?,
        };
        built.push(package);
    }
    Ok(built)
}

pub fn render_desktop_entry(entry: &RegistryEntry, prefix: &str) -> String {
    let package = entry.package.normalized(&entry.id);
    let prepared = PreparedEntry {
        entry: entry.clone(),
        package_name: package.name,
        version: package.version,
        release: String::new(),
        vendor: package.vendor,
        homepage: package.homepage,
        license: package.license,
        categories: package.categories.clone(),
        slug: sanitize_package_component(&entry.id),
        icon_png: Vec::new(),
        socket: entry.socket.clone(),
        install_root: prefix.trim_end_matches('/').to_string(),
        desktop_path: String::new(),
    };
    desktop_entry(prefix, &prepared)
}

pub fn build_package(
    entry: &RegistryEntry,
    format: PackageFormat,
    options: &PackageBuildOptions,
) -> Result<BuiltPackage, String> {
    build_packages(entry, &[format], options)?
        .into_iter()
        .next()
        .ok_or_else(|| "package builder returned no artifact".to_string())
}

fn prepare_entry(
    entry: &RegistryEntry,
    options: &PackageBuildOptions,
) -> Result<PreparedEntry, String> {
    let mut entry = entry.clone();
    let mut package = entry.package.normalized(&entry.id);
    if let Some(name) = &options.name {
        package.name = name.trim().to_string();
    }
    if let Some(version) = &options.version {
        package.version = version.trim().to_string();
    }
    if let Some(vendor) = &options.vendor {
        package.vendor = vendor.trim().to_string();
    }
    if let Some(homepage) = &options.homepage {
        package.homepage = homepage.trim().to_string();
    }
    if let Some(license) = &options.license {
        package.license = license.trim().to_string();
    }
    validate_package_metadata(&package)?;
    let release = options.release.trim().to_string();
    if release.is_empty()
        || !release
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '-' | '_' | '+' | '~'))
    {
        return Err("invalid package release".to_string());
    }
    let slug = sanitize_package_component(&entry.id);
    let socket = if entry.socket.trim().is_empty() {
        options.socket.trim().to_string()
    } else {
        entry.socket.trim().to_string()
    };
    if socket.len() > 1024 || socket.chars().any(|ch| ch.is_control()) {
        return Err("invalid launch socket".to_string());
    }
    let icon_png = if let Some(icon) = &options.icon_png {
        icon.clone()
    } else if entry.icon_png.is_empty() {
        default_icon_png()
    } else {
        entry.icon_png.clone()
    };
    icon::validate_png(&icon_png)?;
    let install_root = format!("/opt/clevis/entries/{slug}");
    let desktop_path = format!("/usr/share/applications/{slug}.desktop");
    entry.package = package.clone();
    entry.socket = socket.clone();
    entry.icon_png.clear();
    Ok(PreparedEntry {
        entry,
        package_name: package.name,
        version: package.version,
        release,
        vendor: package.vendor,
        homepage: package.homepage,
        license: package.license,
        categories: package.categories,
        slug,
        icon_png,
        socket,
        install_root,
        desktop_path,
    })
}

fn validate_package_metadata(
    package: &clevis_registry::RegistryPackageMetadata,
) -> Result<(), String> {
    if package.name.is_empty()
        || package.name.len() > 128
        || !package
            .name
            .starts_with(|ch: char| ch.is_ascii_alphanumeric())
        || !package
            .name
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '-' | '+'))
    {
        return Err("invalid package name".to_string());
    }
    if package.version.is_empty()
        || package.version.len() > 64
        || !package
            .version
            .starts_with(|ch: char| ch.is_ascii_alphanumeric())
        || !package
            .version
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '-' | '_' | '+' | '~' | ':'))
    {
        return Err("invalid package version".to_string());
    }
    for (label, value, max) in [
        ("vendor", package.vendor.as_str(), 256),
        ("homepage", package.homepage.as_str(), 1024),
        ("license", package.license.as_str(), 128),
        ("categories", package.categories.as_str(), 512),
    ] {
        if value.len() > max || value.chars().any(|ch| ch.is_control()) {
            return Err(format!("invalid package {label}"));
        }
    }
    Ok(())
}

pub(crate) fn finish_package(
    format: PackageFormat,
    path: PathBuf,
    prepared: &PreparedEntry,
) -> Result<BuiltPackage, String> {
    let bytes = fs::read(&path).map_err(|error| format!("read {}: {error}", path.display()))?;
    let (install_root, desktop_entry) = match format {
        PackageFormat::Deb | PackageFormat::Rpm => {
            (prepared.install_root.clone(), prepared.desktop_path.clone())
        }
        PackageFormat::Windows => (
            format!("$LOCALAPPDATA\\Clevis Entries\\{}", prepared.slug),
            format!("$DESKTOP\\{}.lnk", prepared.entry.title),
        ),
        PackageFormat::Portable => (
            "$PREFIX".to_string(),
            format!("$XDG_DESKTOP_DIR/{}.desktop", prepared.slug),
        ),
    };
    Ok(BuiltPackage {
        format: format.as_str().into(),
        sha256: hex_encode(&sha256_bytes(&bytes)),
        path,
        install_root,
        desktop_entry,
    })
}

pub(crate) fn run_command(command: &mut Command, label: &str) -> Result<(), String> {
    let output = command
        .output()
        .map_err(|error| format!("{label}: failed to start: {error}"))?;
    if !output.status.success() {
        return Err(format!(
            "{label}: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    Ok(())
}

pub(crate) fn require_command(name: &str) -> Result<(), String> {
    let status = Command::new("sh")
        .arg("-c")
        .arg(format!("command -v {name} >/dev/null 2>&1"))
        .status()
        .map_err(|error| format!("check {name}: {error}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("required tool not found: {name}"))
    }
}

pub(crate) fn write_file(
    path: impl AsRef<Path>,
    bytes: &[u8],
    executable: bool,
) -> Result<(), String> {
    let path = path.as_ref();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|error| format!("create {}: {error}", parent.display()))?;
    }
    fs::write(path, bytes).map_err(|error| format!("write {}: {error}", path.display()))?;
    if executable {
        set_executable(path)?;
    }
    Ok(())
}

#[cfg(unix)]
pub(crate) fn set_executable(path: &Path) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    let permissions = fs::metadata(path)
        .map_err(|error| format!("stat {}: {error}", path.display()))?
        .permissions();
    fs::set_permissions(path, fs::Permissions::from_mode(permissions.mode() | 0o111))
        .map_err(|error| format!("chmod {}: {error}", path.display()))
}

#[cfg(not(unix))]
pub(crate) fn set_executable(_path: &Path) -> Result<(), String> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_aliases_are_stable() {
        assert_eq!(PackageFormat::parse("DEB").unwrap(), PackageFormat::Deb);
        assert_eq!(
            PackageFormat::parse("nsis").unwrap(),
            PackageFormat::Windows
        );
        assert_eq!(
            PackageFormat::parse("tar.gz").unwrap(),
            PackageFormat::Portable
        );
        assert!(PackageFormat::parse("msi").is_err());
    }
}
