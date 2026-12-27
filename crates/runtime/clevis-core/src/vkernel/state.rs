use clevis_kernel_api::{KernelDataOp, KernelDataRequest, VKernelId};
use std::sync::Arc;

use crate::kernel::{CallOrigin, KernelCallContext, KernelCore};
use crate::StateStore;

/// Logical state/config mapping shim for v-kernel plugins: every
/// `state_*`/`config` read/write from a v-kernel plugin is translated into a
/// kernel logical State/Config operation bound to this v-kernel and the
/// calling plugin id. The internal [`CallOrigin::LegacyState`] tag denotes
/// this state-store origin (not a HostApi v9 descriptor compatibility path).
pub(crate) struct KernelMappedStateStore {
    core: Arc<KernelCore>,
    vk_id: VKernelId,
}

impl KernelMappedStateStore {
    pub fn new(core: Arc<KernelCore>, vk_id: VKernelId) -> Self {
        Self { core, vk_id }
    }

    fn context(&self, caller_plugin_id: &str) -> KernelCallContext {
        KernelCallContext {
            vk_id: self.vk_id.clone(),
            caller_plugin_id: caller_plugin_id.to_string(),
            mount: None,
            origin: CallOrigin::LegacyState,
        }
    }

    fn execute(&self, caller_plugin_id: &str, op: KernelDataOp) -> Result<Option<Vec<u8>>, String> {
        let request = KernelDataRequest::new(self.core.next_request_id(), op);
        let response =
            self.core
                .execute_data_request_inner(&self.context(caller_plugin_id), request, None);
        if response.ok {
            Ok(response.payload)
        } else {
            let error = response.error.unwrap_or_else(|| {
                clevis_kernel_api::DataError::new(
                    clevis_kernel_api::DataErrorCode::Engine,
                    "kernel data operation failed",
                )
            });
            Err(format!("{}: {}", error.code.as_str(), error.message))
        }
    }

    fn error_code(error: &str) -> &str {
        error.split(':').next().unwrap_or("")
    }
}

fn parse_config_plugin(key: &[u8]) -> Option<&str> {
    key.strip_prefix(b"config\0")
        .and_then(|rest| std::str::from_utf8(rest).ok())
        .filter(|plugin| !plugin.is_empty())
}

fn parse_state_key<'a>(key: &'a [u8]) -> Option<(&'a str, &'a [u8])> {
    let rest = key.strip_prefix(b"state\0")?;
    let split = rest.iter().position(|byte| *byte == 0)?;
    let plugin = std::str::from_utf8(&rest[..split]).ok()?;
    if plugin.is_empty() {
        return None;
    }
    Some((plugin, &rest[split + 1..]))
}

impl StateStore for KernelMappedStateStore {
    fn get(&self, key: &[u8]) -> Result<Option<Vec<u8>>, String> {
        if let Some(plugin_id) = parse_config_plugin(key) {
            return match self.execute(plugin_id, KernelDataOp::ConfigGet) {
                Ok(payload) => Ok(payload),
                Err(error) if Self::error_code(&error) == "DATA_NOT_FOUND" => Ok(None),
                Err(error) => Err(error),
            };
        }
        if let Some((plugin_id, state_key)) = parse_state_key(key) {
            if state_key.is_empty() {
                return Err("DATA_VALIDATION: empty state key".into());
            }
            return match self.execute(
                plugin_id,
                KernelDataOp::StateGet {
                    key: state_key.to_vec(),
                },
            ) {
                Ok(payload) => Ok(payload),
                Err(error) if Self::error_code(&error) == "DATA_NOT_FOUND" => Ok(None),
                Err(error) => Err(error),
            };
        }
        Ok(None)
    }

    fn set(&self, key: &[u8], value: &[u8]) -> Result<(), String> {
        if let Some(plugin_id) = parse_config_plugin(key) {
            self.execute(
                plugin_id,
                KernelDataOp::ConfigSet {
                    value: value.to_vec(),
                },
            )
            .map(|_| ())
        } else if let Some((plugin_id, state_key)) = parse_state_key(key) {
            if state_key.is_empty() {
                return Err("DATA_VALIDATION: empty state key".into());
            }
            self.execute(
                plugin_id,
                KernelDataOp::StateSet {
                    key: state_key.to_vec(),
                    value: value.to_vec(),
                },
            )
            .map(|_| ())
        } else {
            Err("DATA_VALIDATION: unknown host state namespace".into())
        }
    }

    fn delete(&self, key: &[u8]) -> Result<bool, String> {
        if let Some(plugin_id) = parse_config_plugin(key) {
            let payload = self.execute(plugin_id, KernelDataOp::ConfigDelete)?;
            return Ok(payload
                .and_then(|bytes| bincode::deserialize::<bool>(&bytes).ok())
                .unwrap_or(false));
        }
        if let Some((plugin_id, state_key)) = parse_state_key(key) {
            if state_key.is_empty() {
                return Err("DATA_VALIDATION: empty state key".into());
            }
            let payload = self.execute(
                plugin_id,
                KernelDataOp::StateDelete {
                    key: state_key.to_vec(),
                },
            )?;
            return Ok(payload
                .and_then(|bytes| bincode::deserialize::<bool>(&bytes).ok())
                .unwrap_or(false));
        }
        Ok(false)
    }

    fn list_prefix(&self, prefix: &[u8]) -> Result<Vec<Vec<u8>>, String> {
        let Some(rest) = prefix.strip_prefix(b"state\0") else {
            return Ok(Vec::new());
        };
        let Some(split) = rest.iter().position(|byte| *byte == 0) else {
            return Ok(Vec::new());
        };
        let plugin_id = std::str::from_utf8(&rest[..split])
            .map_err(|_| "DATA_VALIDATION: invalid state plugin id".to_string())?;
        let logical_prefix = &rest[split + 1..];
        let payload = self.execute(
            plugin_id,
            KernelDataOp::StateList {
                prefix: logical_prefix.to_vec(),
            },
        )?;
        let keys: Vec<Vec<u8>> = payload
            .and_then(|bytes| bincode::deserialize(&bytes).ok())
            .unwrap_or_default();
        let mut full = Vec::with_capacity(keys.len());
        for key in keys {
            let mut entry = Vec::with_capacity(7 + plugin_id.len() + key.len());
            entry.extend_from_slice(b"state\0");
            entry.extend_from_slice(plugin_id.as_bytes());
            entry.push(0);
            entry.extend_from_slice(&key);
            full.push(entry);
        }
        Ok(full)
    }
}
