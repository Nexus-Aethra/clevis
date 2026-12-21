use clevis_manifest::Manifest;
use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs;
use std::io::Read;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum TrustError {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("invalid key: {0}")]
    InvalidKey(String),
    #[error("invalid signature: {0}")]
    InvalidSignature(String),
    #[error("signature required for plugin {0}")]
    SignatureRequired(String),
    #[error("untrusted signer for plugin {0}")]
    UntrustedSigner(String),
    #[error("invalid signature for plugin {0}: {1}")]
    BadSignature(String, String),
}

pub fn sha256_bytes(data: &[u8]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(data);
    let digest = hasher.finalize();
    let mut out = [0u8; 32];
    out.copy_from_slice(&digest);
    out
}

pub fn sha256_file(path: &Path) -> Result<[u8; 32], TrustError> {
    let bytes = fs::read(path)?;
    Ok(sha256_bytes(&bytes))
}

pub fn artifact_hash_hex(path: &Path) -> Result<String, TrustError> {
    Ok(hex_encode(&sha256_file(path)?))
}

pub fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

pub fn hex_decode(text: &str) -> Result<Vec<u8>, TrustError> {
    let clean: String = text.chars().filter(|ch| !ch.is_whitespace()).collect();
    if clean.len() % 2 != 0 {
        return Err(TrustError::InvalidKey("odd hex length".into()));
    }
    let mut out = Vec::with_capacity(clean.len() / 2);
    let bytes = clean.as_bytes();
    for chunk in bytes.chunks(2) {
        let high =
            from_hex(chunk[0]).ok_or_else(|| TrustError::InvalidKey("invalid hex digit".into()))?;
        let low =
            from_hex(chunk[1]).ok_or_else(|| TrustError::InvalidKey("invalid hex digit".into()))?;
        out.push((high << 4) | low);
    }
    Ok(out)
}

fn from_hex(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

#[derive(Debug, Clone)]
pub struct SecretKey {
    inner: SigningKey,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublicKey {
    inner: VerifyingKey,
}

impl PublicKey {
    pub fn from_bytes(bytes: [u8; 32]) -> Result<Self, TrustError> {
        let inner = VerifyingKey::from_bytes(&bytes)
            .map_err(|error| TrustError::InvalidKey(error.to_string()))?;
        Ok(Self { inner })
    }

    pub fn from_hex(text: &str) -> Result<Self, TrustError> {
        let bytes = hex_decode(text)?;
        let array: [u8; 32] = bytes
            .try_into()
            .map_err(|_| TrustError::InvalidKey("public key must be 32 bytes".into()))?;
        Self::from_bytes(array)
    }

    pub fn to_bytes(&self) -> [u8; 32] {
        self.inner.to_bytes()
    }

    pub fn to_hex(&self) -> String {
        hex_encode(&self.to_bytes())
    }

    pub fn fingerprint(&self) -> String {
        let digest = sha256_bytes(&self.to_bytes());
        hex_encode(&digest[..8])
    }

    pub fn verify(&self, message: &[u8], signature: &[u8]) -> Result<(), TrustError> {
        let signature = signature_bytes(signature)?;
        self.inner
            .verify(message, &signature)
            .map_err(|error| TrustError::InvalidSignature(error.to_string()))
    }

    pub fn load_file(path: &Path) -> Result<Self, TrustError> {
        let text = fs::read_to_string(path)?;
        let trimmed = text.trim();
        if trimmed.starts_with('{') {
            #[derive(Deserialize)]
            struct KeyDoc {
                scheme: Option<String>,
                public_key: Option<String>,
                secret_key: Option<String>,
            }
            let doc: KeyDoc = serde_json::from_str(trimmed)?;
            if let Some(scheme) = doc.scheme {
                if scheme != "ed25519" {
                    return Err(TrustError::InvalidKey(format!(
                        "unsupported scheme: {scheme}"
                    )));
                }
            }
            if let Some(public) = doc.public_key {
                return Self::from_hex(&public);
            }
            if let Some(secret) = doc.secret_key {
                return SecretKey::from_hex(&secret).map(|key| key.public_key());
            }
            return Err(TrustError::InvalidKey(
                "key document has no public_key".into(),
            ));
        }
        Self::from_hex(trimmed)
    }

    pub fn load_dir(dir: &Path) -> Result<Vec<Self>, TrustError> {
        let mut paths: Vec<PathBuf> = fs::read_dir(dir)?
            .filter_map(|entry| entry.ok().map(|entry| entry.path()))
            .filter(|path| path.is_file())
            .collect();
        paths.sort();
        let mut keys = Vec::new();
        for path in paths {
            let name = path
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("");
            if name.ends_with(".token") || name.ends_with(".sig") {
                continue;
            }
            keys.push(Self::load_file(&path)?);
        }
        Ok(keys)
    }
}

impl SecretKey {
    pub fn generate() -> Result<Self, TrustError> {
        let mut seed = [0u8; 32];
        let mut file = fs::File::open("/dev/urandom")?;
        file.read_exact(&mut seed)?;
        Ok(Self {
            inner: SigningKey::from_bytes(&seed),
        })
    }

    pub fn from_hex(text: &str) -> Result<Self, TrustError> {
        let bytes = hex_decode(text)?;
        let array: [u8; 32] = bytes
            .try_into()
            .map_err(|_| TrustError::InvalidKey("secret key must be 32 bytes".into()))?;
        Ok(Self {
            inner: SigningKey::from_bytes(&array),
        })
    }

    pub fn load_file(path: &Path) -> Result<Self, TrustError> {
        let text = fs::read_to_string(path)?;
        let trimmed = text.trim();
        if trimmed.starts_with('{') {
            #[derive(Deserialize)]
            struct KeyDoc {
                scheme: Option<String>,
                secret_key: Option<String>,
            }
            let doc: KeyDoc = serde_json::from_str(trimmed)?;
            if let Some(scheme) = doc.scheme {
                if scheme != "ed25519" {
                    return Err(TrustError::InvalidKey(format!(
                        "unsupported scheme: {scheme}"
                    )));
                }
            }
            let secret = doc
                .secret_key
                .ok_or_else(|| TrustError::InvalidKey("missing secret_key".into()))?;
            return Self::from_hex(&secret);
        }
        Self::from_hex(trimmed)
    }

    pub fn save_file(&self, path: &Path) -> Result<(), TrustError> {
        #[derive(Serialize)]
        struct KeyDoc<'a> {
            scheme: &'a str,
            secret_key: String,
        }
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)?;
            }
        }
        let doc = KeyDoc {
            scheme: "ed25519",
            secret_key: hex_encode(&self.inner.to_bytes()),
        };
        fs::write(path, serde_json::to_vec_pretty(&doc)?)?;
        let mut perms = fs::metadata(path)?.permissions();
        perms.set_mode(0o600);
        fs::set_permissions(path, perms)?;
        Ok(())
    }

    pub fn public_key(&self) -> PublicKey {
        PublicKey {
            inner: self.inner.verifying_key(),
        }
    }

    pub fn sign(&self, message: &[u8]) -> [u8; 64] {
        self.inner.sign(message).to_bytes()
    }
}

