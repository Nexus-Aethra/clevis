use super::*;

pub(super) unsafe extern "C" fn host_shm_create(
    host_ctx: *mut c_void,
    size: usize,
    region_id: *mut u64,
) -> c_int {
    if host_ctx.is_null() || region_id.is_null() {
        return STATUS_ERROR;
    }
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(
        || -> Result<u64, CoreError> {
            let ctx = unsafe { &*(host_ctx as *const HostCallContext) };
            let runtime = upgrade_runtime(ctx)?;
            runtime.create_region(&ctx.caller_id, ctx.generation_id, size)
        },
    ));
    match result {
        Ok(Ok(id)) => {
            unsafe {
                *region_id = id;
            }
            STATUS_OK
        }
        Ok(Err(error)) => status_for_core_error(&error),
        Err(_) => STATUS_ERROR,
    }
}

pub(super) unsafe extern "C" fn host_shm_map(
    host_ctx: *mut c_void,
    region_id: u64,
    ptr_out: *mut *mut u8,
    len_out: *mut usize,
) -> c_int {
    if host_ctx.is_null() || ptr_out.is_null() || len_out.is_null() {
        return STATUS_ERROR;
    }
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(
        || -> Result<(*mut u8, usize), CoreError> {
            let ctx = unsafe { &*(host_ctx as *const HostCallContext) };
            let runtime = upgrade_runtime(ctx)?;
            runtime.map_region(region_id, &ctx.caller_id, ctx.generation_id)
        },
    ));
    match result {
        Ok(Ok((ptr, len))) => {
            unsafe {
                *ptr_out = ptr;
                *len_out = len;
            }
            STATUS_OK
        }
        Ok(Err(error)) => status_for_core_error(&error),
        Err(_) => STATUS_ERROR,
    }
}

pub(super) unsafe extern "C" fn host_shm_unmap(host_ctx: *mut c_void, region_id: u64) -> c_int {
    if host_ctx.is_null() {
        return STATUS_ERROR;
    }
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| -> c_int {
        let ctx = unsafe { &*(host_ctx as *const HostCallContext) };
        let runtime = match upgrade_runtime(ctx) {
            Ok(runtime) => runtime,
            Err(error) => return status_for_core_error(&error),
        };
        if runtime.unmap_region(region_id, &ctx.caller_id, ctx.generation_id) {
            STATUS_OK
        } else {
            STATUS_NOT_FOUND
        }
    }));
    result.unwrap_or(STATUS_ERROR)
}
