use crate::model::*;
use clevis_rpc::RpcError;
use serde_json::json;
use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use zip::write::FileOptions;
use zip::{CompressionMethod, ZipWriter};

const MAX_PLUGIN_FILES: usize = 1000;
const MAX_PLUGIN_BYTES: u64 = 512 * 1024 * 1024;
const MAX_BINARY_BYTES: u64 = 1024 * 1024 * 1024;

pub(crate) enum EntryData {
    Bytes(Vec<u8>),
    File { path: PathBuf, size: u64 },
}

pub(crate) struct ArchiveEntry {
    pub path: String,
    pub mode: u32,
    pub data: EntryData,
}

pub fn build_installer_archive(
    plan: &PlannedArtifact,
    repo_root: &Path,
    out: &Path,
) -> Result<(), RpcError> {
    let installer = plan
        .installer
        .as_ref()
        .ok_or_else(|| RpcError::new("INTERNAL", "installer plan is missing installer metadata"))?;
    if !installer.format.platform_compatible(installer.platform) {
        return Err(RpcError::new(
            "BAD_REQUEST",
            format!(
                "installer format {} is not supported for platform {}",
                installer.format.as_str(),
                installer.platform.as_str()
            ),
        ));
    }
    let repo_root = fs::canonicalize(repo_root).map_err(|error| {
        RpcError::new(
            "NOT_FOUND",
            format!("resolve plugin repository {}: {error}", repo_root.display()),
        )
    })?;
    let clevis_binary = validate_binary("clevis binary", Path::new(&installer.clevis_binary))?;
    let clevis_host_binary = validate_binary(
        "clevis-host binary",
        Path::new(&installer.clevis_host_binary),
    )?;
    let clevis_desktop_binary = match installer.clevis_desktop_binary.as_deref() {
        Some(path) => Some(validate_binary("clevis-desktop binary", Path::new(path))?),
        None => None,
    };

    let mut files = Vec::new();
    let mut total_plugin_bytes = 0u64;
    for plugin in &plan.plugins {
        validate_relative_path("plugin rel_path", &plugin.rel_path)?;
        let source = repo_root.join(&plugin.rel_path);
        let source = fs::canonicalize(&source).map_err(|error| {
            RpcError::new(
                "NOT_FOUND",
                format!(
                    "plugin {} source directory {} is unavailable: {error}",
                    plugin.plugin_id,
                    repo_root.join(&plugin.rel_path).display()
                ),
            )
        })?;
        if !source.starts_with(&repo_root) || !source.is_dir() {
            return Err(RpcError::new(
                "STATE_CORRUPT",
                format!(
                    "plugin {} path escapes the repository or is not a directory: {}",
                    plugin.plugin_id,
                    repo_root.join(&plugin.rel_path).display()
                ),
            ));
        }
        let rel_root = format!("plugins/{}", slash_path(&plugin.rel_path));
        let mut count = 0usize;
        let mut bytes = 0u64;
        collect_directory(&source, &rel_root, &mut files, &mut count, &mut bytes)?;
        total_plugin_bytes = total_plugin_bytes.saturating_add(bytes);
        if count == 0 {
            return Err(RpcError::new(
                "STATE_CORRUPT",
                format!("plugin {} source directory is empty", plugin.plugin_id),
            ));
        }
        if total_plugin_bytes > MAX_PLUGIN_BYTES {
            return Err(RpcError::new(
                "BAD_REQUEST",
                format!("selected plugin payload exceeds {MAX_PLUGIN_BYTES} bytes"),
            ));
        }
    }

    let (clevis_name, host_name) = installer.platform.binary_names();
    files.push(ArchiveEntry {
        path: format!("bin/{clevis_name}"),
        mode: 0o755,
        data: EntryData::File {
            path: clevis_binary.clone(),
            size: file_len(&clevis_binary)?,
        },
    });
    files.push(ArchiveEntry {
        path: format!("bin/{host_name}"),
        mode: if installer.platform == Platform::Windows {
            0o644
        } else {
            0o755
        },
        data: EntryData::File {
            path: clevis_host_binary.clone(),
            size: file_len(&clevis_host_binary)?,
        },
    });
    if let Some(desktop_binary) = &clevis_desktop_binary {
        files.push(ArchiveEntry {
            path: format!("bin/{}", installer.platform.desktop_binary_name()),
            mode: if installer.platform == Platform::Windows {
                0o644
            } else {
                0o755
            },
            data: EntryData::File {
                path: desktop_binary.clone(),
                size: file_len(desktop_binary)?,
            },
        });
    }
    files.push(ArchiveEntry {
        path: "share/icons/clevis.ico".into(),
        mode: 0o644,
        data: EntryData::Bytes(crate::native_installer::DESKTOP_ICON_ICO.to_vec()),
    });
    files.push(ArchiveEntry {
        path: "share/icons/clevis.png".into(),
        mode: 0o644,
        data: EntryData::Bytes(crate::native_installer::DESKTOP_ICON_PNG.to_vec()),
    });

    let include_scripts = installer.format.is_portable() && installer.install_scripts;
    let metadata = json!({
        "format_version": 1,
        "name": plan.name,
        "version": installer.version,
        "format": installer.format.as_str(),
        "platform": installer.platform.as_str(),
        "framework_version": installer.version,
        "plugins": plan.plugins.iter().map(|plugin| json!({
            "plugin_id": plugin.plugin_id,
            "version": plugin.version,
            "mount": plugin.mount,
            "rel_path": plugin.rel_path,
            "artifact": plugin.artifact,
            "artifact_sha256": plugin.artifact_sha256,
            "trust_class": plugin.trust_class,
        })).collect::<Vec<_>>(),
        "binaries": {
            "clevis": format!("bin/{clevis_name}"),
            "clevis_host": format!("bin/{host_name}"),
            "clevis_desktop": clevis_desktop_binary.as_ref().map(|_| format!("bin/{}", installer.platform.desktop_binary_name())),
        },
        "install_scripts": if include_scripts {
            vec![installer.platform.install_script_name()]
        } else {
            Vec::<&str>::new()
        },
    });
    let metadata_bytes = serde_json::to_vec_pretty(&metadata)
        .map_err(|error| RpcError::new("ENCODE", error.to_string()))?;
    files.push(ArchiveEntry {
        path: "clevis-installer.json".into(),
        mode: 0o644,
        data: EntryData::Bytes(metadata_bytes),
    });
    files.push(ArchiveEntry {
        path: "VERSION".into(),
        mode: 0o644,
        data: EntryData::Bytes(format!("{}\n", installer.version).into_bytes()),
    });
    if include_scripts {
        let script = match installer.platform {
            Platform::Linux => install_sh(&installer.version),
            Platform::Windows => install_ps1(&installer.version),
        };
        files.push(ArchiveEntry {
            path: installer.platform.install_script_name().to_string(),
            mode: 0o755,
            data: EntryData::Bytes(script.into_bytes()),
        });
    }
    files.sort_by(|a, b| a.path.cmp(&b.path));
    for pair in files.windows(2) {
        if pair[0].path == pair[1].path {
            return Err(RpcError::new(
                "BAD_REQUEST",
                format!("duplicate archive entry path: {}", pair[0].path),
            ));
        }
    }

    match installer.format {
        InstallerFormat::Zip => write_zip(out, &files, Some(&installer.root_dir)),
        InstallerFormat::TarGz => write_tar_gz(out, &files, Some(&installer.root_dir)),
        _ => crate::native_installer::build(plan, &files, out),
    }
}

