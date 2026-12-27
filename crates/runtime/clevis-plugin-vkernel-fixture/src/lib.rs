use clevis_plugin_sdk::clevis_kernel_api::{
    DataErrorCode, KernelDataOp, KernelDataRequest, KernelDataResponse,
};
use clevis_plugin_sdk::{export_plugin, HostContext, Plugin};
use clevis_rpc::{RpcError, RpcRequest};

struct VkernelFixture {
    host: HostContext,
    next_request_id: u64,
}

impl VkernelFixture {
    fn data_call(&self, op: KernelDataOp) -> Result<KernelDataResponse, RpcError> {
        let request = KernelDataRequest::new(self.next_request_id, op);
        self.host.kernel_data_call(&request)
    }
}

impl Plugin for VkernelFixture {
    const INTERFACE_HASH: u64 = 0x86c82b8c253c01f8;
    const CAPABILITIES: u64 = clevis_plugin_sdk::clevis_abi::CAP_SYNC;

    fn new(host: HostContext, config: &[u8]) -> Result<Self, RpcError> {
        if !config.is_empty() {
            host.state_set("boot_config", config)?;
        }
        Ok(Self {
            host,
            next_request_id: 1,
        })
    }

    fn invoke(&mut self, request: RpcRequest) -> Result<Vec<u8>, RpcError> {
        match request.method.as_str() {
            "ping" => Ok(format!(
                "vkernel-fixture pong: {}",
                String::from_utf8_lossy(&request.payload)
            )
            .into_bytes()),
            "remember" => {
                self.host.state_set("remember", &request.payload)?;
                Ok(b"ok".to_vec())
            }
            "recall" => Ok(self.host.state_get("remember")?.unwrap_or_default()),
            "boot_config" => Ok(self.host.state_get("boot_config")?.unwrap_or_default()),
            "whoami" => {
                let id = self.host.vkernel_id()?.unwrap_or_else(|| "none".into());
                Ok(id.into_bytes())
            }
            "caller_id" => Ok(self.host.caller_id()?.into_bytes()),
            "caller_mount" => Ok(self.host.caller_mount()?.unwrap_or_default().into_bytes()),
            "kernel_service_call" => {
                self.host
                    .kernel_service_call("nexusdb", "ping", &request.payload)
            }
            "data_put" => {
                self.next_request_id += 1;
                let response = self.data_call(KernelDataOp::TablePut {
                    namespace: None,
                    table: "items".into(),
                    key: b"plugin-key".to_vec(),
                    schema_version: 1,
                    value: request.payload,
                })?;
                if response.ok {
                    Ok(b"ok".to_vec())
                } else {
                    let error = response.error.unwrap_or_else(|| {
                        clevis_plugin_sdk::clevis_kernel_api::DataError::new(
                            DataErrorCode::Engine,
                            "kernel data put failed",
                        )
                    });
                    Err(RpcError::new(error.code.as_str(), error.message))
                }
            }
            "data_get" => {
                self.next_request_id += 1;
                let response = self.data_call(KernelDataOp::TableGet {
                    namespace: None,
                    table: "items".into(),
                    key: b"plugin-key".to_vec(),
                })?;
                if response.ok {
                    Ok(response.payload.unwrap_or_default())
                } else {
                    let error = response.error.unwrap_or_else(|| {
                        clevis_plugin_sdk::clevis_kernel_api::DataError::new(
                            DataErrorCode::Engine,
                            "kernel data get failed",
                        )
                    });
                    Err(RpcError::new(error.code.as_str(), error.message))
                }
            }
            "data_path_put" => {
                let text = String::from_utf8_lossy(&request.payload);
                let mut parts = text.splitn(3, '|');
                let path = parts.next().unwrap_or("");
                let key = parts.next().unwrap_or("");
                let value = parts.next().unwrap_or("");
                self.next_request_id += 1;
                let response = self.data_call(KernelDataOp::PathPut {
                    path: path.into(),
                    key: key.into(),
                    payload: value.as_bytes().to_vec(),
                })?;
                if response.ok {
                    Ok(b"ok".to_vec())
                } else {
                    let error = response.error.unwrap_or_else(|| {
                        clevis_plugin_sdk::clevis_kernel_api::DataError::new(
                            DataErrorCode::Engine,
                            "kernel path put failed",
                        )
                    });
                    Err(RpcError::new(error.code.as_str(), error.message))
                }
            }
            _ => Err(RpcError::new("NOT_FOUND", "unknown vkernel-fixture method")),
        }
    }
}

export_plugin!(VkernelFixture, "vkernel-fixture", "0.1.0");
