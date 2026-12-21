use super::schema::{validate_host_key, validate_namespace};
use super::{Result, Store};

impl Store {
    // ---- host state / config (KV) ----

    pub fn host_get(&self, key: &[u8]) -> Result<Option<Vec<u8>>> {
        validate_host_key(key)?;
        self.get_raw(key)
    }

    pub fn host_set(&self, key: &[u8], value: &[u8]) -> Result<bool> {
        validate_host_key(key)?;
        self.set_raw(key, value)?;
        Ok(true)
    }

    pub fn host_delete(&self, key: &[u8]) -> Result<bool> {
        validate_host_key(key)?;
        self.delete_raw(key)
    }

    pub fn host_list(&self, prefix: &[u8]) -> Result<Vec<Vec<u8>>> {
        if prefix.is_empty() {
            return Err(super::StoreError::Invalid(
                "host list prefix must not be empty".into(),
            ));
        }
        let keys = self.list_prefix(prefix)?;
        let mut out = Vec::new();
        for key in keys {
            if validate_host_key(&key).is_ok() {
                out.push(key);
            }
        }
        out.sort();
        Ok(out)
    }

    // ---- general raw KV ----

    fn kv_base(namespace: &str) -> Result<Vec<u8>> {
        validate_namespace(namespace)?;
        Ok(format!("kv/{namespace}/").into_bytes())
    }

    fn kv_key(namespace: &str, key: &[u8]) -> Result<Vec<u8>> {
        let mut full = Self::kv_base(namespace)?;
        full.extend_from_slice(key);
        Ok(full)
    }

    pub fn kv_get(&self, namespace: &str, key: &[u8]) -> Result<Option<Vec<u8>>> {
        self.get_raw(&Self::kv_key(namespace, key)?)
    }

    pub fn kv_set(&self, namespace: &str, key: &[u8], value: &[u8]) -> Result<bool> {
        self.set_raw(&Self::kv_key(namespace, key)?, value)?;
        Ok(true)
    }

    pub fn kv_delete(&self, namespace: &str, key: &[u8]) -> Result<bool> {
        self.delete_raw(&Self::kv_key(namespace, key)?)
    }

    pub fn kv_list(&self, namespace: &str, prefix: &[u8]) -> Result<Vec<Vec<u8>>> {
        let base = Self::kv_base(namespace)?;
        let mut full_prefix = base.clone();
        full_prefix.extend_from_slice(prefix);
        let keys = self.list_prefix(&full_prefix)?;
        let mut out = Vec::new();
        for key in keys {
            if key.len() >= base.len() {
                out.push(key[base.len()..].to_vec());
            }
        }
        out.sort();
        Ok(out)
    }
}