pub(crate) fn file_len(path: &Path) -> Result<u64, RpcError> {
    fs::metadata(path)
        .map(|m| m.len())
        .map_err(|error| RpcError::new("IO", format!("stat {}: {error}", path.display())))
}

fn validate_binary(label: &str, path: &Path) -> Result<PathBuf, RpcError> {
    let metadata = fs::symlink_metadata(path).map_err(|error| {
        RpcError::new(
            "NOT_FOUND",
            format!("{label} {} is unavailable: {error}", path.display()),
        )
    })?;
    if !metadata.file_type().is_file() {
        return Err(RpcError::new(
            "BAD_REQUEST",
            format!("{label} {} is not a regular file", path.display()),
        ));
    }
    if metadata.len() > MAX_BINARY_BYTES {
        return Err(RpcError::new(
            "BAD_REQUEST",
            format!(
                "{label} {} exceeds {MAX_BINARY_BYTES} bytes",
                path.display()
            ),
        ));
    }
    Ok(path.to_path_buf())
}

fn collect_directory(
    dir: &Path,
    archive_prefix: &str,
    out: &mut Vec<ArchiveEntry>,
    count: &mut usize,
    bytes: &mut u64,
) -> Result<(), RpcError> {
    let mut entries = fs::read_dir(dir)
        .map_err(|error| RpcError::new("IO", format!("read dir {}: {error}", dir.display())))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| RpcError::new("IO", format!("read dir {}: {error}", dir.display())))?;
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let path = entry.path();
        let metadata = fs::symlink_metadata(&path)
            .map_err(|error| RpcError::new("IO", format!("stat {}: {error}", path.display())))?;
        let file_type = metadata.file_type();
        if file_type.is_symlink() {
            return Err(RpcError::new(
                "BAD_REQUEST",
                format!(
                    "plugin payload must not contain symlinks: {}",
                    path.display()
                ),
            ));
        }
        let Some(name) = entry.file_name().to_str().map(str::to_string) else {
            return Err(RpcError::new(
                "BAD_REQUEST",
                format!("plugin payload path is not valid UTF-8: {}", path.display()),
            ));
        };
        if name.is_empty()
            || name == "."
            || name == ".."
            || name.contains('/')
            || name.contains('\\')
        {
            return Err(RpcError::new(
                "BAD_REQUEST",
                format!("unsafe plugin payload filename: {}", path.display()),
            ));
        }
        let child_prefix = format!("{archive_prefix}/{name}");
        if file_type.is_dir() {
            collect_directory(&path, &child_prefix, out, count, bytes)?;
        } else if file_type.is_file() {
            *count += 1;
            if *count > MAX_PLUGIN_FILES {
                return Err(RpcError::new(
                    "BAD_REQUEST",
                    format!("selected plugin payload exceeds {MAX_PLUGIN_FILES} files"),
                ));
            }
            *bytes = bytes.saturating_add(metadata.len());
            if *bytes > MAX_PLUGIN_BYTES {
                return Err(RpcError::new(
                    "BAD_REQUEST",
                    format!("selected plugin payload exceeds {MAX_PLUGIN_BYTES} bytes"),
                ));
            }
            let mode = file_mode(&metadata);
            out.push(ArchiveEntry {
                path: child_prefix,
                mode,
                data: EntryData::File {
                    path,
                    size: metadata.len(),
                },
            });
        } else {
            return Err(RpcError::new(
                "BAD_REQUEST",
                format!(
                    "plugin payload contains unsupported file type: {}",
                    path.display()
                ),
            ));
        }
    }
    Ok(())
}

