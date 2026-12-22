use super::*;

pub(crate) fn build(
    prepared: &PreparedEntry,
    options: &PackageBuildOptions,
) -> Result<BuiltPackage, String> {
    require_command("dpkg-deb")?;
    let architecture = match std::env::consts::ARCH {
        "x86_64" => "amd64",
        "aarch64" => "arm64",
        other => return Err(format!("unsupported DEB architecture: {other}")),
    };
    let stage = options.out_dir.join(format!(
        ".clevis-deb-{}-{}",
        prepared.slug,
        std::process::id()
    ));
    if stage.exists() {
        fs::remove_dir_all(&stage)
            .map_err(|error| format!("clean {}: {error}", stage.display()))?;
    }
    let result = (|| {
        let root = stage.join("root");
        write_file(
            root.join("DEBIAN/control"),
            control_file(prepared, architecture).as_bytes(),
            false,
        )?;
        let install_rel = prepared.install_root.trim_start_matches('/');
        let desktop_rel = prepared.desktop_path.trim_start_matches('/');
        write_file(
            root.join(format!("{install_rel}/clevis")),
            &fs::read(&options.clevis_binary)
                .map_err(|error| format!("read clevis binary: {error}"))?,
            true,
        )?;
        write_file(
            root.join(format!("{install_rel}/clevis-launch")),
            launcher_script(&prepared.entry.id, &prepared.socket).as_bytes(),
            true,
        )?;
        write_file(
            root.join(format!("{install_rel}/icon.png")),
            &prepared.icon_png,
            false,
        )?;
        write_file(
            root.join(format!("{install_rel}/entry.json")),
            &desktop::entry_json(&prepared.entry)?,
            false,
        )?;
        write_file(
            root.join(desktop_rel),
            desktop_entry(&prepared.install_root, prepared).as_bytes(),
            false,
        )?;
        let output = options.out_dir.join(format!(
            "{}_{}_{}.deb",
            prepared.package_name, prepared.version, architecture
        ));
        run_command(
            Command::new("dpkg-deb")
                .args(["--build", "--root-owner-group"])
                .arg(&stage.join("root"))
                .arg(&output),
            "dpkg-deb build",
        )?;
        run_command(
            Command::new("dpkg-deb").arg("--info").arg(&output),
            "dpkg-deb inspect",
        )?;
        finish_package(PackageFormat::Deb, output, prepared)
    })();
    let _ = fs::remove_dir_all(&stage);
    result
}

fn control_file(prepared: &PreparedEntry, architecture: &str) -> String {
    let description = prepared.entry.description.replace(['\r', '\n'], " ");
    format!(
        "Package: {}\nVersion: {}\nSection: utils\nPriority: optional\nArchitecture: {}\nMaintainer: {}\nDepends: libc6\nDescription: {}\n {}\n",
        prepared.package_name,
        prepared.version,
        architecture,
        prepared.vendor,
        prepared.entry.title.replace(['\r', '\n'], " "),
        description
    )
}
