use crate::installer::{ensure_parent, file_len, nonce, ArchiveEntry, EntryData};
use crate::model::*;
use clevis_rpc::RpcError;
use rpm::{Dependency, FileOptions, Package, PackageBuilder};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const LINUX_INSTALL_ROOT: &str = "/opt/clevis";

pub(crate) const DESKTOP_ICON_ICO: &[u8] = include_bytes!("../../../../assets/branding/clevis.ico");
pub(crate) const DESKTOP_ICON_PNG: &[u8] =
    include_bytes!("../../../../assets/branding/clevis-icon-256.png");

const LINUX_DESKTOP_ENTRY: &str = r#"[Desktop Entry]
Type=Application
Name=Clevis
Comment=Clevis Kernel desktop entry
Exec=/opt/clevis/bin/clevis-desktop
Icon=/opt/clevis/share/icons/clevis.png
Terminal=false
Categories=Utility;
StartupNotify=true
"#;

const LINUX_COMPACT_DESKTOP_ENTRY: &str = r#"[Desktop Entry]
Type=Application
Name=Clevis (Compact)
Comment=Clevis Kernel compact window
Exec=/opt/clevis/bin/clevis-desktop --compact
Icon=/opt/clevis/share/icons/clevis.png
Terminal=false
Categories=Utility;
StartupNotify=true
"#;

pub(crate) fn build(
    plan: &PlannedArtifact,
    entries: &[ArchiveEntry],
    out: &Path,
) -> Result<(), RpcError> {
    let installer = plan
        .installer
        .as_ref()
        .ok_or_else(|| RpcError::new("INTERNAL", "installer plan is missing installer metadata"))?;
    validate_format_metadata(installer.format, &plan.name, &installer.version)?;
    match installer.format {
        InstallerFormat::Deb => build_deb(plan, entries, out),
        InstallerFormat::Rpm => build_rpm(plan, entries, out),
        InstallerFormat::Exe => build_windows_exe(plan, entries, out),
        other => Err(RpcError::new(
            "INTERNAL",
            format!(
                "native installer builder received portable format {}",
                other.as_str()
            ),
        )),
    }
}

struct TempDir(PathBuf);

impl TempDir {
    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn create_work_dir(out: &Path, label: &str) -> Result<TempDir, RpcError> {
    let parent = ensure_parent(out)?;
    let base = format!(".cicd-{label}-{}-{}", std::process::id(), nonce());
    for attempt in 0..100u32 {
        let path = parent.join(format!("{base}-{attempt}"));
        match fs::create_dir(&path) {
            Ok(()) => return Ok(TempDir(path)),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => {
                return Err(RpcError::new(
                    "IO",
                    format!("create work directory {}: {error}", path.display()),
                ))
            }
        }
    }
    Err(RpcError::new(
        "IO",
        "failed to allocate a unique installer work directory",
    ))
}

fn validate_entry_path(entry: &ArchiveEntry) -> Result<(), RpcError> {
    validate_relative_path("installer payload path", &entry.path)
}

fn write_entry_to(root: &Path, relative: &str, entry: &ArchiveEntry) -> Result<(), RpcError> {
    let destination = root.join(relative);
    if let Some(parent) = destination.parent() {
        fs::create_dir_all(parent).map_err(|error| {
            RpcError::new(
                "IO",
                format!("create directory {}: {error}", parent.display()),
            )
        })?;
    }
    match &entry.data {
        EntryData::Bytes(bytes) => fs::write(&destination, bytes).map_err(|error| {
            RpcError::new(
                "IO",
                format!("write installer payload {}: {error}", destination.display()),
            )
        })?,
        EntryData::File { path, size } => {
            if file_len(path)? != *size {
                return Err(RpcError::new(
                    "IO",
                    format!("file {} changed while packaging", path.display()),
                ));
            }
            let copied = fs::copy(path, &destination).map_err(|error| {
                RpcError::new(
                    "IO",
                    format!(
                        "copy installer payload {} -> {}: {error}",
                        path.display(),
                        destination.display()
                    ),
                )
            })?;
            if copied != *size {
                return Err(RpcError::new(
                    "IO",
                    format!("file {} changed while packaging", path.display()),
                ));
            }
        }
    }
    set_mode(&destination, entry.mode)
}

fn write_bytes_file(path: &Path, bytes: &[u8], mode: u32) -> Result<(), RpcError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|error| {
            RpcError::new(
                "IO",
                format!("create directory {}: {error}", parent.display()),
            )
        })?;
    }
    fs::write(path, bytes)
        .map_err(|error| RpcError::new("IO", format!("write {}: {error}", path.display())))?;
    set_mode(path, mode)
}

