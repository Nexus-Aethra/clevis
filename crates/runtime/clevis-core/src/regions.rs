use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

use crate::CoreError;

#[cfg(unix)]
struct MappedRegion {
    ptr: *mut u8,
    len: usize,
    owner_plugin: String,
    generation_id: u64,
    maps: usize,
    owner_released: bool,
}

#[cfg(unix)]
unsafe impl Send for MappedRegion {}

pub struct SharedRegionManager {
    #[cfg(unix)]
    regions: Mutex<HashMap<u64, MappedRegion>>,
    next_id: AtomicU64,
}

impl Default for SharedRegionManager {
    fn default() -> Self {
        Self::new()
    }
}

impl SharedRegionManager {
    pub fn new() -> Self {
        Self {
            #[cfg(unix)]
            regions: Mutex::new(HashMap::new()),
            next_id: AtomicU64::new(1),
        }
    }

    #[cfg(unix)]
    pub fn create(
        &self,
        owner_plugin: &str,
        generation_id: u64,
        size: usize,
    ) -> Result<u64, CoreError> {
        if size == 0 {
            return Err(CoreError::Policy("shared region size must be > 0".into()));
        }
        let ptr = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                size,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED | libc::MAP_ANONYMOUS,
                -1,
                0,
            )
        };
        if ptr == libc::MAP_FAILED {
            return Err(CoreError::Io(std::io::Error::last_os_error()));
        }
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let mut regions = self.regions.lock().unwrap_or_else(|e| e.into_inner());
        regions.insert(
            id,
            MappedRegion {
                ptr: ptr.cast::<u8>(),
                len: size,
                owner_plugin: owner_plugin.to_string(),
                generation_id,
                maps: 0,
                owner_released: false,
            },
        );
        Ok(id)
    }

    #[cfg(not(unix))]
    pub fn create(
        &self,
        _owner_plugin: &str,
        _generation_id: u64,
        _size: usize,
    ) -> Result<u64, CoreError> {
        Err(CoreError::NotSupported(
            "shared regions require unix mmap".into(),
        ))
    }

    #[cfg(unix)]
    pub fn map(
        &self,
        id: u64,
        caller: &str,
        generation_id: u64,
    ) -> Result<(*mut u8, usize), CoreError> {
        let mut regions = self.regions.lock().unwrap_or_else(|e| e.into_inner());
        let region = regions
            .get_mut(&id)
            .ok_or_else(|| CoreError::NotFound(format!("shared region {id}")))?;
        if region.owner_plugin != caller || region.generation_id != generation_id {
            return Err(CoreError::Policy(format!(
                "shared region {id} is owned by {} generation {}",
                region.owner_plugin, region.generation_id
            )));
        }
        if region.owner_released {
            return Err(CoreError::GenerationRetired(format!(
                "shared region {id} owner released"
            )));
        }
        region.maps += 1;
        Ok((region.ptr, region.len))
    }

    #[cfg(not(unix))]
    pub fn map(
        &self,
        _id: u64,
        _caller: &str,
        _generation_id: u64,
    ) -> Result<(*mut u8, usize), CoreError> {
        Err(CoreError::NotSupported(
            "shared regions require unix mmap".into(),
        ))
    }

    #[cfg(unix)]
    pub fn unmap(&self, id: u64, caller: &str, generation_id: u64) -> bool {
        let mut regions = self.regions.lock().unwrap_or_else(|e| e.into_inner());
        let Some(region) = regions.get_mut(&id) else {
            return false;
        };
        if region.owner_plugin != caller || region.generation_id != generation_id {
            return false;
        }
        if region.maps > 0 {
            region.maps -= 1;
        }
        if region.owner_released && region.maps == 0 {
            if let Some(region) = regions.remove(&id) {
                unsafe {
                    libc::munmap(region.ptr.cast(), region.len);
                }
            }
        }
        true
    }

    #[cfg(not(unix))]
    pub fn unmap(&self, _id: u64, _caller: &str, _generation_id: u64) -> bool {
        false
    }

    #[cfg(unix)]
    pub fn release_generation(&self, generation_id: u64) -> usize {
        let mut regions = self.regions.lock().unwrap_or_else(|e| e.into_inner());
        let ids: Vec<u64> = regions
            .iter()
            .filter(|(_, region)| region.generation_id == generation_id)
            .map(|(id, _)| *id)
            .collect();
        let mut removed = 0;
        for id in ids {
            if let Some(region) = regions.get_mut(&id) {
                region.owner_released = true;
                if region.maps == 0 {
                    if let Some(region) = regions.remove(&id) {
                        unsafe {
                            libc::munmap(region.ptr.cast(), region.len);
                        }
                    }
                    removed += 1;
                }
            }
        }
        removed
    }

    #[cfg(not(unix))]
    pub fn release_generation(&self, _generation_id: u64) -> usize {
        0
    }

    #[cfg(unix)]
    pub fn stats(&self) -> RegionStats {
        let regions = self.regions.lock().unwrap_or_else(|e| e.into_inner());
        RegionStats {
            regions: regions.len(),
            mapped_bytes: regions.values().map(|region| region.len as u64).sum(),
            active_maps: regions.values().map(|region| region.maps).sum(),
        }
    }

    #[cfg(not(unix))]
    pub fn stats(&self) -> RegionStats {
        RegionStats::default()
    }

    #[cfg(unix)]
    pub fn owner_of(&self, id: u64) -> Option<(String, u64, bool)> {
        let regions = self.regions.lock().unwrap_or_else(|e| e.into_inner());
        regions.get(&id).map(|region| {
            (
                region.owner_plugin.clone(),
                region.generation_id,
                region.owner_released,
            )
        })
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RegionStats {
    pub regions: usize,
    pub mapped_bytes: u64,
    pub active_maps: usize,
}

#[cfg(unix)]
impl Drop for SharedRegionManager {
    fn drop(&mut self) {
        let mut regions = self.regions.lock().unwrap_or_else(|e| e.into_inner());
        for (_, region) in regions.drain() {
            unsafe {
                libc::munmap(region.ptr.cast(), region.len);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_region_maps_zero_copy_memory() {
        let manager = SharedRegionManager::new();
        let id = manager.create("plugin-a", 3, 64).unwrap();
        let (ptr_a, len_a) = manager.map(id, "plugin-a", 3).unwrap();
        assert!(manager.map(id, "plugin-b", 4).is_err());
        assert!(manager.map(id, "plugin-a", 4).is_err());
        assert_eq!(len_a, 64);
        unsafe {
            std::ptr::copy_nonoverlapping(b"hello".as_ptr(), ptr_a, 5);
            let view = std::slice::from_raw_parts(ptr_a, 5);
            assert_eq!(view, b"hello");
        }
        assert!(!manager.unmap(id, "plugin-b", 4));
        assert!(manager.unmap(id, "plugin-a", 3));
        assert!(manager.unmap(id, "plugin-a", 3));
        assert_eq!(manager.release_generation(3), 1);
        assert!(manager.owner_of(id).is_none());
        assert_eq!(manager.stats().regions, 0);
        assert!(!manager.unmap(id, "plugin-a", 3));
    }
}
