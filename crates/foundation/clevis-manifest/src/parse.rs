use super::path::Section;
use super::syntax::*;
use super::*;

impl Manifest {
    pub fn load(path: impl AsRef<Path>) -> Result<Self, ManifestError> {
        let bytes = std::fs::read(path)?;
        let text = std::str::from_utf8(&bytes).map_err(|e| ManifestError::Invalid {
            line: 1,
            message: format!("manifest is not UTF-8: {e}"),
        })?;
        Self::parse(text.strip_prefix('\u{feff}').unwrap_or(text))
    }

    pub fn load_dir(dir: impl AsRef<Path>) -> Result<Self, ManifestError> {
        Self::load(dir.as_ref().join("plugin.clevis"))
    }

    pub fn parse(text: &str) -> Result<Self, ManifestError> {
        let text = text.strip_prefix('\u{feff}').unwrap_or(text);
        let mut manifest = Manifest {
            plugin: PluginMeta {
                id: String::new(),
                version: String::new(),
                description: String::new(),
                mount: None,
                layer: Layer::VKernel,
                requires: Vec::new(),
                state_schema: 1,
                priority: 0,
                concurrency: 1,
                backend: "native".into(),
                build_backend: None,
                artifact: None,
            },
            types: Vec::new(),
            imports: Vec::new(),
            provides: Vec::new(),
            direct_provides: Vec::new(),
            direct_imports: Vec::new(),
        };
        let mut section: Option<Section> = None;
        let mut state_declared = false;
        let mut plugin_declared = false;
        let mut layer_declared = false;

        for (index, raw) in text.lines().enumerate() {
            let line_no = index + 1;
            let line = raw.split('#').next().unwrap_or("").trim();
            if line.is_empty() {
                continue;
            }
            if line == "}" {
                if section.is_none() {
                    return Err(ManifestError::Invalid {
                        line: line_no,
                        message: "unexpected }".into(),
                    });
                }
                section = None;
                continue;
            }

            if section.is_none() {
                if let Some(rest) = description_rest(line) {
                    if !manifest.plugin.description.is_empty() {
                        return Err(ManifestError::Invalid {
                            line: line_no,
                            message: "duplicate plugin description".into(),
                        });
                    }
                    manifest.plugin.description = parse_description_value(rest, line_no)?;
                    continue;
                }
                let parts: Vec<&str> = line.split_whitespace().collect();
                match parts.as_slice() {
                    [keyword, id, version] if *keyword == "plugin" => {
                        if plugin_declared {
                            return Err(ManifestError::Invalid {
                                line: line_no,
                                message: "duplicate plugin declaration".into(),
                            });
                        }
                        validate_plugin_id(id, line_no)?;
                        if version.trim().is_empty() {
                            return Err(ManifestError::Invalid {
                                line: line_no,
                                message: "plugin version is empty".into(),
                            });
                        }
                        manifest.plugin.id = (*id).into();
                        manifest.plugin.version = (*version).into();
                        plugin_declared = true;
                    }
                    [keyword, value] if *keyword == "layer" => {
                        if layer_declared {
                            return Err(ManifestError::Invalid {
                                line: line_no,
                                message: "duplicate layer directive".into(),
                            });
                        }
                        let parsed = Layer::parse(value).ok_or_else(|| ManifestError::Invalid {
                            line: line_no,
                            message: format!(
                                "unsupported layer value {value:?}; expected kernel-public, kernel-internal or v-kernel"
                            ),
                        })?;
                        manifest.plugin.layer = parsed;
                        layer_declared = true;
                    }
                    [keyword, ..] if *keyword == "layer" => {
                        return Err(ManifestError::Invalid {
                            line: line_no,
                            message: "layer requires exactly one value: kernel-public, kernel-internal or v-kernel".into(),
                        });
                    }
                    [keyword, rest @ ..] if *keyword == "requires" => {
                        if rest.len() != 3 || rest[0] != "kernel" {
                            return Err(ManifestError::Invalid {
                                line: line_no,
                                message: "requires syntax is `requires kernel <service_id> <api_version>`".into(),
                            });
                        }
                        let api_version: u32 =
                            rest[2].parse().map_err(|_| ManifestError::Invalid {
                                line: line_no,
                                message: format!("invalid kernel API version {:?}", rest[2]),
                            })?;
                        let requirement =
                            Requirement::new(rest[1], api_version).map_err(|message| {
                                ManifestError::Invalid {
                                    line: line_no,
                                    message,
                                }
                            })?;
                        if manifest
                            .plugin
                            .requires
                            .iter()
                            .any(|item| item.service_id == requirement.service_id)
                        {
                            return Err(ManifestError::Invalid {
                                line: line_no,
                                message: format!(
                                    "duplicate requires kernel for service {}",
                                    requirement.service_id
                                ),
                            });
                        }
                        manifest.plugin.requires.push(requirement);
                    }
                    [keyword, rest @ ..] if *keyword == "direct" => match rest {
                        ["provide", path, version, "abi", abi, "trust", trust, "symbol", symbol] => {
                            validate_path(path, line_no)?;
                            let api_version = parse_version(version, line_no)?;
                            let direct_abi_version = parse_version(abi, line_no)?;
                            if direct_abi_version == 0 {
                                return Err(ManifestError::Invalid {
                                    line: line_no,
                                    message: "direct ABI version must be >= 1".into(),
                                });
                            }
                            if !is_identifier(symbol) {
                                return Err(ManifestError::Invalid {
                                    line: line_no,
                                    message: format!("invalid direct symbol: {symbol}"),
                                });
                            }
                            if manifest
                                .direct_provides
                                .iter()
                                .any(|item| item.path == *path)
                            {
                                return Err(ManifestError::Invalid {
                                    line: line_no,
                                    message: format!("duplicate direct provide: {path}"),
                                });
                            }
                            manifest.direct_provides.push(DirectProvideSpec {
                                path: (*path).into(),
                                api_version,
                                direct_abi_version,
                                trust: (*trust).into(),
                                symbol: (*symbol).into(),
                            });
                        }
                        ["import", path, version, "abi", abi, "trust", trust, mode]
                            if matches!(*mode, "required" | "optional") =>
                        {
                            validate_path(path, line_no)?;
                            let api_version = parse_version(version, line_no)?;
                            let direct_abi_version = parse_version(abi, line_no)?;
                            if direct_abi_version == 0 {
                                return Err(ManifestError::Invalid {
                                    line: line_no,
                                    message: "direct ABI version must be >= 1".into(),
                                });
                            }
                            if manifest
                                .direct_imports
                                .iter()
                                .any(|item| item.path == *path)
                            {
                                return Err(ManifestError::Invalid {
                                    line: line_no,
                                    message: format!("duplicate direct import: {path}"),
                                });
                            }
                            manifest.direct_imports.push(DirectImportSpec {
                                path: (*path).into(),
                                api_version,
                                direct_abi_version,
                                trust: (*trust).into(),
                                required: *mode == "required",
                            });
                        }
                        _ => {
                            return Err(ManifestError::Invalid {
                                    line: line_no,
                                    message: "direct syntax is either `direct provide <path> <api> abi <abi> trust trusted-native symbol <symbol>` or `direct import <path> <api> abi <abi> trust trusted-native required|optional`".into(),
                                });
                        }
                    },
                    [keyword, path] if *keyword == "mount" => {
                        if manifest.plugin.mount.is_some() {
                            return Err(ManifestError::Invalid {
                                line: line_no,
                                message: "duplicate mount declaration".into(),
                            });
                        }
                        validate_path(path, line_no)?;
                        manifest.plugin.mount = Some((*path).into());
                    }
                    [keyword, version] if *keyword == "state" => {
                        if state_declared {
                            return Err(ManifestError::Invalid {
                                line: line_no,
                                message: "duplicate state schema declaration".into(),
                            });
                        }
                        let parsed = parse_version(version, line_no)?;
                        if parsed == 0 {
                            return Err(ManifestError::Invalid {
                                line: line_no,
                                message: "state schema must be >= 1".into(),
                            });
                        }
                        manifest.plugin.state_schema = parsed;
                        state_declared = true;
                    }
                    [keyword, value] if *keyword == "priority" => {
                        manifest.plugin.priority =
                            value.parse().map_err(|_| ManifestError::Invalid {
                                line: line_no,
                                message: format!("invalid priority: {value}"),
                            })?;
                    }
                    [keyword, value] if *keyword == "concurrency" => {
                        let parsed: usize = value.parse().map_err(|_| ManifestError::Invalid {
                            line: line_no,
                            message: format!("invalid concurrency: {value}"),
                        })?;
                        if parsed == 0 || parsed > 256 {
                            return Err(ManifestError::Invalid {
                                line: line_no,
                                message: "concurrency must be between 1 and 256".into(),
                            });
                        }
                        manifest.plugin.concurrency = parsed;
                    }
                    [keyword, value] if *keyword == "backend" => {
                        if !matches!(*value, "native" | "process" | "wasm") {
                            return Err(ManifestError::Invalid {
                                line: line_no,
                                message: format!("unsupported backend: {value}"),
                            });
                        }
                        manifest.plugin.backend = (*value).into();
                    }
                    [keyword, value] if *keyword == "build" => {
                        if !matches!(*value, "cargo" | "npm" | "git" | "local") {
                            return Err(ManifestError::Invalid {
                                line: line_no,
                                message: format!("unsupported build backend: {value}"),
                            });
                        }
                        manifest.plugin.build_backend = Some((*value).into());
                    }
                    [keyword, path] if *keyword == "artifact" => {
                        validate_relative_artifact(path, line_no)?;
                        manifest.plugin.artifact = Some((*path).into());
                    }
                    [keyword, name, "{"] if *keyword == "struct" => {
                        validate_type_name(name, line_no)?;
                        if manifest.types.iter().any(|item| item.name == *name) {
                            return Err(ManifestError::Invalid {
                                line: line_no,
                                message: format!("duplicate struct: {name}"),
                            });
                        }
                        manifest.types.push(TypeSpec {
                            name: (*name).into(),
                            fields: Vec::new(),
                        });
                        section = Some(Section::Struct(manifest.types.len() - 1));
                    }
                    [keyword, path, version, "optional", "{"] if *keyword == "import" => {
                        validate_path(path, line_no)?;
                        if manifest.imports.iter().any(|item| item.path == *path) {
                            return Err(ManifestError::Invalid {
                                line: line_no,
                                message: format!("duplicate import: {path}"),
                            });
                        }
                        manifest.imports.push(ImportSpec {
                            path: (*path).into(),
                            version: parse_version(version, line_no)?,
                            description: String::new(),
                            optional: true,
                            methods: Vec::new(),
                            method_specs: Vec::new(),
                        });
                        section = Some(Section::Import(manifest.imports.len() - 1));
                    }
                    [keyword, path, version, "{"] if *keyword == "import" => {
                        validate_path(path, line_no)?;
                        if manifest.imports.iter().any(|item| item.path == *path) {
                            return Err(ManifestError::Invalid {
                                line: line_no,
                                message: format!("duplicate import: {path}"),
                            });
                        }
                        manifest.imports.push(ImportSpec {
                            path: (*path).into(),
                            version: parse_version(version, line_no)?,
                            description: String::new(),
                            optional: false,
                            methods: Vec::new(),
                            method_specs: Vec::new(),
                        });
                        section = Some(Section::Import(manifest.imports.len() - 1));
                    }
                    [keyword, path, version, "{"] if *keyword == "provide" => {
                        validate_path(path, line_no)?;
                        if manifest.provides.iter().any(|item| item.path == *path) {
                            return Err(ManifestError::Invalid {
                                line: line_no,
                                message: format!("duplicate provide: {path}"),
                            });
                        }
                        manifest.provides.push(ProvideSpec {
                            path: (*path).into(),
                            version: parse_version(version, line_no)?,
                            description: String::new(),
                            methods: Vec::new(),
                        });
                        section = Some(Section::Provide(manifest.provides.len() - 1));
                    }
                    [keyword, "{"] if *keyword == "initial" || *keyword == "close" => {
                        if manifest.plugin.id.is_empty() {
                            return Err(ManifestError::Invalid {
                                line: line_no,
                                message: format!(
                                    "{keyword} block must appear after the plugin declaration"
                                ),
                            });
                        }
                        let path = format!("/common/{}/{}", keyword, manifest.plugin.id);
                        if manifest.provides.iter().any(|item| item.path == path) {
                            return Err(ManifestError::Invalid {
                                line: line_no,
                                message: format!("duplicate {keyword} block"),
                            });
                        }
                        manifest.provides.push(ProvideSpec {
                            path,
                            version: 1,
                            description: String::new(),
                            methods: Vec::new(),
                        });
                        section = Some(Section::Provide(manifest.provides.len() - 1));
                    }
                    _ => {
                        return Err(ManifestError::Invalid {
                            line: line_no,
                            message: format!("unexpected declaration: {line}"),
                        });
                    }
                }
                continue;
            }

            if let Some(rest) = description_rest(line) {
                match section {
                    Some(Section::Import(index)) => {
                        if !manifest.imports[index].description.is_empty() {
                            return Err(ManifestError::Invalid {
                                line: line_no,
                                message: "duplicate import description".into(),
                            });
                        }
                        manifest.imports[index].description =
                            parse_description_value(rest, line_no)?;
                        continue;
                    }
                    Some(Section::Provide(index)) => {
                        if !manifest.provides[index].description.is_empty() {
                            return Err(ManifestError::Invalid {
                                line: line_no,
                                message: "duplicate provide description".into(),
                            });
                        }
                        manifest.provides[index].description =
                            parse_description_value(rest, line_no)?;
                        continue;
                    }
                    _ => {
                        return Err(ManifestError::Invalid {
                            line: line_no,
                            message:
                                "description is only allowed at plugin, import and provide level"
                                    .into(),
                        });
                    }
                }
            }

            match section {
                Some(Section::Import(import_index)) => {
                    let methods = parse_methods(line, line_no, true)?;
                    let import = &mut manifest.imports[import_index];
                    for method in methods {
                        import.methods.push(method.name.clone());
                        import.method_specs.push(method);
                    }
                }
                Some(Section::Provide(provide_index)) => {
                    let methods = parse_methods(line, line_no, false)?;
                    manifest.provides[provide_index].methods.extend(methods);
                }
                Some(Section::Struct(type_index)) => {
                    let field = parse_field(line, line_no)?;
                    manifest.types[type_index].fields.push(field);
                }
                None => unreachable!(),
            }
        }

        if section.is_some() {
            return Err(ManifestError::Invalid {
                line: text.lines().count(),
                message: "unclosed section".into(),
            });
        }
        manifest.validate()?;
        Ok(manifest)
    }
}
