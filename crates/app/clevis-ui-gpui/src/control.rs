use clevis_rpc::{
    decode_response, encode_control, encode_control_v2, ControlEnvelope, ControlEnvelopeV2,
    RpcRequest, RpcResponse, CONTROL_PROTOCOL_VERSION, CONTROL_PROTOCOL_VERSION_V2, RPC_VERSION,
};
use serde_json::Value;
use std::env;
use std::fs;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

const MAX_FRAME_BYTES: u64 = 16 * 1024 * 1024;
const DEFAULT_READ_TIMEOUT: Duration = Duration::from_secs(3);

#[derive(Debug)]
pub struct ControlClient {
    socket: PathBuf,
    token_override: Option<String>,
    next_id: AtomicU64,
    /// When set, requests use control protocol v2 carrying this logical
    /// v-kernel target (per-v-kernel GPUI windows). Unset keeps legacy v1.
    vkernel: Option<String>,
}

impl ControlClient {
    pub fn new(socket: PathBuf, token_override: Option<String>) -> Self {
        Self {
            socket,
            token_override,
            next_id: AtomicU64::new(1),
            vkernel: None,
        }
    }

    pub fn with_vkernel(
        socket: PathBuf,
        token_override: Option<String>,
        vkernel: Option<String>,
    ) -> Self {
        Self {
            socket,
            token_override,
            next_id: AtomicU64::new(1),
            vkernel,
        }
    }

    /// Creates an independent client for another worker thread. Every
    /// request opens its own control connection, so concurrent threads never
    /// share a socket or the request-id counter.
    pub fn duplicate(&self) -> Self {
        Self {
            socket: self.socket.clone(),
            token_override: self.token_override.clone(),
            next_id: AtomicU64::new(1),
            vkernel: self.vkernel.clone(),
        }
    }

    fn token(&self) -> String {
        if let Some(token) = &self.token_override {
            return token.trim().to_string();
        }
        if let Ok(token) = env::var("CLEVIS_CONTROL_TOKEN") {
            if !token.trim().is_empty() {
                return token.trim().to_string();
            }
        }
        fs::read_to_string(clevis_platform::ipc::token_path(&self.socket))
            .map(|token| token.trim().to_string())
            .unwrap_or_default()
    }

    fn request(
        &self,
        service: &str,
        method: &str,
        payload: Vec<u8>,
        timeout: Duration,
    ) -> Result<RpcResponse, String> {
        let request_id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let request = RpcRequest {
            version: RPC_VERSION,
            id: request_id,
            service: service.to_string(),
            method: method.to_string(),
            payload,
        };
        let token = self.token();
        let envelope_bytes = match &self.vkernel {
            Some(vkernel) => {
                let envelope = ControlEnvelopeV2 {
                    protocol: CONTROL_PROTOCOL_VERSION_V2,
                    token,
                    vkernel: Some(vkernel.clone()),
                    request,
                };
                encode_control_v2(&envelope).map_err(|error| error.to_string())?
            }
            None => {
                let envelope = ControlEnvelope {
                    protocol: CONTROL_PROTOCOL_VERSION,
                    token,
                    request,
                };
                encode_control(&envelope).map_err(|error| error.to_string())?
            }
        };
        let mut stream = clevis_platform::ipc::ControlStream::connect(&self.socket)
            .map_err(|error| format!("connect {}: {error}", self.socket.display()))?;
        stream
            .set_read_timeout(Some(timeout))
            .map_err(|error| error.to_string())?;
        stream
            .set_write_timeout(Some(Duration::from_secs(5)))
            .map_err(|error| error.to_string())?;
        stream
            .write_all(&(envelope_bytes.len() as u64).to_be_bytes())
            .map_err(|error| error.to_string())?;
        stream
            .write_all(&envelope_bytes)
            .map_err(|error| error.to_string())?;
        let mut len_bytes = [0u8; 8];
        stream
            .read_exact(&mut len_bytes)
            .map_err(|error| error.to_string())?;
        let len = u64::from_be_bytes(len_bytes);
        if len == 0 || len > MAX_FRAME_BYTES {
            return Err("invalid control response length".into());
        }
        let mut response_bytes = vec![0u8; len as usize];
        stream
            .read_exact(&mut response_bytes)
            .map_err(|error| error.to_string())?;
        let response = decode_response(&response_bytes).map_err(|error| error.to_string())?;
        if response.id != request_id {
            return Err(format!(
                "control response id mismatch: expected {request_id}, got {}",
                response.id
            ));
        }
        Ok(response)
    }

    fn json_call(
        &self,
        service: &str,
        method: &str,
        payload: &Value,
        timeout: Duration,
    ) -> Result<Value, String> {
        let bytes = serde_json::to_vec(payload).map_err(|error| error.to_string())?;
        let response = self.request(service, method, bytes, timeout)?;
        if !response.ok {
            return Err(response
                .error
                .map(|error| format!("{}: {}", error.code, error.message))
                .unwrap_or_else(|| "remote call failed".into()));
        }
        serde_json::from_slice(&response.payload)
            .map_err(|error| format!("decode {service}.{method}: {error}"))
    }

    pub fn control_json(&self, method: &str, payload: &Value) -> Result<Value, String> {
        self.control_json_timeout(method, payload, DEFAULT_READ_TIMEOUT)
    }

    pub fn control_json_timeout(
        &self,
        method: &str,
        payload: &Value,
        timeout: Duration,
    ) -> Result<Value, String> {
        self.json_call("/system/host/control", method, payload, timeout)
    }

    pub fn ui_json(&self, method: &str, payload: &Value) -> Result<Value, String> {
        self.json_call("/ui/bridge", method, payload, DEFAULT_READ_TIMEOUT)
    }
}
