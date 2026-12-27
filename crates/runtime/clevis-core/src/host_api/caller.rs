use super::*;
// The invocation scope stack in `crate::invocation` is the single source of
// truth for nested caller identities (multi-instance/v-kernel merge).
use crate::invocation::current_invocation_caller;

/// Exposes the incoming caller identity to a plugin during its own invocation.
/// The plugin identity used for outbound host calls stays `HostCallContext`.
pub(super) unsafe extern "C" fn host_caller_id(
    host_ctx: *mut c_void,
    response_ptr: *mut u8,
    response_cap: usize,
    response_len: *mut usize,
) -> c_int {
    if host_ctx.is_null() || response_len.is_null() {
        return STATUS_ERROR;
    }
    let result = std::panic::catch_unwind(|| {
        let ctx = unsafe { &*(host_ctx as *const HostCallContext) };
        let caller = current_invocation_caller().unwrap_or_else(|| ctx.caller_id.clone());
        Ok::<Vec<u8>, CoreError>(caller.into_bytes())
    });
    match result {
        Ok(Ok(bytes)) => unsafe { write_bytes(response_ptr, response_cap, response_len, &bytes) },
        Ok(Err(error)) => status_for_core_error(&error),
        Err(_) => STATUS_ERROR,
    }
}

pub(super) unsafe extern "C" fn host_caller_mount(
    host_ctx: *mut c_void,
    response_ptr: *mut u8,
    response_cap: usize,
    response_len: *mut usize,
) -> c_int {
    if host_ctx.is_null() || response_len.is_null() {
        return STATUS_ERROR;
    }
    let result = std::panic::catch_unwind(|| {
        let ctx = unsafe { &*(host_ctx as *const HostCallContext) };
        let runtime = ctx
            .runtime
            .upgrade()
            .ok_or_else(|| CoreError::Plugin("runtime dropped".into()))?;
        let caller = current_invocation_caller().unwrap_or_else(|| ctx.caller_id.clone());
        Ok::<Option<String>, CoreError>(runtime.plugin_mounts().get(&caller).cloned())
    });
    match result {
        Ok(Ok(Some(mount))) => unsafe {
            write_bytes(response_ptr, response_cap, response_len, mount.as_bytes())
        },
        Ok(Ok(None)) => {
            unsafe {
                *response_len = 0;
            }
            STATUS_NOT_FOUND
        }
        Ok(Err(error)) => status_for_core_error(&error),
        Err(_) => STATUS_ERROR,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::invocation::{
        current_invocation_scope, enter_invocation_caller, enter_invocation_scope, InvocationScope,
    };

    #[test]
    fn invocation_scopes_nest_and_restore_via_caller_helpers() {
        assert_eq!(current_invocation_caller(), None);
        {
            let _outer = enter_invocation_caller("plugin-a");
            assert_eq!(current_invocation_caller().as_deref(), Some("plugin-a"));
            {
                let _inner = enter_invocation_caller("ui-bridge");
                assert_eq!(current_invocation_caller().as_deref(), Some("ui-bridge"));
            }
            assert_eq!(current_invocation_caller().as_deref(), Some("plugin-a"));
        }
        assert_eq!(current_invocation_caller(), None);
        {
            let _typed = enter_invocation_scope(InvocationScope::new("host"));
            assert_eq!(current_invocation_scope().unwrap().caller_id, "host");
        }
        assert_eq!(current_invocation_scope(), None);
    }
}