fn signature_bytes(input: &[u8]) -> Result<Signature, TrustError> {
    let raw: Vec<u8> =
        if input.len() == 64 {
            input.to_vec()
        } else {
            hex_decode(std::str::from_utf8(input).map_err(|_| {
                TrustError::InvalidSignature("signature file is not UTF-8 hex".into())
            })?)?
        };
    let array: [u8; 64] = raw
        .try_into()
        .map_err(|_| TrustError::InvalidSignature("signature must be 64 bytes".into()))?;
    Ok(Signature::from_bytes(&array))
}

pub fn write_signature(path: &Path, signature: &[u8; 64]) -> Result<(), TrustError> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    fs::write(path, format!("{}\n", hex_encode(signature)))?;
    Ok(())
}

pub fn signature_path(library: &Path) -> PathBuf {
    let mut os = library.as_os_str().to_os_string();
    os.push(".sig");
    PathBuf::from(os)
}

pub fn sign_library(
    library: &Path,
    key: &SecretKey,
    output: Option<&Path>,
) -> Result<PathBuf, TrustError> {
    let bytes = fs::read(library)?;
    let signature = key.sign(&bytes);
    let path = output
        .map(PathBuf::from)
        .unwrap_or_else(|| signature_path(library));
    write_signature(&path, &signature)?;
    Ok(path)
}

