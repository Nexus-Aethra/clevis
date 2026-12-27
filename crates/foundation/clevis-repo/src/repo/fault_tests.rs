use super::{FaultPoint, PublishRequest, Repo};
use crate::error::RepoError;
use crate::model::EntrySource;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

struct TempDir(PathBuf);
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn temp_dir(name: &str) -> TempDir {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let path = std::env::temp_dir().join(format!(
        "clevis-repo-fault-{name}-{}-{nanos}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&path);
    fs::create_dir_all(&path).unwrap();
    TempDir(path)
}

fn write_package(root: &Path, id: &str, version: &str, bytes: &[u8]) -> PathBuf {
    let dir = root.join(format!("pkg-{id}-{version}"));
    fs::create_dir_all(&dir).unwrap();
    let artifact = format!("lib{}.so", id.replace('-', "_"));
    let manifest = format!(
        "plugin {id} {version}\ndescription Test package {id}\nmount /demo/{id}\nstate 1\nconcurrency 1\nbackend native\nbuild cargo\nartifact {artifact}\n\nprovide /demo/{id} 1 {{\n  description Test service {id}\n  rpc ping(bytes) -> bytes\n}}\n"
    );
    fs::write(dir.join("plugin.clevis"), manifest).unwrap();
    fs::write(dir.join(&artifact), bytes).unwrap();
    dir
}

fn request(source: EntrySource) -> PublishRequest {
    PublishRequest {
        trust_class: crate::model::TrustClass::Ordinary,
        source,
        message: Some("fault test publish".into()),
    }
}

#[test]
fn fault_after_package_write_leaves_head_unchanged_and_retry_succeeds() {
    let temp = temp_dir("after-package");
    let data_dir = temp.0.join("data");
    let repo = Repo::init_data_dir(&data_dir).unwrap();
    let pkg1 = write_package(&temp.0, "pkg-a", "0.1.0", b"artifact-a");
    let outcome = repo
        .publish_package(&pkg1, PublishRequest::publish_external())
        .unwrap();
    assert_eq!(outcome.revision, 1);
    assert!(outcome.head_changed);
    let head_before = fs::read(repo.root().join(".clevis-repo/head.json")).unwrap();
    let pkg2 = write_package(&temp.0, "pkg-b", "0.1.0", b"artifact-b");
    let error = repo
        .publish_internal(
            &pkg2,
            request(EntrySource::Publish),
            FaultPoint::AfterPackage,
        )
        .unwrap_err();
    assert!(matches!(
        error,
        RepoError::InjectedFault {
            point: "after package write"
        }
    ));
    let head_after = fs::read(repo.root().join(".clevis-repo/head.json")).unwrap();
    assert_eq!(head_before, head_after);
    let reopened = Repo::open_data_dir(&data_dir).unwrap();
    assert_eq!(reopened.head().unwrap().revision, 1);
    assert!(!reopened
        .root()
        .join(".clevis-repo/revisions/000002.json")
        .exists());
    // Retry publishes revision 2 and reuses/verifies any staged immutable package.
    let outcome2 = reopened.publish_external(&pkg2, None).unwrap();
    assert_eq!(outcome2.revision, 2);
    assert!(outcome2.head_changed);
    assert!(!outcome2.unchanged);
}

#[test]
fn fault_after_revision_before_head_is_atomic_and_recoverable() {
    let temp = temp_dir("after-revision");
    let data_dir = temp.0.join("data");
    let repo = Repo::init_data_dir(&data_dir).unwrap();
    let pkg1 = write_package(&temp.0, "pkg-a", "0.1.0", b"artifact-a");
    repo.publish_external(&pkg1, None).unwrap();
    let head_before = fs::read(repo.root().join(".clevis-repo/head.json")).unwrap();
    let rev1_before = fs::read(repo.root().join(".clevis-repo/revisions/000001.json")).unwrap();
    let pkg2 = write_package(&temp.0, "pkg-b", "0.1.0", b"artifact-b");
    let error = repo
        .publish_internal(
            &pkg2,
            request(EntrySource::Publish),
            FaultPoint::AfterRevisionWrite,
        )
        .unwrap_err();
    assert!(matches!(
        error,
        RepoError::InjectedFault {
            point: "after revision write"
        }
    ));
    let head_after = fs::read(repo.root().join(".clevis-repo/head.json")).unwrap();
    assert_eq!(head_before, head_after);
    assert_eq!(
        fs::read(repo.root().join(".clevis-repo/revisions/000001.json")).unwrap(),
        rev1_before
    );
    // Uncommitted revision file may exist, but head still points at revision 1.
    assert!(repo
        .root()
        .join(".clevis-repo/revisions/000002.json")
        .exists());
    let reopened = Repo::open_data_dir(&data_dir).unwrap();
    assert_eq!(reopened.head().unwrap().revision, 1);
    // Next publish atomically replaces the uncommitted revision 2 file.
    let mut retry = request(EntrySource::Publish);
    retry.message = Some("retry after crash".into());
    let outcome = reopened
        .publish_internal(&pkg2, retry, FaultPoint::None)
        .unwrap();
    assert_eq!(outcome.revision, 2);
    assert_eq!(reopened.head().unwrap().revision, 2);
    let current = reopened.current().unwrap().1;
    assert_eq!(current.entries.len(), 2);
    assert_eq!(current.revision, 2);
}

#[test]
fn fault_before_head_rename_leaves_old_head_and_no_temp_files() {
    let temp = temp_dir("before-head");
    let data_dir = temp.0.join("data");
    let repo = Repo::init_data_dir(&data_dir).unwrap();
    let pkg1 = write_package(&temp.0, "pkg-a", "0.1.0", b"artifact-a");
    repo.publish_external(&pkg1, None).unwrap();
    let head_before = fs::read(repo.root().join(".clevis-repo/head.json")).unwrap();
    let pkg2 = write_package(&temp.0, "pkg-b", "0.1.0", b"artifact-b");
    let error = repo
        .publish_internal(
            &pkg2,
            request(EntrySource::Publish),
            FaultPoint::BeforeHeadRename,
        )
        .unwrap_err();
    assert!(matches!(
        error,
        RepoError::InjectedFault {
            point: "before rename"
        }
    ));
    let head_after = fs::read(repo.root().join(".clevis-repo/head.json")).unwrap();
    assert_eq!(head_before, head_after);
    let meta_dir = repo.root().join(".clevis-repo");
    for entry in fs::read_dir(&meta_dir).unwrap() {
        let name = entry.unwrap().file_name().to_string_lossy().into_owned();
        assert!(!name.contains(".tmp-"), "leftover temp file {name}");
    }
    let reopened = Repo::open_data_dir(&data_dir).unwrap();
    assert_eq!(reopened.head().unwrap().revision, 1);
    let outcome = reopened.publish_external(&pkg2, None).unwrap();
    assert_eq!(outcome.revision, 2);
}
