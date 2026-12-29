use libloading::Library;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};

use crate::CoreError;

/// Cache key for a loaded shared library: immutable artifact digest, ABI layout
/// version and target platform (design §7.1).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct LibraryCacheKey {
    pub artifact_sha256: String,
    pub abi_version: u32,
    pub target: String,
}

impl LibraryCacheKey {
    pub fn new(
        artifact_sha256: impl Into<String>,
        abi_version: u32,
        target: impl Into<String>,
    ) -> Self {
        Self {
            artifact_sha256: artifact_sha256.into(),
            abi_version,
            target: target.into(),
        }
    }
}

/// Shared library cache keyed by `(artifact_sha256, abi_version, target)`.
///
/// The cache itself only holds [`Weak`] references. Generations and plugin
/// instances hold [`Arc<LibraryEntry>`]; the underlying `dlopen` handle is
/// closed when the last strong reference is dropped. The same key is opened
/// exactly once while at least one strong reference is alive, so multiple
/// generations and v-kernels share one mapped library (design §7.1, §4.2).
pub struct LibraryCache {
    entries: Mutex<HashMap<LibraryCacheKey, Weak<LibraryEntry>>>,
    opens: AtomicU64,
}

impl Default for LibraryCache {
    fn default() -> Self {
        Self::new()
    }
}

impl LibraryCache {
    pub fn new() -> Self {
        Self {
            entries: Mutex::new(HashMap::new()),
            opens: AtomicU64::new(0),
        }
    }

    /// Default target component for the cache key (`<os>-<arch>`).
    pub fn default_target() -> String {
        format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH)
    }

    /// Builds a key for the current host ABI and target.
    pub fn key_for(artifact_sha256: &str, abi_version: u32) -> LibraryCacheKey {
        LibraryCacheKey::new(artifact_sha256, abi_version, Self::default_target())
    }

    /// Number of successful `Library::open` calls performed by this cache.
    /// Exposed for tests and diagnostics to prove single-open semantics.
    pub fn open_count(&self) -> u64 {
        self.opens.load(Ordering::Acquire)
    }

    /// Number of live entries currently reachable through the weak map.
    pub fn live_entries(&self) -> usize {
        self.entries
            .lock()
            .map(|entries| {
                entries
                    .values()
                    .filter(|entry| entry.strong_count() > 0)
                    .count()
            })
            .unwrap_or(0)
    }

    /// Returns the cached entry for `key`, opening `path` at most once per
    /// live key. `validate` runs for both cache hits and misses so per-plugin
    /// descriptor/spec checks still reject mismatches; a failed validation on
    /// a fresh open closes the library and does not insert a cache entry.
    pub(crate) fn get_or_open<T, F>(
        &self,
        key: LibraryCacheKey,
        path: &Path,
        validate: F,
    ) -> Result<(Arc<LibraryEntry>, T), CoreError>
    where
        F: FnOnce(&Library) -> Result<T, CoreError>,
    {
        let mut entries = self
            .entries
            .lock()
            .map_err(|_| CoreError::Poisoned("library cache lock poisoned".into()))?;
        entries.retain(|_, weak| weak.strong_count() > 0);
        if let Some(entry) = entries.get(&key).and_then(Weak::upgrade) {
            let value = entry.with_library(validate)?;
            return Ok((entry, value));
        }
        let library = unsafe { clevis_platform::fs::open_library(path) }
            .map_err(|error| CoreError::Load(error.to_string()))?;
        self.opens.fetch_add(1, Ordering::AcqRel);
        let value = match validate(&library) {
            Ok(value) => value,
            Err(error) => {
                let _ = library.close();
                return Err(error);
            }
        };
        let entry = Arc::new(LibraryEntry {
            key: key.clone(),
            path: path.to_path_buf(),
            library: Mutex::new(Some(library)),
        });
        entries.insert(key, Arc::downgrade(&entry));
        Ok((entry, value))
    }
}

/// Strongly referenced library mapping. Dropping the last [`Arc`] of this
/// entry closes the underlying `dlopen` handle.
pub struct LibraryEntry {
    key: LibraryCacheKey,
    path: PathBuf,
    library: Mutex<Option<Library>>,
}

impl LibraryEntry {
    pub fn key(&self) -> &LibraryCacheKey {
        &self.key
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn with_library<T>(
        &self,
        validate: impl FnOnce(&Library) -> Result<T, CoreError>,
    ) -> Result<T, CoreError> {
        let guard = self
            .library
            .lock()
            .map_err(|_| CoreError::Poisoned("library entry lock poisoned".into()))?;
        let library = guard
            .as_ref()
            .ok_or_else(|| CoreError::Load("library entry already closed".into()))?;
        validate(library)
    }
}

impl std::fmt::Debug for LibraryEntry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LibraryEntry")
            .field("key", &self.key)
            .field("path", &self.path)
            .finish()
    }
}

