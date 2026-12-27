/// Exports the plugin entry point, static descriptor and ABI callbacks.
///
/// The descriptor advertises `api_min = SDK_API_MIN` (HostApi v11) and
/// `api_max = HOST_API_VERSION` (also v11). Hosts may still load legacy v9
/// binaries through API negotiation; kernel-public plugins require HostApi v11,
/// system trust and `CAP_KERNEL_SERVICE`.
#[macro_export]
macro_rules! export_plugin {
    ($plugin:ty, $id:literal, $version:literal) => {
        $crate::__export_plugin_impl!(
            $plugin,
            $id,
            $version,
            $crate::SDK_API_MIN,
            $crate::clevis_abi::HOST_API_VERSION
        );
    };
}

/// Exports a legacy HostApi v9 fixture/plugin descriptor (`api_min=1`,
/// `api_max=9`). Used to verify the host's 9..=11 negotiation (effective 9)
/// and legacy v-kernel state compatibility; production plugins use
/// `export_plugin!`.
#[macro_export]
macro_rules! export_plugin_legacy_v9 {
    ($plugin:ty, $id:literal, $version:literal) => {
        $crate::__export_plugin_impl!($plugin, $id, $version, 1u32, 9u32);
    };
}

#[doc(hidden)]
#[macro_export]
macro_rules! __export_plugin_impl {
    ($plugin:ty, $id:literal, $version:literal, $api_min:expr, $api_max:expr) => {
        const __CLEVIS_PLUGIN_ID: &[u8] = concat!($id, "\0").as_bytes();
        const __CLEVIS_PLUGIN_VERSION: &[u8] = concat!($version, "\0").as_bytes();

        static __CLEVIS_PLUGIN_DESCRIPTOR: $crate::clevis_abi::PluginDescriptor =
            $crate::clevis_abi::PluginDescriptor {
                descriptor_size: $crate::clevis_abi::PluginDescriptor::SIZE as u32,
                abi_version: $crate::clevis_abi::ABI_VERSION,
                interface_hash: <$plugin as $crate::Plugin>::INTERFACE_HASH,
                api_min: $api_min,
                api_max: $api_max,
                capabilities: <$plugin as $crate::Plugin>::CAPABILITIES,
                plugin_id_ptr: __CLEVIS_PLUGIN_ID.as_ptr(),
                plugin_id_len: __CLEVIS_PLUGIN_ID.len() - 1,
                version_ptr: __CLEVIS_PLUGIN_VERSION.as_ptr(),
                version_len: __CLEVIS_PLUGIN_VERSION.len() - 1,
                artifact_hash: [0u8; 32],
                state_schema_version: <$plugin as $crate::Plugin>::STATE_SCHEMA,
                reserved: 0,
            };

        #[no_mangle]
        pub extern "C" fn clevis_plugin_descriptor() -> *const $crate::clevis_abi::PluginDescriptor
        {
            &__CLEVIS_PLUGIN_DESCRIPTOR
        }

        #[no_mangle]
        pub extern "C" fn clevis_plugin_entry() -> $crate::clevis_abi::PluginApi {
            $crate::clevis_abi::PluginApi {
                abi_version: $crate::clevis_abi::ABI_VERSION,
                create: __clevis_create,
                invoke: __clevis_invoke,
                health: __clevis_health,
                deactivate: __clevis_deactivate,
                destroy: __clevis_destroy,
                stream: __clevis_stream,
                migrate_state: __clevis_migrate_state,
            }
        }

        unsafe extern "C" fn __clevis_create(
            host_api: *const $crate::clevis_abi::HostApi,
            host_ctx: *mut core::ffi::c_void,
            config_ptr: *const u8,
            config_len: usize,
        ) -> *mut core::ffi::c_void {
            if host_api.is_null() || (config_len > 0 && config_ptr.is_null()) {
                return core::ptr::null_mut();
            }
            let result = std::panic::catch_unwind(|| {
                let host_api = *host_api;
                if host_api.abi_version != $crate::clevis_abi::ABI_VERSION {
                    return core::ptr::null_mut();
                }
                let host = $crate::HostContext::new(host_api, host_ctx);
                let config = if config_len == 0 {
                    &[]
                } else {
                    std::slice::from_raw_parts(config_ptr, config_len)
                };
                match <$plugin as $crate::Plugin>::new(host, config) {
                    Ok(plugin) => Box::into_raw(Box::new(plugin)).cast::<core::ffi::c_void>(),
                    Err(_) => core::ptr::null_mut(),
                }
            });
            result.unwrap_or(core::ptr::null_mut())
        }

        unsafe extern "C" fn __clevis_invoke(
            instance: *mut core::ffi::c_void,
            request_ptr: *const u8,
            request_len: usize,
            response_ptr: *mut u8,
            response_cap: usize,
            response_len: *mut usize,
        ) -> core::ffi::c_int {
            if instance.is_null()
                || response_len.is_null()
                || (request_len > 0 && request_ptr.is_null())
            {
                return $crate::clevis_abi::STATUS_ERROR;
            }
            let result = std::panic::catch_unwind(|| {
                let request_bytes = if request_len == 0 {
                    &[][..]
                } else {
                    std::slice::from_raw_parts(request_ptr, request_len)
                };
                let request = $crate::clevis_rpc::decode_request(request_bytes)
                    .map_err(|e| $crate::clevis_rpc::RpcError::new("DECODE", e.to_string()))?;
                let plugin = &mut *(instance as *mut $plugin);
                let response = match plugin.invoke(request.clone()) {
                    Ok(payload) => $crate::clevis_rpc::RpcResponse {
                        version: $crate::clevis_rpc::RPC_VERSION,
                        id: request.id,
                        ok: true,
                        payload,
                        error: None,
                    },
                    Err(error) => $crate::clevis_rpc::RpcResponse {
                        version: $crate::clevis_rpc::RPC_VERSION,
                        id: request.id,
                        ok: false,
                        payload: Vec::new(),
                        error: Some(error),
                    },
                };
                $crate::clevis_rpc::encode_response(&response)
                    .map_err(|e| $crate::clevis_rpc::RpcError::new("ENCODE", e.to_string()))
            });
            let result = match result {
                Ok(result) => result,
                Err(_) => Err($crate::clevis_rpc::RpcError::new(
                    "PANIC",
                    "plugin panicked",
                )),
            };
            __clevis_write_response(result, response_ptr, response_cap, response_len)
        }

        unsafe extern "C" fn __clevis_health(instance: *mut core::ffi::c_void) -> core::ffi::c_int {
            if instance.is_null() {
                return $crate::clevis_abi::STATUS_ERROR;
            }
            let result = std::panic::catch_unwind(|| {
                let plugin = &mut *(instance as *mut $plugin);
                plugin.health()
            });
            match result {
                Ok(Ok(())) => $crate::clevis_abi::STATUS_OK,
                _ => $crate::clevis_abi::STATUS_ERROR,
            }
        }

        unsafe extern "C" fn __clevis_deactivate(instance: *mut core::ffi::c_void) {
            if instance.is_null() {
                return;
            }
            let _ = std::panic::catch_unwind(|| {
                let plugin = &mut *(instance as *mut $plugin);
                plugin.deactivate();
            });
        }

        unsafe extern "C" fn __clevis_destroy(instance: *mut core::ffi::c_void) {
            if !instance.is_null() {
                let _ = std::panic::catch_unwind(|| {
                    drop(Box::from_raw(instance as *mut $plugin));
                });
            }
        }

        unsafe extern "C" fn __clevis_stream(
            instance: *mut core::ffi::c_void,
            request_ptr: *const u8,
            request_len: usize,
            response_ptr: *mut u8,
            response_cap: usize,
            response_len: *mut usize,
        ) -> core::ffi::c_int {
            if instance.is_null()
                || response_len.is_null()
                || (request_len > 0 && request_ptr.is_null())
            {
                return $crate::clevis_abi::STATUS_ERROR;
            }
            let result = std::panic::catch_unwind(|| {
                let request_bytes = if request_len == 0 {
                    &[][..]
                } else {
                    std::slice::from_raw_parts(request_ptr, request_len)
                };
                let request = $crate::clevis_rpc::decode_request(request_bytes)
                    .map_err(|e| $crate::clevis_rpc::RpcError::new("DECODE", e.to_string()))?;
                let plugin = &mut *(instance as *mut $plugin);
                plugin.stream(request)
            });
            let result = match result {
                Ok(result) => result,
                Err(_) => Err($crate::clevis_rpc::RpcError::new(
                    "PANIC",
                    "plugin stream panicked",
                )),
            };
            let bytes = $crate::__clevis_encode_bincode(&result);
            __clevis_write_bytes(&bytes, response_ptr, response_cap, response_len)
        }

        unsafe extern "C" fn __clevis_migrate_state(
            instance: *mut core::ffi::c_void,
            from_schema: u32,
            to_schema: u32,
            input_ptr: *const u8,
            input_len: usize,
            response_ptr: *mut u8,
            response_cap: usize,
            response_len: *mut usize,
        ) -> core::ffi::c_int {
            if instance.is_null()
                || response_len.is_null()
                || (input_len > 0 && input_ptr.is_null())
            {
                return $crate::clevis_abi::STATUS_ERROR;
            }
            let result = std::panic::catch_unwind(|| {
                let input = if input_len == 0 {
                    &[][..]
                } else {
                    std::slice::from_raw_parts(input_ptr, input_len)
                };
                let plugin = &mut *(instance as *mut $plugin);
                plugin.migrate_state(from_schema, to_schema, input)
            });
            let result = match result {
                Ok(result) => result,
                Err(_) => Err($crate::clevis_rpc::RpcError::new(
                    "PANIC",
                    "plugin migrate_state panicked",
                )),
            };
            let bytes = $crate::__clevis_encode_bincode(&result);
            __clevis_write_bytes(&bytes, response_ptr, response_cap, response_len)
        }

        unsafe fn __clevis_write_response(
            result: Result<Vec<u8>, $crate::clevis_rpc::RpcError>,
            response_ptr: *mut u8,
            response_cap: usize,
            response_len: *mut usize,
        ) -> core::ffi::c_int {
            let bytes = match result {
                Ok(bytes) => bytes,
                Err(error) => {
                    let response = $crate::clevis_rpc::RpcResponse {
                        version: $crate::clevis_rpc::RPC_VERSION,
                        id: 0,
                        ok: false,
                        payload: Vec::new(),
                        error: Some(error),
                    };
                    $crate::clevis_rpc::encode_response(&response).unwrap_or_default()
                }
            };
            __clevis_write_bytes(&bytes, response_ptr, response_cap, response_len)
        }

        unsafe fn __clevis_write_bytes(
            bytes: &[u8],
            response_ptr: *mut u8,
            response_cap: usize,
            response_len: *mut usize,
        ) -> core::ffi::c_int {
            if bytes.len() > response_cap {
                *response_len = bytes.len();
                return $crate::clevis_abi::STATUS_BUFFER_TOO_SMALL;
            }
            if !response_ptr.is_null() {
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), response_ptr, bytes.len());
            }
            *response_len = bytes.len();
            $crate::clevis_abi::STATUS_OK
        }
    };
}