#[cfg(unix)]
fn set_mode(path: &Path, mode: u32) -> Result<(), RpcError> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(mode & 0o777))
        .map_err(|error| RpcError::new("IO", format!("chmod {}: {error}", path.display())))
}

#[cfg(not(unix))]
fn set_mode(_path: &Path, _mode: u32) -> Result<(), RpcError> {
    Ok(())
}

#[cfg(unix)]
fn create_symlink(link: &Path, target: &str) -> Result<(), RpcError> {
    if let Some(parent) = link.parent() {
        fs::create_dir_all(parent).map_err(|error| {
            RpcError::new(
                "IO",
                format!("create directory {}: {error}", parent.display()),
            )
        })?;
    }
    std::os::unix::fs::symlink(target, link)
        .map_err(|error| RpcError::new("IO", format!("create symlink {}: {error}", link.display())))
}

#[cfg(not(unix))]
fn create_symlink(_link: &Path, _target: &str) -> Result<(), RpcError> {
    Err(RpcError::new(
        "UNSUPPORTED",
        "DEB installer builds require a Unix host with dpkg-deb",
    ))
}

fn native_config(version: &str) -> String {
    format!("plugin_repo={LINUX_INSTALL_ROOT}/plugins\nframework_version={version}\n")
}

fn find_program(name: &str) -> Option<PathBuf> {
    let path = env::var_os("PATH")?;
    for directory in env::split_paths(&path) {
        let candidate = directory.join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
        #[cfg(windows)]
        {
            let candidate = directory.join(format!("{name}.exe"));
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

fn build_deb(plan: &PlannedArtifact, entries: &[ArchiveEntry], out: &Path) -> Result<(), RpcError> {
    let installer = plan.installer.as_ref().expect("installer plan checked");
    if installer.platform != Platform::Linux {
        return Err(RpcError::new(
            "BAD_REQUEST",
            "DEB installer format requires platform=linux",
        ));
    }
    let dpkg = find_program("dpkg-deb").ok_or_else(|| {
        RpcError::new(
            "NOT_FOUND",
            "required tool not found: dpkg-deb (install dpkg or build on a Debian/Ubuntu host)",
        )
    })?;
    let architecture = deb_architecture()?;
    let work = create_work_dir(out, "deb")?;
    let root = work.path().join("root");
    let install_root = root.join(LINUX_INSTALL_ROOT.trim_start_matches('/'));
    for entry in entries {
        validate_entry_path(entry)?;
        write_entry_to(&install_root, &entry.path, entry)?;
    }
    write_bytes_file(
        &install_root.join(".config"),
        native_config(&installer.version).as_bytes(),
        0o644,
    )?;
    create_symlink(
        &root.join("usr/bin/clevis"),
        &format!("{LINUX_INSTALL_ROOT}/bin/clevis"),
    )?;
    create_symlink(
        &root.join("usr/bin/clevis-host"),
        &format!("{LINUX_INSTALL_ROOT}/bin/clevis-host"),
    )?;
    if installer.clevis_desktop_binary.is_some() {
        create_symlink(
            &root.join("usr/bin/clevis-desktop"),
            &format!("{LINUX_INSTALL_ROOT}/bin/clevis-desktop"),
        )?;
        write_bytes_file(
            &root.join("usr/share/applications/clevis.desktop"),
            LINUX_DESKTOP_ENTRY.as_bytes(),
            0o644,
        )?;
        write_bytes_file(
            &root.join("usr/share/applications/clevis-compact.desktop"),
            LINUX_COMPACT_DESKTOP_ENTRY.as_bytes(),
            0o644,
        )?;
        write_bytes_file(
            &root.join("usr/share/icons/hicolor/256x256/apps/clevis.png"),
            DESKTOP_ICON_PNG,
            0o644,
        )?;
    }
    let control = format!(
        "Package: {}\nVersion: {}\nSection: utils\nPriority: optional\nArchitecture: {}\nMaintainer: Clevis <noreply@clevis.local>\nDepends: libc6\nDescription: {}\n Clevis framework installation with the selected plugins.\n",
        plan.name, installer.version, architecture, plan.description
    );
    write_bytes_file(&root.join("DEBIAN/control"), control.as_bytes(), 0o644)?;

    let temp_out = work.path().join("package.deb");
    let output = Command::new(&dpkg)
        .args(["--build", "--root-owner-group"])
        .arg(&root)
        .arg(&temp_out)
        .output()
        .map_err(|error| RpcError::new("IO", format!("dpkg-deb build failed to start: {error}")))?;
    if !output.status.success() {
        return Err(RpcError::new(
            "IO",
            format!(
                "dpkg-deb build failed: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            ),
        ));
    }
    let inspect = Command::new(&dpkg)
        .arg("--info")
        .arg(&temp_out)
        .output()
        .map_err(|error| {
            RpcError::new("IO", format!("dpkg-deb inspect failed to start: {error}"))
        })?;
    if !inspect.status.success() {
        return Err(RpcError::new(
            "IO",
            format!(
                "dpkg-deb inspect failed: {}",
                String::from_utf8_lossy(&inspect.stderr).trim()
            ),
        ));
    }
    let inspect_text = String::from_utf8_lossy(&inspect.stdout);
    if !inspect_text.contains(&format!("Package: {}", plan.name))
        || !inspect_text.contains(&format!("Version: {}", installer.version))
    {
        return Err(RpcError::new("IO", "dpkg-deb metadata verification failed"));
    }
    commit_output(&temp_out, out)
}

fn build_rpm(plan: &PlannedArtifact, entries: &[ArchiveEntry], out: &Path) -> Result<(), RpcError> {
    let installer = plan.installer.as_ref().expect("installer plan checked");
    if installer.platform != Platform::Linux {
        return Err(RpcError::new(
            "BAD_REQUEST",
            "RPM installer format requires platform=linux",
        ));
    }
    let architecture = rpm_architecture()?;
    let work = create_work_dir(out, "rpm")?;
    let temp_out = work.path().join("package.rpm");
    let summary = if plan.description.trim().is_empty() {
        "Clevis framework installer"
    } else {
        plan.description.as_str()
    };
    let mut builder = PackageBuilder::new(
        &plan.name,
        &installer.version,
        "Unspecified",
        architecture,
        summary,
    );
    builder
        .release("1")
        .vendor("Clevis")
        .description(summary)
        .requires(Dependency::any("glibc"));
    for entry in entries {
        validate_entry_path(entry)?;
        let destination = format!("{LINUX_INSTALL_ROOT}/{}", entry.path);
        let options =
            FileOptions::new(destination.clone()).permissions((entry.mode & 0o777) as u16);
        match &entry.data {
            EntryData::Bytes(bytes) => {
                builder
                    .with_file_contents(bytes.clone(), options)
                    .map_err(|error| {
                        RpcError::new("IO", format!("rpm add {destination}: {error}"))
                    })?;
            }
            EntryData::File { path, .. } => {
                builder.with_file(path, options).map_err(|error| {
                    RpcError::new(
                        "IO",
                        format!("rpm add {} ({}): {error}", destination, path.display()),
                    )
                })?;
            }
        }
    }
    builder
        .with_file_contents(
            native_config(&installer.version).into_bytes(),
            FileOptions::new(format!("{LINUX_INSTALL_ROOT}/.config")).permissions(0o644),
        )
        .map_err(|error| RpcError::new("IO", format!("rpm add .config: {error}")))?;
    let links = [
        (
            "/usr/bin/clevis",
            format!("{LINUX_INSTALL_ROOT}/bin/clevis"),
        ),
        (
            "/usr/bin/clevis-host",
            format!("{LINUX_INSTALL_ROOT}/bin/clevis-host"),
        ),
    ];
    let desktop_links = if installer.clevis_desktop_binary.is_some() {
        vec![(
            "/usr/bin/clevis-desktop",
            format!("{LINUX_INSTALL_ROOT}/bin/clevis-desktop"),
        )]
    } else {
        Vec::new()
    };
    for (link, target) in links.into_iter().chain(desktop_links) {
        builder
            .with_symlink(FileOptions::symlink(link, target))
            .map_err(|error| RpcError::new("IO", format!("rpm add symlink {link}: {error}")))?;
    }
    let desktop_files = [
        (
            "/usr/share/applications/clevis.desktop",
            LINUX_DESKTOP_ENTRY.as_bytes(),
            0o644,
        ),
        (
            "/usr/share/applications/clevis-compact.desktop",
            LINUX_COMPACT_DESKTOP_ENTRY.as_bytes(),
            0o644,
        ),
        (
            "/usr/share/icons/hicolor/256x256/apps/clevis.png",
            DESKTOP_ICON_PNG,
            0o644,
        ),
    ];
    let desktop_files_iter = if installer.clevis_desktop_binary.is_some() {
        desktop_files.into_iter().take(3)
    } else {
        desktop_files.into_iter().take(0)
    };
    for (path, bytes, mode) in desktop_files_iter {
        builder
            .with_file_contents(bytes.to_vec(), FileOptions::new(path).permissions(mode))
            .map_err(|error| RpcError::new("IO", format!("rpm add {path}: {error}")))?;
    }

    let package = builder
        .build()
        .map_err(|error| RpcError::new("IO", format!("rpm build: {error}")))?;
    package
        .write_file(&temp_out)
        .map_err(|error| RpcError::new("IO", format!("write rpm: {error}")))?;
    let parsed = Package::open(&temp_out)
        .map_err(|error| RpcError::new("IO", format!("inspect rpm: {error}")))?;
    if parsed.metadata.get_name().map_err(rpm_error)? != plan.name
        || parsed.metadata.get_version().map_err(rpm_error)? != installer.version
        || parsed.metadata.get_arch().map_err(rpm_error)? != architecture
    {
        return Err(RpcError::new("IO", "rpm metadata verification failed"));
    }
    commit_output(&temp_out, out)
}

fn rpm_error(error: rpm::Error) -> RpcError {
    RpcError::new("IO", format!("inspect rpm metadata: {error}"))
}

fn build_windows_exe(
    plan: &PlannedArtifact,
    entries: &[ArchiveEntry],
    out: &Path,
) -> Result<(), RpcError> {
    let installer = plan.installer.as_ref().expect("installer plan checked");
    if installer.platform != Platform::Windows {
        return Err(RpcError::new(
            "BAD_REQUEST",
            "EXE installer format requires platform=windows",
        ));
    }
    let makensis = resolve_makensis()?;
    let work = create_work_dir(out, "exe")?;
    let payload = work.path().join("payload");
    for entry in entries {
        validate_entry_path(entry)?;
        write_entry_to(&payload, &entry.path, entry)?;
    }
    let temp_out = work.path().join("setup.exe");
    let script = render_windows_nsis_script(plan, &temp_out)?;
    let script_path = work.path().join("installer.nsi");
    fs::write(&script_path, script.as_bytes()).map_err(|error| {
        RpcError::new("IO", format!("write {}: {error}", script_path.display()))
    })?;
    let output = Command::new(&makensis)
        .current_dir(work.path())
        .args(["-V2", "-INPUTCHARSET", "UTF8", "installer.nsi"])
        .output()
        .map_err(|error| RpcError::new("IO", format!("makensis failed to start: {error}")))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stdout = String::from_utf8_lossy(&output.stdout);
        return Err(RpcError::new(
            "IO",
            format!(
                "makensis failed: {}{}",
                stdout.trim(),
                if stderr.trim().is_empty() {
                    String::new()
                } else {
                    format!(" {}", stderr.trim())
                }
            ),
        ));
    }
    let metadata = fs::metadata(&temp_out)
        .map_err(|error| RpcError::new("IO", format!("read NSIS installer: {error}")))?;
    if !metadata.is_file() || metadata.len() < 2 {
        return Err(RpcError::new(
            "IO",
            "NSIS output is not a Windows executable",
        ));
    }
    let mut magic = [0u8; 2];
    {
        use std::io::Read;
        let mut file = fs::File::open(&temp_out)
            .map_err(|error| RpcError::new("IO", format!("open NSIS installer: {error}")))?;
        file.read_exact(&mut magic)
            .map_err(|error| RpcError::new("IO", format!("read NSIS installer: {error}")))?;
    }
    if &magic != b"MZ" {
        return Err(RpcError::new(
            "IO",
            "NSIS output is not a Windows executable",
        ));
    }
    commit_output(&temp_out, out)
}

fn commit_output(temp_out: &Path, out: &Path) -> Result<(), RpcError> {
    fs::rename(temp_out, out).map_err(|error| {
        RpcError::new("IO", format!("commit installer {}: {error}", out.display()))
    })
}

fn resolve_makensis() -> Result<PathBuf, RpcError> {
    if let Ok(raw) = env::var("CLEVIS_MAKENSIS") {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            let path = PathBuf::from(trimmed);
            if path.is_file() {
                return Ok(path);
            }
            return Err(RpcError::new(
                "NOT_FOUND",
                format!(
                    "makensis from CLEVIS_MAKENSIS not found: {}",
                    path.display()
                ),
            ));
        }
    }
    if let Some(path) = find_program("makensis").or_else(|| find_program("makensis.exe")) {
        return Ok(path);
    }
    for key in [
        "ProgramFiles(x86)",
        "PROGRAMFILES(X86)",
        "ProgramFiles",
        "PROGRAMFILES",
    ] {
        if let Some(directory) = env::var_os(key) {
            let candidate = PathBuf::from(directory).join("NSIS").join("makensis.exe");
            if candidate.is_file() {
                return Ok(candidate);
            }
        }
    }
    Err(RpcError::new(
        "NOT_FOUND",
        "required tool not found: makensis (install NSIS or set CLEVIS_MAKENSIS)",
    ))
}

pub(crate) fn render_windows_nsis_script(
    plan: &PlannedArtifact,
    out: &Path,
) -> Result<String, RpcError> {
    let installer = plan.installer.as_ref().expect("installer plan checked");
    let out_path = if out.is_absolute() {
        out.to_path_buf()
    } else {
        env::current_dir()
            .map_err(|error| {
                RpcError::new("IO", format!("cannot determine current directory: {error}"))
            })?
            .join(out)
    };
    let package_key = format!("Clevis-{}", plan.name);
    let script = WIN_NSIS_TEMPLATE
        .replace("@VERSION@", &nsis_string(&installer.version))
        .replace("@PACKAGE_KEY@", &nsis_string(&package_key))
        .replace("@OUT_FILE@", &nsis_string(&out_path.to_string_lossy()));
    Ok(script)
}

fn nsis_string(value: &str) -> String {
    let mut out = String::new();
    for ch in value.chars() {
        match ch {
            '$' => out.push_str("$$"),
            '"' => out.push_str("$\\\""),
            '\r' | '\n' | '\t' => out.push(' '),
            ch if ch.is_control() => {}
            ch => out.push(ch),
        }
    }
    out
}

const WIN_NSIS_TEMPLATE: &str = r#"Unicode true
!include "MUI2.nsh"
!define MUI_ICON "payload\share\icons\clevis.ico"
!define MUI_UNICON "payload\share\icons\clevis.ico"

Name "Clevis @VERSION@"
OutFile "@OUT_FILE@"
InstallDir "$LOCALAPPDATA\Clevis"
InstallDirRegKey HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\@PACKAGE_KEY@" "InstallLocation"
RequestExecutionLevel user
SetCompressor /SOLID lzma

!define MUI_ABORTWARNING
Var DataDir
Var DataDirInit
!insertmacro MUI_PAGE_DIRECTORY
!define MUI_DIRECTORYPAGE_TEXT_TOP "Select where Clevis stores its data (v-kernels, plugin state and logs). Existing data is migrated automatically when changing the location."
!define MUI_DIRECTORYPAGE_VARIABLE "$DataDir"
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"

Function .onInit
  StrCpy $DataDir "$LOCALAPPDATA\Clevis\data"
  IfFileExists "$PROFILE\.clevis\clevis.conf" 0 clevis_data_dir_default_done
    FileOpen $R0 "$PROFILE\.clevis\clevis.conf" r
    IfErrors clevis_data_dir_default_done
    clevis_data_dir_read_loop:
      FileRead $R0 $R1
      IfErrors clevis_data_dir_read_close
      StrCpy $R2 $R1 9
      StrCmp $R2 "data_dir " 0 clevis_data_dir_read_loop
      StrCpy $DataDir $R1 "" 9
    clevis_data_dir_read_close:
      FileClose $R0
  clevis_data_dir_default_done:
  clevis_data_dir_trim:
    StrCpy $R3 $DataDir 1 -1
    StrCmp $R3 "$\n" clevis_data_dir_trim_pop
    StrCmp $R3 "$\r" clevis_data_dir_trim_pop clevis_data_dir_trim_done
  clevis_data_dir_trim_pop:
    StrCpy $DataDir $DataDir -1
    Goto clevis_data_dir_trim
  clevis_data_dir_trim_done:
  StrCpy $DataDirInit $DataDir
  IfFileExists "$INSTDIR\VERSION" 0 clevis_no_existing
    FileOpen $0 "$INSTDIR\VERSION" r
    FileRead $0 $1
    FileClose $0
    MessageBox MB_YESNO "Detected existing Clevis installation at $INSTDIR (version $1).$\r$\nUpdate to @VERSION@?" /SD IDYES IDYES clevis_no_existing
    Abort
  clevis_no_existing:
FunctionEnd

Section "Install"
  SetOutPath "$INSTDIR"
  IfFileExists "$INSTDIR\VERSION" 0 clevis_clean_install
    nsExec::Exec 'taskkill /F /IM clevis-host.exe /T'
    nsExec::Exec 'taskkill /F /IM clevis-desktop.exe /T'
    Sleep 800
  clevis_clean_install:
  File /r "payload\*.*"
  FileOpen $0 "$INSTDIR\.config" w
  FileWrite $0 "plugin_repo=$INSTDIR\plugins$\r$\n"
  FileWrite $0 "framework_version=@VERSION@$\r$\n"
  FileWrite $0 "data_dir=$DataDir$\r$\n"
  FileClose $0
  IfFileExists "$PROFILE\.clevis\clevis.conf" 0 clevis_init_data_dir
    StrCmp $DataDir $DataDirInit clevis_data_dir_done
    nsExec::Exec '"$INSTDIR\bin\clevis.exe" data-dir migrate "$DataDir" --config-root "$PROFILE\.clevis"'
    Pop $0
    StrCmp $0 "0" clevis_data_dir_done
    MessageBox MB_OK "Data directory migration was not applied (for example, target folder is non-empty). Your existing data directory is unchanged."
    Goto clevis_data_dir_done
  clevis_init_data_dir:
    nsExec::Exec '"$INSTDIR\bin\clevis.exe" init --data-dir "$DataDir" --config-root "$PROFILE\.clevis"'
    Pop $0
    StrCmp $0 "0" clevis_data_dir_done
    MessageBox MB_OK "Clevis data directory initialization failed. Check the selected folder and write permissions."
  clevis_data_dir_done:
  IfFileExists "$INSTDIR\bin\clevis-desktop.exe" 0 clevis_no_desktop
    CreateShortCut "$DESKTOP\Clevis.lnk" "$INSTDIR\bin\clevis-desktop.exe" "" "$INSTDIR\share\icons\clevis.ico" 0
    CreateDirectory "$SMPROGRAMS\Clevis"
    CreateShortCut "$SMPROGRAMS\Clevis\Clevis.lnk" "$INSTDIR\bin\clevis-desktop.exe" "" "$INSTDIR\share\icons\clevis.ico" 0
    CreateShortCut "$SMPROGRAMS\Clevis\Clevis Compact.lnk" "$INSTDIR\bin\clevis-desktop.exe" "--compact" "$INSTDIR\share\icons\clevis.ico" 0
  clevis_no_desktop:
  WriteUninstaller "$INSTDIR\uninstall.exe"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\@PACKAGE_KEY@" "DisplayName" "Clevis"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\@PACKAGE_KEY@" "DisplayVersion" "@VERSION@"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\@PACKAGE_KEY@" "Publisher" "Clevis"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\@PACKAGE_KEY@" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\@PACKAGE_KEY@" "UninstallString" "$\"$INSTDIR\uninstall.exe$\""
SectionEnd

Section "Uninstall"
  nsExec::Exec 'taskkill /F /IM clevis-host.exe /T'
  nsExec::Exec 'taskkill /F /IM clevis-desktop.exe /T'
  Sleep 800
  RMDir /r "$INSTDIR\bin"
  RMDir /r "$INSTDIR\plugins"
  RMDir /r "$INSTDIR\share"
  Delete "$INSTDIR\VERSION"
  Delete "$INSTDIR\clevis-installer.json"
  Delete "$INSTDIR\.config"
  Delete "$INSTDIR\uninstall.exe"
  RMDir "$INSTDIR"
  ReadRegStr $0 HKCU "Environment" "CLEVISHOME"
  StrCmp $0 "$INSTDIR" 0 clevis_keep_home
    DeleteRegValue HKCU "Environment" "CLEVISHOME"
  clevis_keep_home:
  Delete "$DESKTOP\Clevis.lnk"
  RMDir /r "$SMPROGRAMS\Clevis"
  DeleteRegKey HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\@PACKAGE_KEY@"
SectionEnd
"#;
