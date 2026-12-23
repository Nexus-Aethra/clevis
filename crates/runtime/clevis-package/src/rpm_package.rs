use super::*;
use rpm::{Dependency, FileOptions, Package, PackageBuilder, Scriptlet};

pub(crate) fn build(
    prepared: &PreparedEntry,
    options: &PackageBuildOptions,
) -> Result<BuiltPackage, String> {
    let architecture = match std::env::consts::ARCH {
        "x86_64" => "x86_64",
        "aarch64" => "aarch64",
        other => return Err(format!("unsupported RPM architecture: {other}")),
    };
    let mut builder = PackageBuilder::new(
        &prepared.package_name,
        &prepared.version,
        &prepared.license,
        architecture,
        &prepared.entry.title,
    );
    builder
        .epoch(0)
        .release(&prepared.release)
        .description(&prepared.entry.description)
        .vendor(&prepared.vendor)
        .requires(Dependency::any("glibc"))
        .requires(Dependency::any("bash"));
    if !prepared.homepage.is_empty() {
        builder.url(&prepared.homepage);
    }
    let binary =
        fs::read(&options.clevis_binary).map_err(|error| format!("read clevis binary: {error}"))?;
    builder
        .with_file_contents(
            binary,
            FileOptions::new(format!("{}/clevis", prepared.install_root)).permissions(0o755),
        )
        .map_err(|error| format!("rpm add clevis: {error}"))?;
    builder
        .with_file_contents(
            launcher_script(&prepared.entry.id, &prepared.socket).into_bytes(),
            FileOptions::new(format!("{}/clevis-launch", prepared.install_root)).permissions(0o755),
        )
        .map_err(|error| format!("rpm add launcher: {error}"))?;
    builder
        .with_file_contents(
            prepared.icon_png.clone(),
            FileOptions::new(format!("{}/icon.png", prepared.install_root)).permissions(0o644),
        )
        .map_err(|error| format!("rpm add icon: {error}"))?;
    builder
        .with_file_contents(
            desktop::entry_json(&prepared.entry)?,
            FileOptions::new(format!("{}/entry.json", prepared.install_root)).permissions(0o644),
        )
        .map_err(|error| format!("rpm add entry: {error}"))?;
    builder
        .with_file_contents(
            autostart_json(prepared, "rpm-installer")?,
            FileOptions::new(format!("{}/autostart.json", prepared.install_root))
                .permissions(0o644),
        )
        .map_err(|error| format!("rpm add autostart: {error}"))?;
    builder
        .with_file_contents(
            desktop_entry(&prepared.install_root, prepared).into_bytes(),
            FileOptions::new(&prepared.desktop_path).permissions(0o644),
        )
        .map_err(|error| format!("rpm add desktop entry: {error}"))?;
    builder
        .post_install_script(Scriptlet::new(post_install_script(prepared)).prog(vec!["/bin/sh"]))
        .pre_uninstall_script(Scriptlet::new(pre_uninstall_script(prepared)).prog(vec!["/bin/sh"]));
    let package = builder
        .build()
        .map_err(|error| format!("rpm build: {error}"))?;
    let output = options.out_dir.join(format!(
        "{}-{}-{}.{}.rpm",
        prepared.package_name, prepared.version, prepared.release, architecture
    ));
    package
        .write_file(&output)
        .map_err(|error| format!("write rpm: {error}"))?;
    let parsed = Package::open(&output).map_err(|error| format!("inspect rpm: {error}"))?;
    if parsed
        .metadata
        .get_name()
        .map_err(|error| error.to_string())?
        != prepared.package_name
    {
        return Err("rpm metadata verification failed".to_string());
    }
    finish_package(PackageFormat::Rpm, output, prepared)
}

pub(crate) fn post_install_script(prepared: &PreparedEntry) -> String {
    let autostart_dir = desktop::shell_quote(&prepared.autostart_dir);
    let autostart_file = desktop::shell_quote(&autostart_record_path(prepared));
    let packaged = desktop::shell_quote(&format!(
        "{}/autostart.json",
        prepared.install_root.trim_end_matches('/')
    ));
    format!(
        "#!/bin/sh\nAUTOSTART_DIR={autostart_dir}\nAUTOSTART_FILE={autostart_file}\nif mkdir -p \"$AUTOSTART_DIR\" && chmod 700 \"$AUTOSTART_DIR\" 2>/dev/null; then\n  :\nelse\n  echo \"warning: failed to prepare autostart directory $AUTOSTART_DIR\" >&2\nfi\nif cp -f {packaged} \"$AUTOSTART_FILE\" && chmod 600 \"$AUTOSTART_FILE\"; then\n  :\nelse\n  echo \"warning: failed to register autostart entry $AUTOSTART_FILE\" >&2\nfi\nexit 0\n"
    )
}

pub(crate) fn pre_uninstall_script(prepared: &PreparedEntry) -> String {
    let autostart_dir = desktop::shell_quote(&prepared.autostart_dir);
    let autostart_file = desktop::shell_quote(&autostart_record_path(prepared));
    format!(
        "#!/bin/sh\nAUTOSTART_DIR={autostart_dir}\nAUTOSTART_FILE={autostart_file}\nif [ \"$1\" = \"0\" ]; then\n  rm -f \"$AUTOSTART_FILE\" || true\n  rmdir \"$AUTOSTART_DIR\" 2>/dev/null || true\nfi\nexit 0\n"
    )
}
