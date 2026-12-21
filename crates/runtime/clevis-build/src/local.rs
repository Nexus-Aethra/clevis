use super::finalize::*;
use super::util::*;
use super::*;

pub(super) fn build_local(
    source_dir: &Path,
    out_dir: &Path,
    manifest: &Manifest,
    backend_override: Option<&str>,
    allow_npm_scripts: bool,
    git: Option<GitProvenance>,
) -> Result<BuiltArtifact, String> {
    let backend_name = match backend_override {
        Some(value) => value.to_string(),
        None => detect_backend_name(source_dir, manifest)?,
    };
    let context = BuildContext {
        source_dir,
        out_dir,
        manifest,
        allow_npm_scripts,
    };
    let raw = match backend_name.as_str() {
        "cargo" => CargoBackend.build(&context),
        "npm" => NpmBackend.build(&context),
        "local" => LocalBackend.build(&context),
        "git" => Err(BuildError::UnsupportedBackend(
            "nested git backend is not allowed".into(),
        )),
        other => Err(BuildError::UnsupportedBackend(other.into())),
    }
    .map_err(|e| e.to_string())?;
    finalize_artifact(&raw, manifest, source_dir, out_dir, git.as_ref())
}
