use clevis_trust::{hex_encode, sha256_bytes};
use serde::{Deserialize, Serialize};
use std::io::Read;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::CoreError;

pub const CAPABILITY_TOKEN_VERSION: u32 = 1;
pub const DEFAULT_TOKEN_TTL_MS: u64 = 3_600_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BackendKind {
    Native,
    Process,
    Wasm,
}

impl BackendKind {
    pub fn parse(value: &str) -> Result<Self, CoreError> {
        match value.trim().to_ascii_lowercase().as_str() {
            "native" => Ok(Self::Native),
            "process" => Ok(Self::Process),
            "wasm" => Ok(Self::Wasm),
            other => Err(CoreError::Policy(format!("unknown backend: {other}"))),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Native => "native",
            Self::Process => "process",
            Self::Wasm => "wasm",
        }
    }

    pub fn runtime_supported(self) -> bool {
        matches!(self, Self::Native)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PluginBackendInfo {
    pub name: String,
    pub available: bool,
    pub capability_token: bool,
    pub isolation: String,
    pub description: String,
}

pub fn plugin_backends() -> Vec<PluginBackendInfo> {
    vec![
        PluginBackendInfo {
            name: "native".into(),
            available: true,
            capability_token: true,
            isolation: "none (trusted native code)".into(),
            description: "dlopen cdylib plugin with generation leases and best-effort unload".into(),
        },
        PluginBackendInfo {
            name: "process".into(),
            available: false,
            capability_token: true,
            isolation: "process-level (Stage 3 runtime pending)".into(),
            description: "Capability token issuance and policy validation exist; process isolation backend lands in Stage 3".into(),
        },
        PluginBackendInfo {
            name: "wasm".into(),
            available: false,
            capability_token: true,
            isolation: "wasm capability sandbox (Stage 3 runtime pending)".into(),
            description: "Capability token issuance and policy validation exist; Wasm runtime backend lands in Stage 3".into(),
        },
    ]
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CapabilityToken {
    pub version: u32,
    pub token_id: u64,
    pub plugin_id: String,
    pub generation_id: u64,
    pub backend: String,
    pub capabilities: u64,
    pub issued_at_ms: u64,
    pub expires_at_ms: u64,
    pub mac: String,
}

pub struct CapabilityAuthority {
    secret: [u8; 32],
    next_id: AtomicU64,
}

impl Default for CapabilityAuthority {
    fn default() -> Self {
        Self::new()
    }
}

impl CapabilityAuthority {
    pub fn new() -> Self {
        let mut secret = [0u8; 32];
        if let Ok(mut file) = std::fs::File::open("/dev/urandom") {
            let _ = file.read_exact(&mut secret);
        } else {
            let now = now_ms();
            let mixed = sha256_bytes(
                format!(
                    "{}-{}-{}",
                    std::process::id(),
                    now,
                    now ^ 0x9e3779b97f4a7c15
                )
                .as_bytes(),
            );
            secret.copy_from_slice(&mixed);
        }
        Self {
            secret,
            next_id: AtomicU64::new(1),
        }
    }

    pub fn from_secret(secret: [u8; 32]) -> Self {
        Self {
            secret,
            next_id: AtomicU64::new(1),
        }
    }

    pub fn issue(
        &self,
        plugin_id: &str,
        generation_id: u64,
        backend: BackendKind,
        capabilities: u64,
        ttl_ms: u64,
    ) -> CapabilityToken {
        let issued_at_ms = now_ms();
        let token_id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let expires_at_ms = issued_at_ms.saturating_add(ttl_ms);
        let mut token = CapabilityToken {
            version: CAPABILITY_TOKEN_VERSION,
            token_id,
            plugin_id: plugin_id.to_string(),
            generation_id,
            backend: backend.as_str().to_string(),
            capabilities,
            issued_at_ms,
            expires_at_ms,
            mac: String::new(),
        };
        token.mac = self.mac(&token);
        token
    }

    pub fn verify(
        &self,
        token: &CapabilityToken,
        plugin_id: &str,
        generation_id: u64,
        backend: BackendKind,
    ) -> Result<(), CoreError> {
        self.verify_at(token, plugin_id, generation_id, backend, now_ms())
    }

    pub fn verify_at(
        &self,
        token: &CapabilityToken,
        plugin_id: &str,
        generation_id: u64,
        backend: BackendKind,
        now_ms: u64,
    ) -> Result<(), CoreError> {
        if token.version != CAPABILITY_TOKEN_VERSION {
            return Err(CoreError::Policy(format!(
                "unsupported capability token version {}",
                token.version
            )));
        }
        if token.plugin_id != plugin_id
            || token.generation_id != generation_id
            || token.backend != backend.as_str()
        {
            return Err(CoreError::Policy(
                "capability token binding does not match generation".into(),
            ));
        }
        if now_ms > token.expires_at_ms {
            return Err(CoreError::Policy("capability token expired".into()));
        }
        let expected = self.mac(token);
        if !constant_time_eq(expected.as_bytes(), token.mac.as_bytes()) {
            return Err(CoreError::Policy("capability token MAC mismatch".into()));
        }
        Ok(())
    }

    fn mac(&self, token: &CapabilityToken) -> String {
        let mut input = Vec::new();
        input.extend_from_slice(&self.secret);
        input.extend_from_slice(&token.version.to_le_bytes());
        input.extend_from_slice(&token.token_id.to_le_bytes());
        input.extend_from_slice(&(token.plugin_id.len() as u64).to_le_bytes());
        input.extend_from_slice(token.plugin_id.as_bytes());
        input.extend_from_slice(&token.generation_id.to_le_bytes());
        input.extend_from_slice(&(token.backend.len() as u64).to_le_bytes());
        input.extend_from_slice(token.backend.as_bytes());
        input.extend_from_slice(&token.capabilities.to_le_bytes());
        input.extend_from_slice(&token.issued_at_ms.to_le_bytes());
        input.extend_from_slice(&token.expires_at_ms.to_le_bytes());
        hex_encode(&sha256_bytes(&input))
    }
}

fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut diff = 0u8;
    for (a, b) in left.iter().zip(right.iter()) {
        diff |= a ^ b;
    }
    diff == 0
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capability_tokens_bind_generation_backend_and_expiry() {
        let authority = CapabilityAuthority::from_secret([7u8; 32]);
        let token = authority.issue("plugin-a", 9, BackendKind::Native, 0b1011, 1000);
        authority
            .verify_at(
                &token,
                "plugin-a",
                9,
                BackendKind::Native,
                token.issued_at_ms + 10,
            )
            .unwrap();
        assert!(authority
            .verify_at(
                &token,
                "plugin-b",
                9,
                BackendKind::Native,
                token.issued_at_ms + 10
            )
            .unwrap_err()
            .to_string()
            .contains("binding"));
        assert!(authority
            .verify_at(
                &token,
                "plugin-a",
                10,
                BackendKind::Native,
                token.issued_at_ms + 10
            )
            .is_err());
        assert!(authority
            .verify_at(
                &token,
                "plugin-a",
                9,
                BackendKind::Process,
                token.issued_at_ms + 10
            )
            .is_err());
        assert!(authority
            .verify_at(
                &token,
                "plugin-a",
                9,
                BackendKind::Native,
                token.expires_at_ms + 1
            )
            .unwrap_err()
            .to_string()
            .contains("expired"));

        let mut tampered = token.clone();
        tampered.capabilities |= 1 << 20;
        assert!(authority
            .verify_at(
                &tampered,
                "plugin-a",
                9,
                BackendKind::Native,
                token.issued_at_ms + 10
            )
            .unwrap_err()
            .to_string()
            .contains("MAC"));
    }

    #[test]
    fn plugin_backend_matrix_reports_token_support() {
        let backends = plugin_backends();
        assert_eq!(backends.len(), 3);
        assert!(backends[0].available);
        assert!(backends[1].capability_token && !backends[1].available);
        assert!(backends[2].capability_token && !backends[2].available);
    }
}
