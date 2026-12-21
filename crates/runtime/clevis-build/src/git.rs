use super::util::*;
use super::*;

pub(super) fn build_git(
    source: &str,
    request: &BuildRequest,
    backend_override: Option<&str>,
) -> Result<BuiltArtifact, String> {
    if backend_override == Some("git") {
        // Explicit git is handled here; nested backend choice comes from manifest.
    }
    fs::create_dir_all(&request.out_dir).map_err(|e| e.to_string())?;
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let work = request
        .out_dir
        .join(format!(".git-work-{}-{nonce}", std::process::id()));
    let _ = fs::remove_dir_all(&work);
    let clone = run_clean(
        "git",
        &[
            "clone".to_string(),
            "--no-checkout".to_string(),
            source.to_string(),
            work.to_string_lossy().into_owned(),
        ],
        &std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
        &[("GIT_TERMINAL_PROMPT", "0".into())],
    )
    .map_err(|e| format!("git clone {source}: {e}"))?;
    if !clone.status.success() {
        let _ = fs::remove_dir_all(&work);
        return Err(format!(
            "git clone {source} failed: {}",
            String::from_utf8_lossy(&clone.stderr).trim()
        ));
    }
    let rev = request.git_rev.clone().unwrap_or_else(|| "HEAD".into());
    let checkout = run_clean(
        "git",
        &[
            "-C".to_string(),
            work.to_string_lossy().into_owned(),
            "checkout".to_string(),
            "--detach".to_string(),
            rev.clone(),
        ],
        &work,
        &[("GIT_TERMINAL_PROMPT", "0".into())],
    );
    let checkout = match checkout {
        Ok(output) if output.status.success() => output,
        Ok(output) => {
            let _ = fs::remove_dir_all(&work);
            return Err(format!(
                "git checkout {rev} failed: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            ));
        }
        Err(error) => {
            let _ = fs::remove_dir_all(&work);
            return Err(format!("git checkout {rev}: {error}"));
        }
    };
    let _ = checkout;
    let commit = tool_version(
        "git",
        &["-C", &work.to_string_lossy(), "rev-parse", "HEAD"],
        &work,
    );
    let manifest = match Manifest::load_dir(&work) {
        Ok(manifest) => manifest,
        Err(error) => {
            let _ = fs::remove_dir_all(&work);
            return Err(format!("load cloned manifest: {error}"));
        }
    };
    let inner_backend = match backend_override {
        Some("git") | None => None,
        Some(other) => Some(other),
    };
    let result = build_local(
        &work,
        &request.out_dir,
        &manifest,
        inner_backend,
        request.allow_npm_scripts,
        Some(GitProvenance {
            url: source.to_string(),
            commit: commit.clone(),
        }),
    );
    let _ = fs::remove_dir_all(&work);
    result
}