fn signature_candidates(library: &Path) -> Vec<PathBuf> {
    let mut candidates = vec![signature_path(library)];
    if let Ok(canonical) = fs::canonicalize(library) {
        let sig = signature_path(&canonical);
        if !candidates.contains(&sig) {
            candidates.push(sig);
        }
    }
    candidates
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrustMode {
    Permissive,
    Strict,
}

impl TrustMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Permissive => "permissive",
            Self::Strict => "strict",
        }
    }

    pub fn parse(value: &str) -> Result<Self, String> {
        match value.trim() {
            "permissive" => Ok(Self::Permissive),
            "strict" => Ok(Self::Strict),
            other => Err(format!(
                "invalid trust_policy: {other} (expected permissive or strict)"
            )),
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct TrustStore {
    pub keys: Vec<PublicKey>,
}

impl TrustStore {
    pub fn load_path(path: &Path) -> Result<Self, TrustError> {
        if path.is_dir() {
            Ok(Self {
                keys: PublicKey::load_dir(path)?,
            })
        } else {
            Ok(Self {
                keys: vec![PublicKey::load_file(path)?],
            })
        }
    }

    pub fn add(&mut self, key: PublicKey) {
        if !self.keys.contains(&key) {
            self.keys.push(key);
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrustReport {
    pub signed: bool,
    pub verified: bool,
    pub signer: Option<String>,
    pub artifact_hash: String,
    pub interface_hash: String,
}

pub fn verify_library(
    library: &Path,
    manifest: &Manifest,
    store: &TrustStore,
    mode: TrustMode,
    is_system: bool,
) -> Result<TrustReport, TrustError> {
    let bytes = fs::read(library)?;
    let artifact_hash = hex_encode(&sha256_bytes(&bytes));
    let interface_hash = format!("{:016x}", manifest.interface_hash());
    let sig_path = signature_candidates(library)
        .into_iter()
        .find(|path| path.exists());
    let Some(sig_path) = sig_path else {
        if mode == TrustMode::Strict && !is_system {
            return Err(TrustError::SignatureRequired(manifest.plugin.id.clone()));
        }
        return Ok(TrustReport {
            signed: false,
            verified: false,
            signer: None,
            artifact_hash,
            interface_hash,
        });
    };
    let sig_bytes = fs::read(&sig_path)?;
    let signature = signature_bytes(&sig_bytes)?;
    for key in &store.keys {
        if key.inner.verify(&bytes, &signature).is_ok() {
            return Ok(TrustReport {
                signed: true,
                verified: true,
                signer: Some(key.fingerprint()),
                artifact_hash,
                interface_hash,
            });
        }
    }
    if store.keys.is_empty() {
        return Err(TrustError::UntrustedSigner(manifest.plugin.id.clone()));
    }
    Err(TrustError::BadSignature(
        manifest.plugin.id.clone(),
        format!("no trusted key matches {}", sig_path.display()),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use clevis_manifest::Manifest;

    fn manifest() -> Manifest {
        Manifest::parse(
            "plugin demo 1.0.0\ndescription Test plugin\nmount /demo\nprovide /demo 1 {\n  description Test provide\n  rpc ping(bytes) -> bytes\n}\n",
        )
        .unwrap()
    }

    #[test]
    fn hex_roundtrip_and_hash() {
        let bytes = [0u8, 1, 15, 16, 255];
        assert_eq!(hex_encode(&bytes), "00010f10ff");
        assert_eq!(hex_decode("00010f10ff").unwrap(), bytes);
        assert_eq!(sha256_bytes(b"abc").len(), 32);
        assert_eq!(
            hex_encode(&sha256_bytes(b"abc")),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn sign_verify_and_policy() {
        let dir = std::env::temp_dir().join(format!("clevis-trust-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let library = dir.join("libdemo.so");
        fs::write(&library, b"plugin-binary").unwrap();
        let key = SecretKey::generate().unwrap();
        let key_path = dir.join("demo.key");
        key.save_file(&key_path).unwrap();
        let loaded = SecretKey::load_file(&key_path).unwrap();
        let sig_path = sign_library(&library, &loaded, None).unwrap();
        assert!(sig_path.exists());

        let mut store = TrustStore::default();
        store.add(loaded.public_key());
        let report =
            verify_library(&library, &manifest(), &store, TrustMode::Strict, false).unwrap();
        assert!(report.verified);
        assert_eq!(
            report.interface_hash,
            format!("{:016x}", manifest().interface_hash())
        );

        let empty = TrustStore::default();
        let error =
            verify_library(&library, &manifest(), &empty, TrustMode::Strict, false).unwrap_err();
        assert!(error.to_string().contains("untrusted signer"));

        fs::write(&library, b"tampered").unwrap();
        let error =
            verify_library(&library, &manifest(), &store, TrustMode::Strict, false).unwrap_err();
        assert!(error.to_string().contains("invalid signature"));

        let unsigned = dir.join("libunsigned.so");
        fs::write(&unsigned, b"unsigned").unwrap();
        let error =
            verify_library(&unsigned, &manifest(), &store, TrustMode::Strict, false).unwrap_err();
        assert!(error.to_string().contains("signature required"));
        assert!(
            verify_library(&unsigned, &manifest(), &store, TrustMode::Permissive, false)
                .unwrap()
                .signed
                == false
        );
        assert!(
            verify_library(&unsigned, &manifest(), &store, TrustMode::Strict, true)
                .unwrap()
                .signed
                == false
        );
        let _ = fs::remove_dir_all(&dir);
    }
}
