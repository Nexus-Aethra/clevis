mod deb;
mod desktop;
mod icon;
mod portable;
mod rpm_package;
mod windows;

use clevis_registry::{
    autostart_file_name, sanitize_package_component, AutostartRecord, RegistryEntry,
};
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
    pub autostart_dir: PathBuf,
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
            autostart_dir: PathBuf::new(),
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
    pub autostart_dir: String,
    pub autostart_id: String,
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
        autostart_dir: String::new(),
        autostart_id: entry.id.clone(),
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
    let autostart_id = entry.id.clone();
    autostart_file_name(&autostart_id)
        .map_err(|error| format!("invalid autostart entry id: {error}"))?;
    let autostart_dir = resolve_autostart_dir(options)?;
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
        autostart_dir,
        autostart_id,
    })
}

fn resolve_autostart_dir(options: &PackageBuildOptions) -> Result<String, String> {
    let raw = if !options.autostart_dir.as_os_str().is_empty() {
        options.autostart_dir.clone()
    } else if let Some(value) = std::env::var_os("CLEVIS_AUTOSTART_DIR").filter(|v| !v.is_empty()) {
        PathBuf::from(value)
    } else if let Some(dir) = clevis_platform::paths::user_autostart_dir() {
        dir
    } else if let Some(value) = std::env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
        PathBuf::from(value).join("clevis").join("autostart")
    } else if let Some(value) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
        PathBuf::from(value)
            .join(".config")
            .join("clevis")
            .join("autostart")
    } else {
        PathBuf::from(".clevis-autostart")
    };
    if raw.as_os_str().is_empty() {
        return Err("invalid autostart dir".to_string());
    }
    let absolute = if raw.is_absolute() {
        raw
    } else {
        std::env::current_dir()
            .map_err(|error| format!("resolve autostart dir: {error}"))?
            .join(raw)
    };
    let text = absolute.to_string_lossy().into_owned();
    if text.is_empty() || text.chars().any(char::is_control) {
        return Err("invalid autostart dir".to_string());
    }
    Ok(text)
}

pub(crate) fn autostart_record_path(prepared: &PreparedEntry) -> String {
    // Used inside generated POSIX package scriptlets, so keep forward slashes even
    // when the package happens to be assembled on Windows.
    let dir = prepared.autostart_dir.trim_end_matches(['/', '\\']);
    format!("{dir}/{}.json", prepared.autostart_id)
}

pub(crate) fn autostart_json(prepared: &PreparedEntry, source: &str) -> Result<Vec<u8>, String> {
    let record = AutostartRecord::new(&prepared.entry, source, 0);
    record.validate()?;
    let mut bytes = serde_json::to_vec_pretty(&record)
        .map_err(|error| format!("encode autostart record: {error}"))?;
    bytes.push(b'\n');
    Ok(bytes)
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
    if clevis_platform::paths::find_program(name).is_some() {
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

#[cfg(unix)]
pub(crate) fn set_mode(path: &Path, mode: u32) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(mode))
        .map_err(|error| format!("chmod {}: {error}", path.display()))
}

