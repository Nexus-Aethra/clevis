use crate::*;

pub(crate) fn extract_global_token(mut args: Vec<String>) -> Result<Vec<String>, String> {
    let mut output = Vec::new();
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--token" => {
                index += 1;
                let token = args.get(index).ok_or("--token requires a value")?.clone();
                let _ = TOKEN_OVERRIDE.set(token);
            }
            "--token-file" => {
                index += 1;
                let path = args.get(index).ok_or("--token-file requires a path")?;
                let token = std::fs::read_to_string(path)
                    .map_err(|e| format!("read token file {path}: {e}"))?
                    .trim()
                    .to_string();
                let _ = TOKEN_OVERRIDE.set(token);
            }
            _ => output.push(args[index].clone()),
        }
        index += 1;
    }
    args.clear();
    Ok(output)
}

pub(crate) fn default_control_socket() -> PathBuf {
    clevis_platform::paths::default_cli_control_socket()
}

pub(crate) fn resolve_token(socket: &Path) -> String {
    if let Some(token) = TOKEN_OVERRIDE.get() {
        return token.clone();
    }
    if let Ok(token) = env::var("CLEVIS_CONTROL_TOKEN") {
        if !token.trim().is_empty() {
            return token.trim().to_string();
        }
    }
    if let Ok(token) = std::fs::read_to_string(clevis_platform::ipc::token_path(socket)) {
        return token.trim().to_string();
    }
    String::new()
}

fn exchange_control(socket: &Path, envelope_bytes: Vec<u8>) -> Result<RpcResponse, String> {
    let mut stream = clevis_platform::ipc::ControlStream::connect(socket)
        .map_err(|e| format!("connect control endpoint {}: {e}", socket.display()))?;
    stream
        .set_read_timeout(Some(Duration::from_secs(30)))
        .map_err(|e| e.to_string())?;
    stream
        .set_write_timeout(Some(Duration::from_secs(5)))
        .map_err(|e| e.to_string())?;
    stream
        .write_all(&(envelope_bytes.len() as u64).to_be_bytes())
        .map_err(|e| e.to_string())?;
    stream
        .write_all(&envelope_bytes)
        .map_err(|e| e.to_string())?;
    let mut len_bytes = [0u8; 8];
    stream
        .read_exact(&mut len_bytes)
        .map_err(|e| e.to_string())?;
    let len = u64::from_be_bytes(len_bytes);
    if len == 0 || len > MAX_FRAME_BYTES {
        return Err("invalid control response length".into());
    }
    let mut response_bytes = vec![0u8; len as usize];
    stream
        .read_exact(&mut response_bytes)
        .map_err(|e| e.to_string())?;
    decode_response(&response_bytes).map_err(|e| e.to_string())
}

pub(crate) fn control_request(
    socket: &Path,
    service: &str,
    method: &str,
    payload: Vec<u8>,
) -> Result<RpcResponse, String> {
    let request = RpcRequest {
        version: RPC_VERSION,
        id: 1,
        service: service.into(),
        method: method.into(),
        payload,
    };
    let envelope = ControlEnvelope {
        protocol: CONTROL_PROTOCOL_VERSION,
        token: resolve_token(socket),
        request,
    };
    let envelope_bytes = encode_control(&envelope).map_err(|e| e.to_string())?;
    let response = exchange_control(socket, envelope_bytes)?;
    if response.id != envelope.request.id {
        return Err(format!(
            "response id mismatch: expected {}, got {}",
            envelope.request.id, response.id
        ));
    }
    Ok(response)
}

/// Sends a v2 control envelope (single socket compatible with v1). An optional
/// logical v-kernel selects the target for plugin routes/call; kernel-level
/// control methods ignore it unless their payload/selection uses it.
pub(crate) fn control_request_v2(
    socket: &Path,
    vkernel: Option<&str>,
    service: &str,
    method: &str,
    payload: Vec<u8>,
) -> Result<RpcResponse, String> {
    let request = RpcRequest {
        version: RPC_VERSION,
        id: 1,
        service: service.into(),
        method: method.into(),
        payload,
    };
    let envelope = clevis_rpc::ControlEnvelopeV2 {
        protocol: clevis_rpc::CONTROL_PROTOCOL_VERSION_V2,
        token: resolve_token(socket),
        vkernel: vkernel.map(str::to_string),
        request,
    };
    let envelope_bytes = clevis_rpc::encode_control_v2(&envelope).map_err(|e| e.to_string())?;
    let response = exchange_control(socket, envelope_bytes)?;
    if response.id != envelope.request.id {
        return Err(format!(
            "response id mismatch: expected {}, got {}",
            envelope.request.id, response.id
        ));
    }
    Ok(response)
}

pub(crate) fn control_raw_v2(
    socket: &Path,
    vkernel: Option<&str>,
    method: &str,
    payload: &serde_json::Value,
) -> Result<String, String> {
    let bytes = serde_json::to_vec(payload).map_err(|e| e.to_string())?;
    let response = control_request_v2(socket, vkernel, "/system/host/control", method, bytes)?;
    if !response.ok {
        return Err(response
            .error
            .map(|error| format!("{}: {}", error.code, error.message))
            .unwrap_or_else(|| "control request failed".into()));
    }
    Ok(String::from_utf8_lossy(&response.payload).into_owned())
}

pub(crate) fn control_raw(
    socket: &Path,
    method: &str,
    payload: &serde_json::Value,
) -> Result<String, String> {
    let bytes = serde_json::to_vec(payload).map_err(|e| e.to_string())?;
    let response = control_request(socket, "/system/host/control", method, bytes)?;
    if !response.ok {
        return Err(response
            .error
            .map(|error| format!("{}: {}", error.code, error.message))
            .unwrap_or_else(|| "control request failed".into()));
    }
    Ok(String::from_utf8_lossy(&response.payload).into_owned())
}

pub(crate) fn print_response(response: RpcResponse) -> Result<(), String> {
    if !response.ok {
        return Err(response
            .error
            .map(|e| format!("{}: {}", e.code, e.message))
            .unwrap_or_else(|| "command failed".into()));
    }
    println!("{}", String::from_utf8_lossy(&response.payload));
    Ok(())
}

pub(crate) fn _unused_encodings(_: &[u8]) {
    let _ = (encode_request, hex_encode);
}