#[cfg(unix)]
fn file_mode(metadata: &fs::Metadata) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    metadata.permissions().mode() & 0o777
}

#[cfg(not(unix))]
fn file_mode(_metadata: &fs::Metadata) -> u32 {
    0o644
}

fn slash_path(raw: &str) -> String {
    raw.replace('\\', "/")
}

fn archive_path(root: Option<&str>, path: &str) -> String {
    match root {
        Some(root) if !root.is_empty() => format!("{root}/{path}"),
        _ => path.to_string(),
    }
}

fn write_zip(out: &Path, files: &[ArchiveEntry], root: Option<&str>) -> Result<(), RpcError> {
    let parent = ensure_parent(out)?;
    let temp = parent.join(format!(".cicd-installer-{}.tmp", nonce()));
    let file = File::create(&temp)
        .map_err(|error| RpcError::new("IO", format!("create {}: {error}", temp.display())))?;
    let mut zip = ZipWriter::new(file);
    let dirs = collect_dirs(files, root);
    let result = (|| -> Result<(), RpcError> {
        for dir in &dirs {
            let name = format!("{dir}/");
            let options = FileOptions::default()
                .compression_method(CompressionMethod::Deflated)
                .unix_permissions(0o755);
            zip.add_directory(name.as_str(), options)
                .map_err(|error| RpcError::new("IO", format!("add zip dir {name}: {error}")))?;
        }
        for entry in files {
            let path = archive_path(root, &entry.path);
            let options = FileOptions::default()
                .compression_method(CompressionMethod::Deflated)
                .unix_permissions(entry.mode);
            zip.start_file(path.as_str(), options)
                .map_err(|error| RpcError::new("IO", format!("start zip entry {path}: {error}")))?;
            match &entry.data {
                EntryData::Bytes(bytes) => zip.write_all(bytes).map_err(|error| {
                    RpcError::new("IO", format!("write zip entry {path}: {error}"))
                })?,
                EntryData::File { path: source, size } => {
                    let mut source_file = File::open(source).map_err(|error| {
                        RpcError::new("IO", format!("open {}: {error}", source.display()))
                    })?;
                    let copied = std::io::copy(&mut source_file, &mut zip).map_err(|error| {
                        RpcError::new("IO", format!("write zip entry {path}: {error}"))
                    })?;
                    if copied != *size {
                        return Err(RpcError::new(
                            "IO",
                            format!("file {} changed while packaging", source.display()),
                        ));
                    }
                }
            }
        }
        zip.finish()
            .map_err(|error| RpcError::new("IO", format!("finish zip: {error}")))?;
        Ok(())
    })();
    if let Err(error) = result {
        let _ = fs::remove_file(&temp);
        return Err(error);
    }
    fs::rename(&temp, out).map_err(|error| {
        let _ = fs::remove_file(&temp);
        RpcError::new("IO", format!("commit {}: {error}", out.display()))
    })
}