#[cfg(not(unix))]
pub(crate) fn set_mode(_path: &Path, _mode: u32) -> Result<(), String> {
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

    fn sample_prepared() -> PreparedEntry {
        let mut entry = RegistryEntry::empty();
        entry.owner = "cli".into();
        entry.id = "system.status".into();
        entry.kind = "launch".into();
        entry.title = "System Status".into();
        entry.description = "Show status".into();
        entry.enabled = true;
        entry.socket = "/tmp/clevis.sock".into();
        entry.package = entry.package.normalized(&entry.id);
        let package = entry.package.clone();
        PreparedEntry {
            entry,
            package_name: package.name.clone(),
            version: package.version.clone(),
            release: "1".into(),
            vendor: package.vendor.clone(),
            homepage: package.homepage.clone(),
            license: package.license.clone(),
            categories: package.categories.clone(),
            slug: sanitize_package_component("system.status"),
            icon_png: Vec::new(),
            socket: "/tmp/clevis.sock".into(),
            install_root: "/opt/clevis/entries/system-status".into(),
            desktop_path: "/usr/share/applications/system-status.desktop".into(),
            autostart_dir: "/home/test user/.config/clevis/autostart".into(),
            autostart_id: "system.status".into(),
        }
    }

    #[test]
    fn autostart_json_uses_format_source_and_validates() {
        let prepared = sample_prepared();
        let bytes = autostart_json(&prepared, "deb-installer").unwrap();
        assert!(bytes.ends_with(b"\n"));
        let record: AutostartRecord = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(record.version, 1);
        assert_eq!(record.entry_id, "system.status");
        assert_eq!(record.owner, "cli");
        assert_eq!(record.title, "System Status");
        assert_eq!(record.package, "clevis-entry-system-status");
        assert_eq!(record.package_version, "0.1.0");
        assert_eq!(record.source, "deb-installer");
        assert_eq!(record.registered_at_ms, 0);
        record.validate().unwrap();
    }

    #[test]
    fn deb_scripts_quote_autostart_paths_and_cleanup() {
        let mut prepared = sample_prepared();
        prepared.autostart_dir = "/tmp/a'b c/autostart".into();
        let postinst = deb::postinst_script(&prepared);
        assert!(postinst.starts_with("#!/bin/sh\nset -e\n"));
        assert!(postinst.contains("AUTOSTART_DIR='/tmp/a'\\''b c/autostart'"));
        assert!(postinst.contains("case \"$1\" in"));
        assert!(postinst.contains("configure)"));
        assert!(postinst
            .contains("mkdir -p \"$AUTOSTART_DIR\" && chmod 700 \"$AUTOSTART_DIR\" 2>/dev/null"));
        assert!(postinst.contains("/opt/clevis/entries/system-status/autostart.json"));
        assert!(postinst.contains("chmod 600 \"$AUTOSTART_FILE\""));
        assert!(postinst.contains(">&2"));
        assert!(postinst.contains("exit 0"));

        let prerm = deb::prerm_script(&prepared);
        assert!(prerm.contains("remove|deconfigure)"));
        assert!(prerm.contains("rm -f \"$AUTOSTART_FILE\" || true"));
        assert!(prerm.contains("rmdir \"$AUTOSTART_DIR\" 2>/dev/null || true"));
        assert!(prerm.contains("system.status.json"));
        assert!(!prerm.contains("rm -rf"));
        assert!(prerm.contains("exit 0"));
    }

    #[test]
    fn rpm_scripts_register_and_uninstall_only_on_removal() {
        let prepared = sample_prepared();
        let post = rpm_package::post_install_script(&prepared);
        assert!(post.contains("mkdir -p \"$AUTOSTART_DIR\""));
        assert!(post.contains("chmod 700"));
        assert!(post.contains("chmod 600"));
        assert!(post.contains("/opt/clevis/entries/system-status/autostart.json"));
        assert!(post.contains(">&2"));
        assert!(post.contains("exit 0"));
        let preun = rpm_package::pre_uninstall_script(&prepared);
        assert!(preun.contains("[ \"$1\" = \"0\" ]"));
        assert!(preun.contains("rm -f \"$AUTOSTART_FILE\" || true"));
        assert!(preun.contains("rmdir \"$AUTOSTART_DIR\" 2>/dev/null || true"));
        assert!(preun.contains("system.status.json"));
        assert!(!preun.contains("rm -rf"));
    }

    #[test]
    fn portable_install_and_uninstall_scripts_cover_autostart() {
        let mut prepared = sample_prepared();
        prepared.autostart_dir = "/tmp/a b/autostart".into();
        let install = portable::install_script(&prepared);
        assert!(install.contains("--no-autostart"));
        assert!(install.contains("AUTOSTART=1"));
        assert!(install.contains("AUTOSTART_DIR='/tmp/a b/autostart'"));
        assert!(install.contains("AUTOSTART_ID=system.status"));
        assert!(install.contains("$AUTOSTART_DIR/$AUTOSTART_ID.json"));
        assert!(install.contains("Autostart registered:"));
        assert!(install.contains("Installed to: $PREFIX"));
        assert!(install.contains("Launch with: $PREFIX/clevis-launch"));
        assert!(install.contains("cp \"$ROOT/autostart.json\" \"$PREFIX/autostart.json\""));

        let uninstall = portable::uninstall_script(&prepared);
        assert!(uninstall.contains("--help|-h"));
        assert!(uninstall.contains("AUTOSTART_DIR='/tmp/a b/autostart'"));
        assert!(uninstall.contains("AUTOSTART_ID=system.status"));
        assert!(uninstall.contains("$PREFIX/clevis"));
        assert!(uninstall.contains("$PREFIX/clevis-launch"));
        assert!(uninstall.contains("$PREFIX/icon.png"));
        assert!(uninstall.contains("$PREFIX/entry.json"));
        assert!(uninstall.contains("$PREFIX/autostart.json"));
        assert!(uninstall.contains("rm -f \"$AUTOSTART_DIR/$AUTOSTART_ID.json\""));
        assert!(uninstall.contains("rmdir \"$AUTOSTART_DIR\""));
        assert!(uninstall.contains("rmdir \"$PREFIX\""));
        assert!(uninstall.contains("Uninstalled from:"));
        assert!(!uninstall.contains("rm -rf"));
    }

    #[test]
    fn windows_nsis_registers_and_removes_autostart() {
        let prepared = sample_prepared();
        let script = windows::nsis_script(
            &prepared,
            Path::new("/tmp/system-status-setup.exe"),
            "; optional",
        );
        assert!(script.contains("File \"autostart.json\""));
        assert!(script.contains("CreateDirectory \"$APPDATA\\Clevis\\autostart\""));
        assert!(script.contains("SetOutPath \"$APPDATA\\Clevis\\autostart\""));
        assert!(script.contains("File /oname=system.status.json \"autostart.json\""));
        assert!(script.contains("SetOutPath \"$INSTDIR\""));
        assert!(script.contains("WriteRegStr HKCU \"Software\\Clevis\\Autostart\" \"system.status\" \"$INSTDIR\\clevis-launch.exe\""));
        assert!(script.contains("Delete \"$APPDATA\\Clevis\\autostart\\system.status.json\""));
        assert!(script.contains("RMDir \"$APPDATA\\Clevis\\autostart\""));
        assert!(script
            .contains("DeleteRegValue HKCU \"Software\\Clevis\\Autostart\" \"system.status\""));
        assert!(script.contains("Delete \"$INSTDIR\\autostart.json\""));
    }

    #[test]
    fn rpm_embeds_autostart_file_and_scriptlets() {
        let dir =
            std::env::temp_dir().join(format!("clevis-package-rpm-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let binary = dir.join("clevis");
        fs::write(&binary, b"#!/bin/sh\nexit 0\n").unwrap();
        fs::create_dir_all(dir.join("dist")).unwrap();
        let options = PackageBuildOptions {
            out_dir: dir.join("dist"),
            clevis_binary: binary,
            socket: "/tmp/clevis.sock".into(),
            release: "1".into(),
            autostart_dir: PathBuf::from("/tmp/autostart dir"),
            ..Default::default()
        };
        let built = rpm_package::build(&sample_prepared(), &options).unwrap();
        let package = rpm::Package::open(&built.path).unwrap();
        let post = package.metadata.get_post_install_script().unwrap();
        assert!(post.script.contains("mkdir -p \"$AUTOSTART_DIR\""));
        assert!(post
            .script
            .contains("/home/test user/.config/clevis/autostart/system.status.json"));
        assert!(post
            .script
            .contains("/opt/clevis/entries/system-status/autostart.json"));
        let pre = package.metadata.get_pre_uninstall_script().unwrap();
        assert!(pre.script.contains("[ \"$1\" = \"0\" ]"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn generated_shell_scripts_parse() {
        let prepared = sample_prepared();
        let scripts = [
            (deb::postinst_script(&prepared), "sh"),
            (deb::prerm_script(&prepared), "sh"),
            (rpm_package::post_install_script(&prepared), "sh"),
            (rpm_package::pre_uninstall_script(&prepared), "sh"),
            (portable::install_script(&prepared), "bash"),
            (portable::uninstall_script(&prepared), "bash"),
        ];
        for (script, shell) in scripts {
            let output = Command::new(shell)
                .arg("-n")
                .arg("-c")
                .arg(&script)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{shell} syntax check failed: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn portable_install_and_uninstall_roundtrip() {
        let root = std::env::temp_dir().join(format!(
            "clevis-package-portable-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        let home = root.join("home");
        let package = root.join("package");
        let autostart = root.join("autostart");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&package).unwrap();
        fs::write(package.join("clevis"), b"#!/bin/sh\nexit 0\n").unwrap();
        fs::write(package.join("clevis-launch"), b"#!/bin/sh\nexit 0\n").unwrap();
        fs::write(package.join("icon.png"), b"icon").unwrap();
        fs::write(package.join("entry.json"), b"{}").unwrap();
        fs::write(package.join("autostart.json"), b"{}").unwrap();
        fs::write(
            package.join("desktop-entry.in"),
            b"Exec=@PREFIX@/clevis-launch\n",
        )
        .unwrap();
        let mut prepared = sample_prepared();
        prepared.autostart_dir = autostart.to_string_lossy().into_owned();
        fs::write(
            package.join("install.sh"),
            portable::install_script(&prepared),
        )
        .unwrap();
        fs::write(
            package.join("uninstall.sh"),
            portable::uninstall_script(&prepared),
        )
        .unwrap();
        let prefix = root.join("install space");
        let envs = [
            ("HOME", home.to_string_lossy().into_owned()),
            (
                "XDG_DATA_HOME",
                home.join(".local/share").to_string_lossy().into_owned(),
            ),
            (
                "XDG_DESKTOP_DIR",
                home.join("Desktop").to_string_lossy().into_owned(),
            ),
        ];
        let install = Command::new("bash")
            .arg(package.join("install.sh"))
            .arg("--prefix")
            .arg(&prefix)
            .arg("--no-desktop")
            .envs(envs.iter().map(|(k, v)| (*k, v.as_str())))
            .output()
            .unwrap();
        assert!(
            install.status.success(),
            "install failed: {}",
            String::from_utf8_lossy(&install.stderr)
        );
        let stdout = String::from_utf8_lossy(&install.stdout);
        assert!(stdout.contains("Installed to:"));
        assert!(stdout.contains("Launch with:"));
        assert!(stdout.contains("Autostart registered:"));
        assert!(prefix.join("clevis").is_file());
        assert!(prefix.join("autostart.json").is_file());
        let record = autostart.join("system.status.json");
        assert!(record.is_file());
        assert_eq!(fs::read_to_string(&record).unwrap(), "{}");
        let uninstall = Command::new("bash")
            .arg(prefix.join("uninstall.sh"))
            .arg("--prefix")
            .arg(&prefix)
            .envs(envs.iter().map(|(k, v)| (*k, v.as_str())))
            .output()
            .unwrap();
        assert!(
            uninstall.status.success(),
            "uninstall failed: {}",
            String::from_utf8_lossy(&uninstall.stderr)
        );
        assert!(String::from_utf8_lossy(&uninstall.stdout).contains("Uninstalled from:"));
        assert!(!record.exists());
        assert!(!autostart.exists());
        assert!(!prefix.exists());
        assert!(!home
            .join(".local/share/applications/system-status.desktop")
            .exists());
        let _ = fs::remove_dir_all(&root);
    }
}