#[cfg(test)]
mod tests {
    use crate::clevis_abi::{PluginDescriptor, ABI_VERSION, CAP_SYNC, HOST_API_VERSION};
    use crate::{HostContext, Plugin};
    use clevis_rpc::{RpcError, RpcRequest};

    struct MockPlugin;

    impl Plugin for MockPlugin {
        fn new(_host: HostContext, _config: &[u8]) -> Result<Self, RpcError> {
            Ok(Self)
        }

        fn invoke(&mut self, _request: RpcRequest) -> Result<Vec<u8>, RpcError> {
            Ok(Vec::new())
        }
    }

    export_plugin!(MockPlugin, "mock-plugin", "0.1.0");

    #[test]
    fn exported_descriptor_uses_v11_sdk_api_range() {
        let descriptor = unsafe { *clevis_plugin_descriptor() };
        assert_eq!(descriptor.abi_version, ABI_VERSION);
        assert_eq!(descriptor.abi_version, 6);
        assert_eq!(descriptor.api_min, crate::SDK_API_MIN);
        assert_eq!(descriptor.api_min, 11);
        assert_eq!(descriptor.api_max, HOST_API_VERSION);
        assert_eq!(descriptor.api_max, 11);
        assert_eq!(descriptor.capabilities, CAP_SYNC);
        assert_eq!(
            descriptor.descriptor_size as usize,
            std::mem::size_of::<PluginDescriptor>()
        );
        let id = unsafe {
            std::slice::from_raw_parts(descriptor.plugin_id_ptr, descriptor.plugin_id_len)
        };
        assert_eq!(id, b"mock-plugin");
        let version =
            unsafe { std::slice::from_raw_parts(descriptor.version_ptr, descriptor.version_len) };
        assert_eq!(version, b"0.1.0");
        assert_eq!(descriptor.state_schema_version, 1);
        let api = clevis_plugin_entry();
        assert_eq!(api.abi_version, ABI_VERSION);
    }
}
