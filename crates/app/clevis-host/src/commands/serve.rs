use std::io::{Read, Write};
use std::os::unix::net::UnixListener;

use clevis_rpc::{decode_request, encode_response, RpcError, RpcResponse, RPC_VERSION};

use crate::apply;
use crate::config::HostConfig;
use crate::system::HostSystem;

pub fn serve(args: &[String]) -> Result<(), String> {
    let (config, leftover) = HostConfig::resolve(args)?;
    if !leftover.is_empty() {
        return Err(format!("unknown option: {}", leftover[0]));
    }
    let socket = config.control_socket.clone();
    let mut system = HostSystem::start(config)?;

    if socket.exists() {
        std::fs::remove_file(&socket).map_err(|e| e.to_string())?;
    }
    if let Some(parent) = socket.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
    }
    let listener = UnixListener::bind(&socket).map_err(|e| e.to_string())?;
    println!("control socket: {}", socket.display());
    println!("loaded services: {}", system.runtime.services().join(", "));

    for stream in listener.incoming() {
        let mut stream = stream.map_err(|e| e.to_string())?;
        let mut len_bytes = [0u8; 8];
        if stream.read_exact(&mut len_bytes).is_err() {
            continue;
        }
        let len = u64::from_be_bytes(len_bytes) as usize;
        let mut request_bytes = vec![0u8; len];
        if stream.read_exact(&mut request_bytes).is_err() {
            continue;
        }
        let response = match decode_request(&request_bytes) {
            Ok(request) => {
                let request_id = request.id;
                if request.service == "/system/host/apply" && request.method == "apply" {
                    match apply::apply_yaml(&mut system, &request.payload) {
                        Ok(result) => match serde_json::to_vec(&result) {
                            Ok(payload) => RpcResponse {
                                version: RPC_VERSION,
                                id: request_id,
                                ok: true,
                                payload,
                                error: None,
                            },
                            Err(error) => RpcResponse {
                                version: RPC_VERSION,
                                id: request_id,
                                ok: false,
                                payload: Vec::new(),
                                error: Some(RpcError::new("ENCODE", error.to_string())),
                            },
                        },
                        Err(error) => RpcResponse {
                            version: RPC_VERSION,
                            id: request_id,
                            ok: false,
                            payload: Vec::new(),
                            error: Some(RpcError::new("APPLY_ERROR", error)),
                        },
                    }
                } else {
                    let sync_request = request.clone();
                    match system.runtime.invoke("cli", request) {
                        Ok(response) => {
                            if response.ok {
                                if let Err(error) = system.sync_after_control_request(&sync_request)
                                {
                                    eprintln!("sync control plane failed: {error}");
                                }
                            }
                            response
                        }
                        Err(error) => RpcResponse {
                            version: RPC_VERSION,
                            id: request_id,
                            ok: false,
                            payload: Vec::new(),
                            error: Some(RpcError::new("CONTROL_ERROR", error.to_string())),
                        },
                    }
                }
            }
            Err(error) => RpcResponse {
                version: RPC_VERSION,
                id: 0,
                ok: false,
                payload: Vec::new(),
                error: Some(RpcError::new("DECODE", error.to_string())),
            },
        };
        let response_bytes = encode_response(&response).map_err(|e| e.to_string())?;
        let response_len = response_bytes.len() as u64;
        if stream.write_all(&response_len.to_be_bytes()).is_err()
            || stream.write_all(&response_bytes).is_err()
        {
            continue;
        }
    }
    Ok(())
}
