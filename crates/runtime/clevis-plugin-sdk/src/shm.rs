use super::*;

impl HostContext {
    pub fn shm_create(&self, size: usize) -> Result<u64, RpcError> {
        let mut region_id = 0u64;
        let status = unsafe { (self.host_api.shm_create)(self.host_ctx, size, &mut region_id) };
        match status {
            STATUS_OK => Ok(region_id),
            STATUS_NOT_SUPPORTED => Err(RpcError::new("NOT_SUPPORTED", "shm not supported")),
            _ => Err(RpcError::new("HOST_ERROR", "host shm_create failed")),
        }
    }

    pub fn shm_map(&self, region_id: u64) -> Result<SharedMapping<'_>, RpcError> {
        let mut ptr: *mut u8 = std::ptr::null_mut();
        let mut len = 0usize;
        let status =
            unsafe { (self.host_api.shm_map)(self.host_ctx, region_id, &mut ptr, &mut len) };
        match status {
            STATUS_OK => Ok(SharedMapping {
                host: self,
                region_id,
                ptr,
                len,
                mapped: true,
            }),
            STATUS_NOT_FOUND => Err(RpcError::new("NOT_FOUND", "shared region not found")),
            STATUS_PERMISSION_DENIED => {
                Err(RpcError::new("PERMISSION_DENIED", "permission denied"))
            }
            _ => Err(RpcError::new("HOST_ERROR", "host shm_map failed")),
        }
    }

    pub fn shm_unmap(&self, region_id: u64) -> Result<bool, RpcError> {
        let status = unsafe { (self.host_api.shm_unmap)(self.host_ctx, region_id) };
        match status {
            STATUS_OK => Ok(true),
            STATUS_NOT_FOUND => Ok(false),
            _ => Err(RpcError::new("HOST_ERROR", "host shm_unmap failed")),
        }
    }
}

pub struct SharedMapping<'a> {
    host: &'a HostContext,
    region_id: u64,
    ptr: *mut u8,
    len: usize,
    mapped: bool,
}

impl SharedMapping<'_> {
    pub fn region_id(&self) -> u64 {
        self.region_id
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn ptr(&self) -> *mut u8 {
        self.ptr
    }

    pub fn as_slice(&self) -> &[u8] {
        if self.ptr.is_null() || self.len == 0 {
            &[]
        } else {
            unsafe { std::slice::from_raw_parts(self.ptr, self.len) }
        }
    }

    pub fn as_mut_slice(&mut self) -> &mut [u8] {
        if self.ptr.is_null() || self.len == 0 {
            &mut []
        } else {
            unsafe { std::slice::from_raw_parts_mut(self.ptr, self.len) }
        }
    }
}

impl Drop for SharedMapping<'_> {
    fn drop(&mut self) {
        if self.mapped {
            let _ =
                unsafe { (self.host.host_api().shm_unmap)(self.host.host_ctx(), self.region_id) };
            self.mapped = false;
        }
    }
}
