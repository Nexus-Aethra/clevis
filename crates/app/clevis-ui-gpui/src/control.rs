use clevis_rpc::{
    decode_response, encode_control, ControlEnvelope, RpcRequest, RpcResponse,
    CONTROL_PROTOCOL_VERSION, RPC_VERSION,
};
use serde_json::Value;
use std::env;
use std::fs;
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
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
}

impl ControlClient {
    pub fn new(socket: PathBuf, token_override: Option<String>) -> Self {
        Self {
            socket,
            token_override,
            next_id: AtomicU64::new(1),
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
        let mut token_file = self.socket.as_os_str().to_os_string();
        token_file.push(".token");
        fs::read_to_string(PathBuf::from(token_file))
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
        let request = RpcRequest {
            version: RPC_VERSION,
            id: self.next_id.fetch_add(1, Ordering::Relaxed),
            service: service.to_string(),
            method: method.to_string(),
            payload,
        };
        let envelope = ControlEnvelope {
            protocol: CONTROL_PROTOCOL_VERSION,
            token: self.token(),
            request,
        };
        let envelope_bytes = encode_control(&envelope).map_err(|error| error.to_string())?;
        let mut stream = UnixStream::connect(&self.socket)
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
        if response.id != envelope.request.id {
            return Err(format!(
                "control response id mismatch: expected {}, got {}",
                envelope.request.id, response.id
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
