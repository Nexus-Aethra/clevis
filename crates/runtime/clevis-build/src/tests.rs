use super::*;
use crate::util::detect_backend_name;

fn temp_dir(tag: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "clevis-build-test-{tag}-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let _ = fs::remove_dir_all(&path);
    fs::create_dir_all(&path).unwrap();
    path
}

#[test]
fn detects_backends_and_rejects_unknown() {
    let dir = temp_dir("detect");
    fs::write(
            dir.join("plugin.clevis"),
            "plugin demo 0.1.0\ndescription Test plugin\nmount /demo\nprovide /demo 1 {\n  description Test provide\n  rpc ping(bytes) -> bytes\n}\n",
        )
        .unwrap();
    fs::write(
        dir.join("Cargo.toml"),
        "[package]\nname = \"demo\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    let manifest = Manifest::load_dir(&dir).unwrap();
    assert_eq!(detect_backend_name(&dir, &manifest).unwrap(), "cargo");
    let request = BuildRequest {
        source: dir.to_string_lossy().into_owned(),
        out_dir: dir.join("out"),
        backend: Some("unknown".into()),
        git_rev: None,
        allow_npm_scripts: false,
    };
    assert!(build_plugin(&request)
        .unwrap_err()
        .contains("unsupported backend"));
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn backend_list_covers_required_backends() {
    let names: Vec<String> = list_backends().into_iter().map(|item| item.name).collect();
    assert_eq!(names, vec!["cargo", "npm", "git", "local"]);
}
