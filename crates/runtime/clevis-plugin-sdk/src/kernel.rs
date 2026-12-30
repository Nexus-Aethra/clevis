use super::*;
use clevis_kernel_api::{
    decode_response, encode_request, DataError, DataErrorCode, KernelDataOp, KernelDataRequest,
    KernelDataResponse, KERNEL_DATA_PROTOCOL_VERSION,
};

impl HostContext {
    /// Returns the current/bound logical v-kernel id for this call.
    ///
    /// Returns `Ok(None)` in kernel/internal scope where no v-kernel is bound.
    /// This value is observational only (logging/behavior branching) and is
    /// never an authorization input; authorization stays in the kernel.
    pub fn vkernel_id(&self) -> Result<Option<String>, RpcError> {
        let result = self.call_with_buffer(|ptr, cap, len| unsafe {
            (self.host_api.vkernel_id)(self.host_ctx, ptr, cap, len)
        });
        match result {
            Ok(bytes) => String::from_utf8(bytes)
                .map(Some)
                .map_err(|error| RpcError::new("DECODE", error.to_string())),
            Err(error) if error.code == "NOT_FOUND" => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// Executes a logical kernel data operation through the kernel data broker.
    ///
    /// The request carries no v-kernel/store/physical/SQL fields; identity is
    /// supplied by the kernel call context. A structured failure response is
    /// mapped to an [`RpcError`] whose code is the `DATA_*` error code.
    pub fn kernel_data_call(
        &self,
        request: &KernelDataRequest,
    ) -> Result<KernelDataResponse, RpcError> {
        let request_bytes =
            encode_request(request).map_err(|error| RpcError::new("ENCODE", error.to_string()))?;
        let bytes = self.call_with_buffer(|ptr, cap, len| unsafe {
            (self.host_api.kernel_data_call)(
                self.host_ctx,
                request_bytes.as_ptr(),
                request_bytes.len(),
                ptr,
                cap,
                len,
            )
        })?;
        let response =
            decode_response(&bytes).map_err(|error| RpcError::new("DECODE", error.to_string()))?;
        if response.version != KERNEL_DATA_PROTOCOL_VERSION {
            return Err(RpcError::new(
                "PROTOCOL",
                format!(
                    "unexpected kernel data response version {}",
                    response.version
                ),
            ));
        }
        if response.request_id != request.request_id {
            return Err(RpcError::new(
                "PROTOCOL",
                "kernel data response request_id mismatch",
            ));
        }
        if response.ok {
            Ok(response)
        } else {
            let error = response.error.unwrap_or_else(|| {
                DataError::new(DataErrorCode::Engine, "kernel data call failed")
            });
            Err(RpcError::new(error.code.as_str(), error.message))
        }
    }

    /// Checks whether `target_plugin` (or the calling plugin itself when `None`)
    /// has an effective runtime permission grant on `service` via the kernel's
    /// capability query channel on the existing `kernel_data_call` HostApi.
    pub fn plugin_permission_allowed(
        &self,
        target_plugin: Option<&str>,
        service: &str,
    ) -> Result<bool, RpcError> {
        static NEXT_PERMISSION_QUERY_ID: std::sync::atomic::AtomicU64 =
            std::sync::atomic::AtomicU64::new(1);
        let id = NEXT_PERMISSION_QUERY_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let request = KernelDataRequest::new(
            id,
            KernelDataOp::CheckPermission {
                target: target_plugin.map(str::to_string),
                service: service.to_string(),
            },
        );
        let response = self.kernel_data_call(&request)?;
        Ok(response
            .payload
            .as_deref()
            .and_then(|bytes| bytes.first())
            .copied()
            .unwrap_or(0)
            != 0)
    }

    /// Calls a selected, pinned kernel-public service logical interface.
    ///
    /// The host validates the current v-kernel's `kernel_services` selection,
    /// base revision and arguments before dispatching on the kernel layer.
    pub fn kernel_service_call(
        &self,
        service: &str,
        method: &str,
        payload: &[u8],
    ) -> Result<Vec<u8>, RpcError> {
        self.call_with_buffer(|ptr, cap, len| unsafe {
            (self.host_api.kernel_service_call)(
                self.host_ctx,
                service.as_ptr(),
                service.len(),
                method.as_ptr(),
                method.len(),
                payload.as_ptr(),
                payload.len(),
                ptr,
                cap,
                len,
            )
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clevis_abi::{
        HostApi, ABI_VERSION, CAP_SYNC, STATUS_ERROR, STATUS_NOT_FOUND, STATUS_NOT_SUPPORTED,
        STATUS_OK, STATUS_PERMISSION_DENIED, STATUS_TIMEOUT, STATUS_UNAVAILABLE,
    };
    use clevis_kernel_api::{encode_response, DataError, DataErrorCode, KernelDataOp};
    use std::cell::RefCell;
    use std::ffi::c_void;
    use std::os::raw::c_int;

    #[derive(Default)]
    struct MockState {
        vkernel_status: c_int,
        vkernel_value: Vec<u8>,
        data_status: c_int,
        data_response: Vec<u8>,
        last_data_request: Option<Vec<u8>>,
        service_status: c_int,
        service_response: Vec<u8>,
        last_service_call: Option<(String, String, Vec<u8>)>,
    }

    thread_local! {
        static MOCK: RefCell<MockState> = RefCell::new(MockState::default());
    }

    fn with_mock<R>(f: impl FnOnce(&mut MockState) -> R) -> R {
        MOCK.with(|mock| f(&mut mock.borrow_mut()))
    }

    fn reset_mock() {
        with_mock(|mock| *mock = MockState::default());
    }

    fn copy_response(bytes: &[u8], ptr: *mut u8, cap: usize, len: *mut usize) -> c_int {
        if len.is_null() {
            return STATUS_ERROR;
        }
        unsafe {
            *len = bytes.len();
        }
        if bytes.len() > cap {
            return clevis_abi::STATUS_BUFFER_TOO_SMALL;
        }
        if !ptr.is_null() && !bytes.is_empty() {
            unsafe {
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr, bytes.len());
            }
        }
        STATUS_OK
    }

    unsafe fn read_slice<'a>(ptr: *const u8, len: usize) -> &'a [u8] {
        if len == 0 {
            &[]
        } else {
            std::slice::from_raw_parts(ptr, len)
        }
    }

    unsafe extern "C" fn mock_vkernel_id(
        _ctx: *mut c_void,
        response_ptr: *mut u8,
        response_cap: usize,
        response_len: *mut usize,
    ) -> c_int {
        with_mock(|mock| {
            if mock.vkernel_status != STATUS_OK {
                if !response_len.is_null() {
                    unsafe {
                        *response_len = 0;
                    }
                }
                return mock.vkernel_status;
            }
            let value = mock.vkernel_value.clone();
            copy_response(&value, response_ptr, response_cap, response_len)
        })
    }

    unsafe extern "C" fn mock_data_call(
        _ctx: *mut c_void,
        request_ptr: *const u8,
        request_len: usize,
        response_ptr: *mut u8,
        response_cap: usize,
        response_len: *mut usize,
    ) -> c_int {
        let request = unsafe { read_slice(request_ptr, request_len) }.to_vec();
        with_mock(|mock| {
            mock.last_data_request = Some(request);
            if mock.data_status != STATUS_OK {
                if !response_len.is_null() {
                    unsafe {
                        *response_len = 0;
                    }
                }
                return mock.data_status;
            }
            let response = mock.data_response.clone();
            copy_response(&response, response_ptr, response_cap, response_len)
        })
    }

    unsafe extern "C" fn mock_service_call(
        _ctx: *mut c_void,
        service_ptr: *const u8,
        service_len: usize,
        method_ptr: *const u8,
        method_len: usize,
        payload_ptr: *const u8,
        payload_len: usize,
        response_ptr: *mut u8,
        response_cap: usize,
        response_len: *mut usize,
    ) -> c_int {
        let service =
            String::from_utf8_lossy(unsafe { read_slice(service_ptr, service_len) }).into_owned();
        let method =
            String::from_utf8_lossy(unsafe { read_slice(method_ptr, method_len) }).into_owned();
        let payload = unsafe { read_slice(payload_ptr, payload_len) }.to_vec();
        with_mock(|mock| {
            mock.last_service_call = Some((service, method, payload));
            if mock.service_status != STATUS_OK {
                if !response_len.is_null() {
                    unsafe {
                        *response_len = 0;
                    }
                }
                return mock.service_status;
            }
            let response = mock.service_response.clone();
            copy_response(&response, response_ptr, response_cap, response_len)
        })
    }

    unsafe extern "C" fn dummy_request_response(
        _ctx: *mut c_void,
        _request_ptr: *const u8,
        _request_len: usize,
        _response_ptr: *mut u8,
        _response_cap: usize,
        _response_len: *mut usize,
    ) -> c_int {
        STATUS_NOT_SUPPORTED
    }

    unsafe extern "C" fn dummy_response(
        _ctx: *mut c_void,
        _response_ptr: *mut u8,
        _response_cap: usize,
        _response_len: *mut usize,
    ) -> c_int {
        STATUS_NOT_SUPPORTED
    }

    unsafe extern "C" fn dummy_key_value(
        _ctx: *mut c_void,
        _key_ptr: *const u8,
        _key_len: usize,
        _value_ptr: *const u8,
        _value_len: usize,
    ) -> c_int {
        STATUS_NOT_SUPPORTED
    }

    unsafe extern "C" fn dummy_key_only(
        _ctx: *mut c_void,
        _key_ptr: *const u8,
        _key_len: usize,
    ) -> c_int {
        STATUS_NOT_SUPPORTED
    }

    unsafe extern "C" fn dummy_key_out_u64(
        _ctx: *mut c_void,
        _key_ptr: *const u8,
        _key_len: usize,
        _out: *mut u64,
    ) -> c_int {
        STATUS_NOT_SUPPORTED
    }

    unsafe extern "C" fn dummy_u64_u64_response(
        _ctx: *mut c_void,
        _a: u64,
        _b: u64,
        _response_ptr: *mut u8,
        _response_cap: usize,
        _response_len: *mut usize,
    ) -> c_int {
        STATUS_NOT_SUPPORTED
    }

    unsafe extern "C" fn dummy_u64_only(_ctx: *mut c_void, _id: u64) -> c_int {
        STATUS_NOT_SUPPORTED
    }

    unsafe extern "C" fn dummy_size_out_u64(
        _ctx: *mut c_void,
        _size: usize,
        _out: *mut u64,
    ) -> c_int {
        STATUS_NOT_SUPPORTED
    }

    unsafe extern "C" fn dummy_u64_out_ptr_len(
        _ctx: *mut c_void,
        _id: u64,
        _ptr_out: *mut *mut u8,
        _len_out: *mut usize,
    ) -> c_int {
        STATUS_NOT_SUPPORTED
    }

    unsafe extern "C" fn dummy_u64_response(
        _ctx: *mut c_void,
        _id: u64,
        _response_ptr: *mut u8,
        _response_cap: usize,
        _response_len: *mut usize,
    ) -> c_int {
        STATUS_NOT_SUPPORTED
    }

    unsafe extern "C" fn dummy_u64_out_u32(
        _ctx: *mut c_void,
        _id: u64,
        _state_out: *mut u32,
    ) -> c_int {
        STATUS_NOT_SUPPORTED
    }

    fn mock_host_api() -> HostApi {
        HostApi {
            abi_version: ABI_VERSION,
            invoke: dummy_request_response,
            reload: dummy_request_response,
            status: dummy_response,
            state_get: dummy_request_response,
            state_set: dummy_key_value,
            state_delete: dummy_key_only,
            grant: dummy_request_response,
            revoke: dummy_request_response,
            permissions: dummy_response,
            plugin_mounts: dummy_response,
            event_publish: dummy_key_value,
            event_subscribe: dummy_key_out_u64,
            event_poll: dummy_u64_u64_response,
            event_unsubscribe: dummy_u64_only,
            shm_create: dummy_size_out_u64,
            shm_map: dummy_u64_out_ptr_len,
            shm_unmap: dummy_u64_only,
            invoke_async: dummy_key_out_u64,
            task_await: dummy_u64_response,
            task_status: dummy_u64_out_u32,
            task_cancel: dummy_u64_only,
            invoke_stream: dummy_key_out_u64,
            stream_next: dummy_u64_response,
            stream_cancel: dummy_u64_only,
            caller_id: dummy_response,
            caller_mount: dummy_response,
            interfaces_list: dummy_response,
            gateway_invoke: dummy_request_response,
            gateway_audit: dummy_request_response,
            vkernel_id: mock_vkernel_id,
            kernel_data_call: mock_data_call,
            kernel_service_call: mock_service_call,
            // Bridge is a host-controlled system-plugin-only callback; the
            // generic SDK mock only needs a valid function pointer.
            bridge_call: dummy_request_response,
        }
    }

    fn test_context() -> HostContext {
        HostContext::new(mock_host_api(), std::ptr::null_mut())
    }

    #[test]
    fn vkernel_id_maps_values_not_found_and_status_errors() {
        reset_mock();
        let context = test_context();

        with_mock(|mock| {
            mock.vkernel_status = STATUS_OK;
            mock.vkernel_value = b"alpha".to_vec();
        });
        assert_eq!(context.vkernel_id().unwrap().as_deref(), Some("alpha"));

        with_mock(|mock| {
            mock.vkernel_status = STATUS_NOT_FOUND;
            mock.vkernel_value.clear();
        });
        assert_eq!(context.vkernel_id().unwrap(), None);

        with_mock(|mock| {
            mock.vkernel_status = STATUS_PERMISSION_DENIED;
        });
        let error = context.vkernel_id().unwrap_err();
        assert_eq!(error.code, "PERMISSION_DENIED");

        with_mock(|mock| {
            mock.vkernel_status = STATUS_OK;
            mock.vkernel_value = vec![0xff, 0xfe];
        });
        assert_eq!(context.vkernel_id().unwrap_err().code, "DECODE");
    }

    #[test]
    fn kernel_data_call_forwards_request_and_maps_responses_and_errors() {
        reset_mock();
        let context = test_context();
        let request = KernelDataRequest::new(
            7,
            KernelDataOp::TableGet {
                namespace: None,
                table: "items".into(),
                key: b"k".to_vec(),
            },
        );
        let expected_request = encode_request(&request).unwrap();
        let response = KernelDataResponse::success_with_payload(7, b"value".to_vec());
        with_mock(|mock| {
            mock.data_status = STATUS_OK;
            mock.data_response = encode_response(&response).unwrap();
        });
        let received = context.kernel_data_call(&request).unwrap();
        assert_eq!(received, response);
        with_mock(|mock| {
            assert_eq!(
                mock.last_data_request.as_deref(),
                Some(expected_request.as_slice())
            );
        });

        let failure = KernelDataResponse::failure(
            7,
            DataError::new(DataErrorCode::AccessDenied, "denied by mapping"),
        );
        with_mock(|mock| {
            mock.data_response = encode_response(&failure).unwrap();
        });
        let error = context.kernel_data_call(&request).unwrap_err();
        assert_eq!(error.code, "DATA_ACCESS_DENIED");
        assert_eq!(error.message, "denied by mapping");

        with_mock(|mock| {
            mock.data_status = STATUS_NOT_SUPPORTED;
        });
        assert_eq!(
            context.kernel_data_call(&request).unwrap_err().code,
            "NOT_SUPPORTED"
        );

        with_mock(|mock| {
            mock.data_status = STATUS_PERMISSION_DENIED;
        });
        assert_eq!(
            context.kernel_data_call(&request).unwrap_err().code,
            "PERMISSION_DENIED"
        );

        let mut bad_version = KernelDataResponse::success(7);
        bad_version.version = 99;
        with_mock(|mock| {
            mock.data_status = STATUS_OK;
            mock.data_response = encode_response(&bad_version).unwrap();
        });
        assert_eq!(
            context.kernel_data_call(&request).unwrap_err().code,
            "PROTOCOL"
        );

        let mut bad_id = KernelDataResponse::success(99);
        bad_id.request_id = 99;
        with_mock(|mock| {
            mock.data_response = encode_response(&bad_id).unwrap();
        });
        assert_eq!(
            context.kernel_data_call(&request).unwrap_err().code,
            "PROTOCOL"
        );
    }

    #[test]
    fn kernel_data_call_retries_small_response_buffer() {
        reset_mock();
        let context = test_context();
        let request = KernelDataRequest::new(1, KernelDataOp::ConfigGet);
        let payload = vec![0x5a; 12_000];
        let response = KernelDataResponse::success_with_payload(1, payload.clone());
        with_mock(|mock| {
            mock.data_status = STATUS_OK;
            mock.data_response = encode_response(&response).unwrap();
        });
        let received = context.kernel_data_call(&request).unwrap();
        assert_eq!(received.payload, Some(payload));
    }

    #[test]
    fn kernel_service_call_forwards_arguments_and_maps_errors() {
        reset_mock();
        let context = test_context();
        with_mock(|mock| {
            mock.service_status = STATUS_OK;
            mock.service_response = b"result".to_vec();
        });
        let result = context
            .kernel_service_call("storage-data", "put", b"payload")
            .unwrap();
        assert_eq!(result, b"result");
        with_mock(|mock| {
            assert_eq!(
                mock.last_service_call,
                Some((
                    "storage-data".to_string(),
                    "put".to_string(),
                    b"payload".to_vec()
                ))
            );
        });

        for (status, expected) in [
            (STATUS_NOT_FOUND, "NOT_FOUND"),
            (STATUS_PERMISSION_DENIED, "PERMISSION_DENIED"),
            (STATUS_NOT_SUPPORTED, "NOT_SUPPORTED"),
            (STATUS_UNAVAILABLE, "UNAVAILABLE"),
            (STATUS_TIMEOUT, "TIMEOUT"),
        ] {
            with_mock(|mock| {
                mock.service_status = status;
            });
            assert_eq!(
                context
                    .kernel_service_call("storage-data", "put", b"x")
                    .unwrap_err()
                    .code,
                expected
            );
        }
    }

    #[test]
    fn sdk_declares_v11_only_and_host_rejects_legacy_ranges() {
        assert_eq!(crate::SDK_API_MIN, 11);
        assert_eq!(clevis_abi::HOST_API_VERSION, 11);
        assert_eq!(clevis_abi::ABI_VERSION, 6);
        // The SDK descriptor is the exact v11 range.
        assert_eq!(clevis_abi::negotiate_host_api(11, 11), Some(11));
        assert_eq!(clevis_abi::negotiate_host_api(11, 12), Some(11));
        // All legacy / spanning-legacy ranges are rejected: no v9/v10 fallback.
        for (api_min, api_max) in [
            (1, 9),
            (9, 9),
            (1, 10),
            (9, 10),
            (10, 10),
            (1, 11),
            (9, 11),
            (10, 11),
            (12, 11),
        ] {
            assert_eq!(
                clevis_abi::negotiate_host_api(api_min, api_max),
                None,
                "expected {api_min}..={api_max} rejected"
            );
        }
        assert_eq!(clevis_abi::CAP_KERNEL_SERVICE, 1 << 5);
        let _ = CAP_SYNC;
    }
}