fn write_tar_gz(out: &Path, files: &[ArchiveEntry], root: Option<&str>) -> Result<(), RpcError> {
    let parent = ensure_parent(out)?;
    let temp = parent.join(format!(".cicd-installer-{}.tmp", nonce()));
    let file = File::create(&temp)
        .map_err(|error| RpcError::new("IO", format!("create {}: {error}", temp.display())))?;
    let result = (|| -> Result<(), RpcError> {
        let mut builder = tar::Builder::new(file)?;
        for dir in collect_dirs(files, root) {
            builder.add_dir(&dir, 0o755)?;
        }
        for entry in files {
            let path = archive_path(root, &entry.path);
            match &entry.data {
                EntryData::Bytes(bytes) => builder.add_bytes(&path, bytes, entry.mode)?,
                EntryData::File { path: source, size } => {
                    let file = File::open(source).map_err(|error| {
                        RpcError::new("IO", format!("open {}: {error}", source.display()))
                    })?;
                    if file_len(source)? != *size {
                        return Err(RpcError::new(
                            "IO",
                            format!("file {} changed while packaging", source.display()),
                        ));
                    }
                    builder.add_file(&path, file, entry.mode)?;
                }
            }
        }
        builder.finish()
    })();
    if let Err(error) = result {
        let _ = fs::remove_file(&temp);
        return Err(error);
    }
    fs::rename(&temp, out).map_err(|error| {
        let _ = fs::remove_file(&temp);
        RpcError::new("IO", format!("commit {}: {error}", out.display()))
    })
}

fn collect_dirs(files: &[ArchiveEntry], root: Option<&str>) -> BTreeSet<String> {
    let mut dirs = BTreeSet::new();
    for entry in files {
        let path = archive_path(root, &entry.path);
        let mut current = String::new();
        let parts = path.split('/').collect::<Vec<_>>();
        for part in &parts[..parts.len().saturating_sub(1)] {
            if !current.is_empty() {
                current.push('/');
            }
            current.push_str(part);
            dirs.insert(current.clone());
        }
    }
    dirs
}

pub(crate) fn ensure_parent(out: &Path) -> Result<PathBuf, RpcError> {
    let parent = out
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .ok_or_else(|| {
            RpcError::new(
                "BAD_REQUEST",
                format!("output path has no parent: {}", out.display()),
            )
        })?;
    fs::create_dir_all(parent)
        .map_err(|error| RpcError::new("IO", format!("create {}: {error}", parent.display())))?;
    Ok(parent.to_path_buf())
}

pub(crate) fn nonce() -> u128 {
    use std::time::{SystemTime, UNIX_EPOCH};
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    nanos ^ ((std::process::id() as u128) << 32)
}

mod tar {
    use clevis_rpc::RpcError;
    use flate2::write::GzEncoder;
    use flate2::Compression;
    use std::collections::BTreeMap;
    use std::fs::File;
    use std::io::{Read, Write};

