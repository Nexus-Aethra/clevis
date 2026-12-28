use super::hash::{hash_method, Fnv64};
use super::path::*;
use super::*;

impl Manifest {
    pub fn service_paths(&self) -> Vec<String> {
        self.provides.iter().map(|item| item.path.clone()).collect()
    }

    /// Maps provided interfaces through the effective mount. Interfaces under
    /// the declared mount are relocated; explicit absolute system interfaces
    /// stay at their declared path.
    pub fn effective_services(&self, mount_override: Option<&str>) -> Vec<EffectiveService> {
        let declared = self.plugin.mount.as_deref();
        let effective_mount = mount_override.or(declared);
        self.provides
            .iter()
            .map(|provide| EffectiveService {
                logical_path: provide.path.clone(),
                effective_path: effective_service_path(declared, effective_mount, &provide.path),
                version: provide.version,
                methods: provide.methods.clone(),
            })
            .collect()
    }

    pub fn interface_hash(&self) -> u64 {
        let mut hash = Fnv64::new();
        hash.field(self.plugin.id.as_bytes());
        for ty in &self.types {
            hash.field(b"struct");
            hash.field(ty.name.as_bytes());
            for field in &ty.fields {
                hash.field(field.name.as_bytes());
                hash.field(field.ty.as_bytes());
            }
        }
        for provide in &self.provides {
            hash.field(b"provide");
            hash.field(provide.path.as_bytes());
            hash.field(&provide.version.to_le_bytes());
            for method in &provide.methods {
                hash_method(&mut hash, method);
            }
        }
        for import in &self.imports {
            hash.field(b"import");
            hash.field(import.path.as_bytes());
            hash.field(&import.version.to_le_bytes());
            hash.field(&[u8::from(import.optional)]);
            for method in &import.method_specs {
                hash_method(&mut hash, method);
            }
        }
        for direct in &self.direct_provides {
            hash.field(b"direct-provide");
            hash.field(direct.path.as_bytes());
            hash.field(&direct.api_version.to_le_bytes());
            hash.field(&direct.direct_abi_version.to_le_bytes());
            hash.field(direct.trust.as_bytes());
            hash.field(direct.symbol.as_bytes());
        }
        for direct in &self.direct_imports {
            hash.field(b"direct-import");
            hash.field(direct.path.as_bytes());
            hash.field(&direct.api_version.to_le_bytes());
            hash.field(&direct.direct_abi_version.to_le_bytes());
            hash.field(direct.trust.as_bytes());
            hash.field(&[u8::from(direct.required)]);
        }
        hash.finish()
    }
}