impl Drop for LibraryEntry {
    fn drop(&mut self) {
        let library = match self.library.get_mut() {
            Ok(slot) => slot.take(),
            Err(poisoned) => poisoned.into_inner().take(),
        };
        if let Some(library) = library {
            if let Err(error) = library.close() {
                eprintln!(
                    "library cache failed to close {}: {error}",
                    self.path.display()
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_library_name() -> PathBuf {
        #[cfg(target_os = "macos")]
        {
            PathBuf::from("libSystem.B.dylib")
        }
        #[cfg(target_os = "windows")]
        {
            // A always-present system DLL resolved through the loader search
            // path (bare name, no directory component).
            PathBuf::from("kernel32.dll")
        }
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        {
            PathBuf::from("libc.so.6")
        }
    }

    #[test]
    fn same_artifact_key_opens_once_and_closes_after_last_ref() {
        let cache = LibraryCache::new();
        let key = LibraryCacheKey::new("sha-a", 6, "test-target");
        let path = test_library_name();

        let (first, value) = cache
            .get_or_open(key.clone(), &path, |_library| Ok::<_, CoreError>(7u32))
            .unwrap();
        assert_eq!(value, 7);
        assert_eq!(cache.open_count(), 1);
        assert_eq!(cache.live_entries(), 1);

        let (second, _) = cache
            .get_or_open(key.clone(), &path, |_library| Ok::<_, CoreError>(8u32))
            .unwrap();
        assert!(Arc::ptr_eq(&first, &second));
        assert_eq!(cache.open_count(), 1);
        assert_eq!(cache.live_entries(), 1);
        assert_eq!(Arc::strong_count(&first), 2);

        drop(first);
        assert_eq!(cache.live_entries(), 1);
        let (third, _) = cache
            .get_or_open(key.clone(), &path, |_library| Ok::<_, CoreError>(9u32))
            .unwrap();
        assert!(Arc::ptr_eq(&second, &third));
        assert_eq!(cache.open_count(), 1);

        drop(third);
        assert_eq!(cache.live_entries(), 1);
        drop(second);
        assert_eq!(cache.live_entries(), 0);

        let (reopened, _) = cache
            .get_or_open(key, &path, |_library| Ok::<_, CoreError>(10u32))
            .unwrap();
        assert_eq!(cache.open_count(), 2);
        drop(reopened);
        assert_eq!(cache.live_entries(), 0);
    }

    #[test]
    fn different_hash_abi_or_target_use_distinct_entries() {
        let cache = LibraryCache::new();
        let path = test_library_name();
        let keys = [
            LibraryCacheKey::new("sha-a", 6, "test-target"),
            LibraryCacheKey::new("sha-b", 6, "test-target"),
            LibraryCacheKey::new("sha-a", 5, "test-target"),
            LibraryCacheKey::new("sha-a", 6, "other-target"),
        ];
        let mut entries = Vec::new();
        for (index, key) in keys.into_iter().enumerate() {
            let (entry, _) = cache
                .get_or_open(key, &path, |_library| Ok::<_, CoreError>(index))
                .unwrap();
            assert!(entries
                .iter()
                .all(|existing: &Arc<LibraryEntry>| !Arc::ptr_eq(existing, &entry)));
            entries.push(entry);
        }
        assert_eq!(cache.open_count(), 4);
        assert_eq!(cache.live_entries(), 4);
        drop(entries);
        assert_eq!(cache.live_entries(), 0);
    }

    #[test]
    fn failed_validation_does_not_cache_entry() {
        let cache = LibraryCache::new();
        let key = LibraryCacheKey::new("sha-bad", 6, "test-target");
        let path = test_library_name();
        let error = cache
            .get_or_open::<(), _>(key.clone(), &path, |_library| {
                Err(CoreError::AbiMismatch("invalid descriptor".into()))
            })
            .unwrap_err();
        assert!(matches!(error, CoreError::AbiMismatch(_)));
        assert_eq!(cache.open_count(), 1);
        assert_eq!(cache.live_entries(), 0);

        let (entry, _) = cache
            .get_or_open(key, &path, |_library| Ok::<_, CoreError>(()))
            .unwrap();
        assert_eq!(cache.open_count(), 2);
        assert_eq!(cache.live_entries(), 1);
        drop(entry);
    }
}