    enum Payload<'a> {
        Dir,
        Bytes(&'a [u8]),
        File(File, u64),
    }

    pub struct Builder<W: Write> {
        writer: GzEncoder<W>,
        pending_dirs: BTreeMap<String, u32>,
    }

    impl<W: Write> Builder<W> {
        pub fn new(writer: W) -> Result<Self, RpcError> {
            Ok(Self {
                writer: GzEncoder::new(writer, Compression::default()),
                pending_dirs: BTreeMap::new(),
            })
        }

        pub fn add_dir(&mut self, path: &str, mode: u32) -> Result<(), RpcError> {
            self.pending_dirs
                .insert(path.trim_end_matches('/').to_string(), mode);
            Ok(())
        }

        pub fn add_bytes(&mut self, path: &str, bytes: &[u8], mode: u32) -> Result<(), RpcError> {
            self.flush_dirs()?;
            self.write_entry(path, Some(mode), Payload::Bytes(bytes))
        }

        pub fn add_file(&mut self, path: &str, file: File, mode: u32) -> Result<(), RpcError> {
            self.flush_dirs()?;
            let size = file
                .metadata()
                .map_err(|error| RpcError::new("IO", format!("stat {}: {error}", path)))?
                .len();
            self.write_entry(path, Some(mode), Payload::File(file, size))
        }

        fn flush_dirs(&mut self) -> Result<(), RpcError> {
            let dirs = std::mem::take(&mut self.pending_dirs);
            for (path, mode) in dirs {
                self.write_entry(&format!("{path}/"), Some(mode), Payload::Dir)?;
            }
            Ok(())
        }

        fn write_entry(
            &mut self,
            path: &str,
            mode: Option<u32>,
            payload: Payload<'_>,
        ) -> Result<(), RpcError> {
            let (size, typeflag) = match &payload {
                Payload::Dir => (0, b'5'),
                Payload::Bytes(bytes) => (bytes.len() as u64, b'0'),
                Payload::File(_, size) => (*size, b'0'),
            };
            let header = header(path, mode.unwrap_or(0o755), size, typeflag)?;
            self.writer.write_all(&header).map_err(|error| {
                RpcError::new("IO", format!("write tar header {path}: {error}"))
            })?;
            match payload {
                Payload::Dir => {}
                Payload::Bytes(bytes) => {
                    self.writer.write_all(bytes).map_err(|error| {
                        RpcError::new("IO", format!("write tar data {path}: {error}"))
                    })?;
                    self.write_padding(bytes.len())?;
                }
                Payload::File(mut file, size) => {
                    let mut remaining = size;
                    let mut buffer = [0u8; 64 * 1024];
                    while remaining > 0 {
                        let want = remaining.min(buffer.len() as u64) as usize;
                        let read = file.read(&mut buffer[..want]).map_err(|error| {
                            RpcError::new("IO", format!("read {}: {error}", path))
                        })?;
                        if read == 0 {
                            return Err(RpcError::new(
                                "IO",
                                format!("file {path} changed size while packaging"),
                            ));
                        }
                        self.writer.write_all(&buffer[..read]).map_err(|error| {
                            RpcError::new("IO", format!("write tar data {path}: {error}"))
                        })?;
                        remaining -= read as u64;
                    }
                    self.write_padding(size as usize)?;
                }
            }
            Ok(())
        }

        fn write_padding(&mut self, size: usize) -> Result<(), RpcError> {
            let pad = (512 - (size % 512)) % 512;
            if pad > 0 {
                let zeros = [0u8; 512];
                self.writer
                    .write_all(&zeros[..pad])
                    .map_err(|error| RpcError::new("IO", format!("write tar padding: {error}")))?;
            }
            Ok(())
        }

        pub fn finish(self) -> Result<(), RpcError> {
            let mut encoder = self.writer;
            encoder
                .write_all(&[0u8; 1024])
                .map_err(|error| RpcError::new("IO", format!("write tar trailer: {error}")))?;
            encoder
                .finish()
                .map_err(|error| RpcError::new("IO", format!("finish gzip: {error}")))?;
            Ok(())
        }
    }

