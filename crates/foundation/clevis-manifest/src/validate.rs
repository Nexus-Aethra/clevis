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
        if let Some(mount) = &self.plugin.mount {
            validate_path(mount, line)?;
            if mount.starts_with("/system") && mount != "/system" && !mount.starts_with("/system/")
            {
                return Err(ManifestError::Invalid {
                    line,
                    message: format!("invalid mount path: {mount}"),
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
        for service in &self.provides {
            validate_path(&service.path, line)?;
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
fn reject_control_characters(label: &str, value: &str, line: usize) -> Result<(), ManifestError> {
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
