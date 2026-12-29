use super::syntax::*;
use super::*;

impl Manifest {
    pub fn validate(&self) -> Result<(), ManifestError> {
        let line = 1;
        if self.plugin.description.trim().is_empty() {
            return Err(ManifestError::Invalid {
                line,
                message: "plugin description is required".into(),
            });
        }
        reject_control_characters("plugin", &self.plugin.description, line)?;
        if self.plugin.id.trim().is_empty() {
            return Err(ManifestError::Invalid {
                line,
                message: "plugin id is empty".into(),
            });
        }
        if self.plugin.version.trim().is_empty() {
            return Err(ManifestError::Invalid {
                line,
                message: "plugin version is empty".into(),
            });
        }
        let mut required_services = HashSet::new();
        for requirement in &self.plugin.requires {
            requirement
                .validate()
                .map_err(|message| ManifestError::Invalid { line, message })?;
            if !required_services.insert(requirement.service_id.clone()) {
                return Err(ManifestError::Invalid {
                    line,
                    message: format!(
                        "duplicate requires kernel for service {}",
                        requirement.service_id
                    ),
                });
            }
        }
        if self.plugin.layer != Layer::VKernel && !self.plugin.requires.is_empty() {
            return Err(ManifestError::Invalid {
                line,
                message: "requires kernel is only valid for layer v-kernel plugins".into(),
            });
        }
        if self.plugin.state_schema == 0 {
            return Err(ManifestError::Invalid {
                line,
                message: "state schema must be >= 1".into(),
            });
        }
        if self.plugin.concurrency == 0 || self.plugin.concurrency > 256 {
            return Err(ManifestError::Invalid {
                line,
                message: "concurrency must be between 1 and 256".into(),
            });
        }
        if !matches!(self.plugin.backend.as_str(), "native" | "process" | "wasm") {
            return Err(ManifestError::Invalid {
                line,
                message: format!("unsupported backend: {}", self.plugin.backend),
            });
        }
        if !self.direct_provides.is_empty() || !self.direct_imports.is_empty() {
            if self.plugin.backend != "native" {
                return Err(ManifestError::Invalid {
                    line,
                    message: "direct declarations require backend native".into(),
                });
            }
            if self.plugin.layer != Layer::VKernel {
                return Err(ManifestError::Invalid {
                    line,
                    message: "direct declarations are restricted to layer v-kernel in v0".into(),
                });
            }
        }
        let mut direct_provides = HashSet::new();
        let mut direct_imports = HashSet::new();
        for spec in &self.direct_provides {
            validate_path(&spec.path, line)?;
            if !direct_provides.insert(spec.path.clone()) {
                return Err(ManifestError::Invalid {
                    line,
                    message: format!("duplicate direct provide: {}", spec.path),
                });
            }
            if spec.trust != DIRECT_TRUST_TRUSTED_NATIVE {
                return Err(ManifestError::Invalid {
                    line,
                    message: format!(
                        "direct provide {}: unsupported trust {} (expected trusted-native)",
                        spec.path, spec.trust
                    ),
                });
            }
            if spec.direct_abi_version == 0 {
                return Err(ManifestError::Invalid {
                    line,
                    message: format!("direct provide {}: ABI version must be >= 1", spec.path),
                });
            }
            if !is_identifier(&spec.symbol) {
                return Err(ManifestError::Invalid {
                    line,
                    message: format!(
                        "direct provide {}: invalid symbol {}",
                        spec.path, spec.symbol
                    ),
                });
            }
            let Some(regular) = self.provides.iter().find(|item| item.path == spec.path) else {
                return Err(ManifestError::Invalid {
                    line,
                    message: format!(
                        "direct provide {}: matching provide declaration is required",
                        spec.path
                    ),
                });
            };
            if regular.version != spec.api_version {
                return Err(ManifestError::Invalid {
                    line,
                    message: format!(
                        "direct provide {}: api version {} does not match provide version {}",
                        spec.path, spec.api_version, regular.version
                    ),
                });
            }
        }
        for spec in &self.direct_imports {
            validate_path(&spec.path, line)?;
            if spec.trust != DIRECT_TRUST_TRUSTED_NATIVE {
                return Err(ManifestError::Invalid {
                    line,
                    message: format!(
                        "direct import {}: unsupported trust {} (expected trusted-native)",
                        spec.path, spec.trust
                    ),
                });
            }
            if spec.direct_abi_version == 0 {
                return Err(ManifestError::Invalid {
                    line,
                    message: format!("direct import {}: ABI version must be >= 1", spec.path),
                });
            }
            if !direct_imports.insert((spec.path.clone(), spec.api_version)) {
                return Err(ManifestError::Invalid {
                    line,
                    message: format!(
                        "duplicate direct import: {} {}",
                        spec.path, spec.api_version
                    ),
                });
            }
            let Some(regular) = self.imports.iter().find(|item| item.path == spec.path) else {
                return Err(ManifestError::Invalid {
                    line,
                    message: format!(
                        "direct import {}: matching import declaration is required",
                        spec.path
                    ),
                });
            };
            if regular.version != spec.api_version {
                return Err(ManifestError::Invalid {
                    line,
                    message: format!(
                        "direct import {}: api version {} does not match import version {}",
                        spec.path, spec.api_version, regular.version
                    ),
                });
            }
            if regular.optional == spec.required {
                return Err(ManifestError::Invalid {
                    line,
                    message: format!(
                        "direct import {}: required flag must match import optional flag",
                        spec.path
                    ),
                });
            }
        }
        if let Some(mount) = &self.plugin.mount {
            validate_path(mount, line)?;
            if mount.starts_with("/system") && mount != "/system" && !mount.starts_with("/system/")
            {
                return Err(ManifestError::Invalid {
                    line,
                    message: format!("invalid mount path: {mount}"),
                });
            }
            if is_path_within("/initial", mount) || is_path_within("/close", mount) {
                return Err(ManifestError::Invalid {
                    line,
                    message: format!("mount path is reserved for lifecycle interfaces: {mount}"),
                });
            }
        }

        let mut type_names = HashSet::new();
        for spec in &self.types {
            validate_type_name(&spec.name, line)?;
            if !type_names.insert(spec.name.clone()) {
                return Err(ManifestError::Invalid {
                    line,
                    message: format!("duplicate struct: {}", spec.name),
                });
            }
        }

        let mut references: HashMap<String, Vec<String>> = HashMap::new();
        for spec in &self.types {
            let mut fields = HashSet::new();
            let mut refs = Vec::new();
            for field in &spec.fields {
                if !is_identifier(&field.name) {
                    return Err(ManifestError::Invalid {
                        line,
                        message: format!("invalid field name: {}.{}", spec.name, field.name),
                    });
                }
                if !fields.insert(field.name.clone()) {
                    return Err(ManifestError::Invalid {
                        line,
                        message: format!("duplicate field: {}.{}", spec.name, field.name),
                    });
                }
                let ty = TypeExpr::parse(&field.ty).map_err(|message| ManifestError::Invalid {
                    line,
                    message: format!("{}.{}: {message}", spec.name, field.name),
                })?;
                ty.named_refs(&mut refs);
            }
            for name in &refs {
                if !type_names.contains(name) {
                    return Err(ManifestError::Invalid {
                        line,
                        message: format!("unknown struct type: {name}"),
                    });
                }
            }
            references.insert(spec.name.clone(), refs);
        }
        detect_type_cycles(&references)?;

        let mut provided = HashSet::new();
        let initial_path = format!("/common/initial/{}", self.plugin.id);
        let close_path = format!("/common/close/{}", self.plugin.id);
        for service in &self.provides {
            validate_path(&service.path, line)?;
            let is_initial = service.path == initial_path;
            let is_close = service.path == close_path;
            if (is_initial || is_close)
                && (!self.direct_provides.is_empty() || !self.direct_imports.is_empty())
            {
                return Err(ManifestError::Invalid {
                    line,
                    message: "direct declarations cannot be combined with initial/close lifecycle interfaces in v0".into(),
                });
            }
            let is_lifecycle_candidate = is_path_within("/initial", &service.path)
                || is_path_within("/common/initial", &service.path);
            let is_close_candidate = is_path_within("/close", &service.path)
                || is_path_within("/common/close", &service.path);
            if is_lifecycle_candidate && !is_initial {
                return Err(ManifestError::Invalid {
                    line,
                    message: format!(
                        "initial interface must use {initial_path}, got {}",
                        service.path
                    ),
                });
            }
            if is_close_candidate && !is_close {
                return Err(ManifestError::Invalid {
                    line,
                    message: format!(
                        "close interface must use {close_path}, got {}",
                        service.path
                    ),
                });
            }
            if service.description.trim().is_empty() {
                return Err(ManifestError::Invalid {
                    line,
                    message: format!("provide {}: description is required", service.path),
                });
            }
            reject_control_characters(
                &format!("provide {}", service.path),
                &service.description,
                line,
            )?;
            if !provided.insert(service.path.clone()) {
                return Err(ManifestError::Invalid {
                    line,
                    message: format!("duplicate provide: {}", service.path),
                });
            }
            let mut methods = HashSet::new();
            for method in &service.methods {
                if method.name.trim().is_empty() {
                    return Err(ManifestError::Invalid {
                        line,
                        message: "method name is empty".into(),
                    });
                }
                if !is_identifier(&method.name) {
                    return Err(ManifestError::Invalid {
                        line,
                        message: format!("invalid method name: {}", method.name),
                    });
                }
                if !methods.insert(method.name.clone()) {
                    return Err(ManifestError::Invalid {
                        line,
                        message: format!("duplicate method: {}.{}", service.path, method.name),
                    });
                }
                validate_method_types(&service.path, method, &type_names, line)?;
            }
            if is_initial && service.methods.is_empty() {
                return Err(ManifestError::Invalid {
                    line,
                    message: "initial interface requires at least one method".into(),
                });
            }
            if is_initial {
                if let Some(method) = service
                    .methods
                    .iter()
                    .find(|method| method.name == "initial")
                {
                    if method.kind != MethodKind::Rpc
                        || method.input != "bytes"
                        || method.output != "bytes"
                    {
                        return Err(ManifestError::Invalid {
                            line,
                            message: "standard initial hook requires rpc initial(bytes) -> bytes"
                                .into(),
                        });
                    }
                }
            }
            if is_close {
                let Some(method) = service.methods.first() else {
                    return Err(ManifestError::Invalid {
                        line,
                        message: "close interface requires rpc close(bytes) -> bytes".into(),
                    });
                };
                if service.methods.len() != 1
                    || method.name != "close"
                    || method.kind != MethodKind::Rpc
                    || method.input != "bytes"
                    || method.output != "bytes"
                {
                    return Err(ManifestError::Invalid {
                        line,
                        message: "close interface requires exactly rpc close(bytes) -> bytes"
                            .into(),
                    });
                }
            }
        }
        for import in &self.imports {
            validate_path(&import.path, line)?;
            if import.description.trim().is_empty() {
                return Err(ManifestError::Invalid {
                    line,
                    message: format!("import {}: description is required", import.path),
                });
            }
            reject_control_characters(
                &format!("import {}", import.path),
                &import.description,
                line,
            )?;
            let mut methods = HashSet::new();
            for method in &import.method_specs {
                if !is_identifier(&method.name) {
                    return Err(ManifestError::Invalid {
                        line,
                        message: format!("invalid import method name: {}", method.name),
                    });
                }
                if !methods.insert(method.name.clone()) {
                    return Err(ManifestError::Invalid {
                        line,
                        message: format!(
                            "duplicate import method: {}.{}",
                            import.path, method.name
                        ),
                    });
                }
                validate_method_types(&import.path, method, &type_names, line)?;
            }
        }
        Ok(())
    }
}

/// Descriptions are embedded verbatim into generated code for several target
/// languages, so control characters would produce unbalanced literals.
pub(super) fn reject_control_characters(
    label: &str,
    value: &str,
    line: usize,
) -> Result<(), ManifestError> {
    // Descriptions are embedded with Rust debug escaping in every generated
    // language, and only ASCII escapes are valid there.
    if value
        .chars()
        .any(|ch| ch.escape_debug().to_string().starts_with("\\u{"))
    {
        return Err(ManifestError::Invalid {
            line,
            message: format!("{label}: description must not contain control characters"),
        });
    }
    Ok(())
}