    fn header(path: &str, mode: u32, size: u64, typeflag: u8) -> Result<[u8; 512], RpcError> {
        let bytes = path.as_bytes();
        if bytes.is_empty() || bytes.len() > 255 || bytes.contains(&0) {
            return Err(RpcError::new(
                "BAD_REQUEST",
                format!("archive path is invalid for tar: {path}"),
            ));
        }
        let (name, prefix) = if bytes.len() <= 100 {
            (bytes, &bytes[0..0])
        } else {
            let mut split = None;
            for (index, byte) in bytes.iter().enumerate().rev() {
                if *byte == b'/' {
                    let prefix_len = index;
                    let name_len = bytes.len() - index - 1;
                    if prefix_len > 0 && prefix_len <= 155 && name_len > 0 && name_len <= 100 {
                        split = Some(index);
                        break;
                    }
                }
            }
            let Some(index) = split else {
                return Err(RpcError::new(
                    "BAD_REQUEST",
                    format!("archive path is too long for tar: {path}"),
                ));
            };
            (&bytes[index + 1..], &bytes[..index])
        };
        let mut header = [0u8; 512];
        header[0..name.len()].copy_from_slice(name);
        write_octal(&mut header[100..108], mode as u64);
        write_octal(&mut header[108..116], 0);
        write_octal(&mut header[116..124], 0);
        write_octal(&mut header[124..136], size);
        write_octal(&mut header[136..148], 0);
        header[148..156].fill(b' ');
        header[156] = typeflag;
        header[257..263].copy_from_slice(b"ustar\0");
        header[263..265].copy_from_slice(b"00");
        header[345..345 + prefix.len()].copy_from_slice(prefix);
        let checksum: u32 = header.iter().map(|byte| *byte as u32).sum();
        let checksum_text = format!("{checksum:06o}\0 ");
        header[148..156].copy_from_slice(checksum_text.as_bytes());
        Ok(header)
    }

    fn write_octal(field: &mut [u8], value: u64) {
        let width = field.len() - 1;
        let text = format!("{value:0width$o}", width = width);
        let bytes = text.as_bytes();
        let copy = bytes.len().min(width);
        field[..copy].copy_from_slice(&bytes[bytes.len() - copy..]);
        field[width] = 0;
    }
}

fn install_sh(version: &str) -> String {
    INSTALL_SH_TEMPLATE.replace("__VERSION__", version)
}

fn install_ps1(version: &str) -> String {
    INSTALL_PS1_TEMPLATE.replace("__VERSION__", version)
}

const INSTALL_SH_TEMPLATE: &str = r#"#!/usr/bin/env bash
set -euo pipefail

PKG_VERSION="__VERSION__"
PKG_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
CLEVISHOME="${CLEVISHOME:-}"

if [[ -n "${CLEVISHOME}" && -d "${CLEVISHOME}" ]]; then
  current_version="unknown"
  if [[ -f "${CLEVISHOME}/VERSION" ]]; then
    current_version="$(cat "${CLEVISHOME}/VERSION")"
  fi
  echo "Detected existing Clevis installation at ${CLEVISHOME} (version ${current_version})."
  read -r -p "Update to Clevis ${PKG_VERSION}? [y/N] " answer
  if [[ ! "${answer}" =~ ^[Yy]([Ee][Ss])?$ ]]; then
    echo "Installation cancelled."
    exit 0
  fi
  install_dir="${CLEVISHOME}"
  repo_dir="${CLEVIS_PLUGIN_DIR:-${install_dir}/plugins}"
else
  default_dir="${HOME}/.clevis"
  read -r -p "Install directory [${default_dir}]: " install_dir
  install_dir="${install_dir:-${default_dir}}"
  default_repo="${install_dir}/plugins"
  read -r -p "Plugin repository directory [${default_repo}]: " repo_dir
  repo_dir="${repo_dir:-${default_repo}}"
fi

mkdir -p "${install_dir}/bin" "${repo_dir}"
cp "${PKG_ROOT}/bin/clevis" "${install_dir}/bin/clevis"
cp "${PKG_ROOT}/bin/clevis-host" "${install_dir}/bin/clevis-host"
chmod 755 "${install_dir}/bin/clevis" "${install_dir}/bin/clevis-host"
if [[ -f "${PKG_ROOT}/bin/clevis-desktop" ]]; then
  cp "${PKG_ROOT}/bin/clevis-desktop" "${install_dir}/bin/clevis-desktop"
  chmod 755 "${install_dir}/bin/clevis-desktop"
