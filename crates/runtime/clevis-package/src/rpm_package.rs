use super::*;
use rpm::{Dependency, FileOptions, Package, PackageBuilder};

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
            desktop_entry(&prepared.install_root, prepared).into_bytes(),
            FileOptions::new(&prepared.desktop_path).permissions(0o644),
        )
        .map_err(|error| format!("rpm add desktop entry: {error}"))?;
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