fi
cp -R "${PKG_ROOT}/plugins/." "${repo_dir}/"
printf '%s\n' "${PKG_VERSION}" > "${install_dir}/VERSION"
cat > "${install_dir}/.config" <<EOF
plugin_repo=${repo_dir}
framework_version=${PKG_VERSION}
EOF

if [[ -z "${CLEVISHOME:-}" ]]; then
  echo "Add the following to your shell profile:"
  echo "  export CLEVISHOME=\"${install_dir}\""
  echo "  export CLEVIS_PLUGIN_DIR=\"${repo_dir}\""
fi
echo "Clevis ${PKG_VERSION} installed at ${install_dir} with plugin repository ${repo_dir}."
"#;

const INSTALL_PS1_TEMPLATE: &str = r#"$ErrorActionPreference = 'Stop'
$PkgVersion = '__VERSION__'
$PkgRoot = Split-Path -Parent $MyInvocation.MyCommand.Path
$InstallDir = $env:CLEVISHOME

if ($InstallDir -and (Test-Path -LiteralPath $InstallDir -PathType Container)) {
  $CurrentVersion = 'unknown'
  $VersionFile = Join-Path $InstallDir 'VERSION'
  if (Test-Path -LiteralPath $VersionFile) {
    $CurrentVersion = (Get-Content -Raw -LiteralPath $VersionFile).Trim()
  }
  Write-Host "Detected existing Clevis installation at $InstallDir (version $CurrentVersion)."
  $Answer = Read-Host "Update to Clevis $PkgVersion? [y/N]"
  if ($Answer -notmatch '^(?i)y(es)?$') {
    Write-Host 'Installation cancelled.'
    exit 0
  }
  $RepoDir = if ($env:CLEVIS_PLUGIN_DIR) { $env:CLEVIS_PLUGIN_DIR } else { Join-Path $InstallDir 'plugins' }
} else {
  $DefaultDir = Join-Path $env:LOCALAPPDATA 'Clevis'
  $InputDir = Read-Host "Install directory [$DefaultDir]"
  $InstallDir = if ($InputDir) { $InputDir } else { $DefaultDir }
  $DefaultRepo = Join-Path $InstallDir 'plugins'
  $InputRepo = Read-Host "Plugin repository directory [$DefaultRepo]"
  $RepoDir = if ($InputRepo) { $InputRepo } else { $DefaultRepo }
}

$BinDir = Join-Path $InstallDir 'bin'
New-Item -ItemType Directory -Force -Path $BinDir, $RepoDir | Out-Null
Copy-Item -LiteralPath (Join-Path $PkgRoot 'bin\clevis.exe') -Destination (Join-Path $BinDir 'clevis.exe') -Force
Copy-Item -LiteralPath (Join-Path $PkgRoot 'bin\clevis-host.exe') -Destination (Join-Path $BinDir 'clevis-host.exe') -Force
if (Test-Path -LiteralPath (Join-Path $PkgRoot 'bin\clevis-desktop.exe')) {
  Copy-Item -LiteralPath (Join-Path $PkgRoot 'bin\clevis-desktop.exe') -Destination (Join-Path $BinDir 'clevis-desktop.exe') -Force
}
Copy-Item -Path (Join-Path $PkgRoot 'plugins\*') -Destination $RepoDir -Recurse -Force
Set-Content -LiteralPath (Join-Path $InstallDir 'VERSION') -Value $PkgVersion -Encoding ASCII
Set-Content -LiteralPath (Join-Path $InstallDir '.config') -Value ("plugin_repo=$RepoDir`nframework_version=$PkgVersion`n") -Encoding UTF8
[Environment]::SetEnvironmentVariable('CLEVISHOME', $InstallDir, 'User')
[Environment]::SetEnvironmentVariable('CLEVIS_PLUGIN_DIR', $RepoDir, 'User')
Write-Host "Clevis $PkgVersion installed at $InstallDir with plugin repository $RepoDir."
"#;
