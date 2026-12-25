use crate::error::RepoError;
use crate::model::{Layer, Requirement, CAP_KERNEL_SERVICE, CAP_SYNC, KERNEL_API_V10};
use crate::util::{
    host_platform, validate_artifact_name, validate_platform_value, validate_plugin_id_component,
    validate_version_component, MAX_MANIFEST_BYTES,
};
use clevis_manifest::Manifest;
use std::path::Path;

/// Parsed manifest plus repo-layer metadata directives.
///
/// The current `main` manifest parser in `clevis-manifest` only understands the
/// v1 DSL. P1 adds repo-layer metadata without changing that crate (P2 owns
/// `clevis-manifest` layer/requires parsing and ABI descriptor validation):
/// - `layer kernel-public | kernel-internal | v-kernel` (default `v-kernel`)
/// - `requires kernel <service_id> <api_version>` (v-kernel plugins only)
/// - optional bridge directives `api_min`, `api_max`, `capabilities`, `platform`
///
/// Defaults keep current main plugins valid: layer v-kernel uses
/// api 1..=9 / CAP_SYNC and platform `any`; kernel-public defaults to
/// api_min=api_max=10 / CAP_SYNC|CAP_KERNEL_SERVICE and host platform;
/// kernel-internal defaults to api 1..=9 / CAP_SYNC and host platform.
#[derive(Debug, Clone)]
pub struct RepoManifest {
    pub manifest: Manifest,
    pub layer: Layer,
    pub requires: Vec<Requirement>,
    pub platform: String,
    pub api_min: u32,
    pub api_max: u32,
    pub capabilities: u64,
    pub declared_artifact: Option<String>,
    pub mount: Option<String>,
    pub interface_hash: String,
    pub state_schema: u32,
}

impl RepoManifest {
    pub fn parse_bytes(path: &Path, bytes: &[u8]) -> Result<Self, RepoError> {
        if bytes.len() as u64 > MAX_MANIFEST_BYTES {
            return Err(RepoError::ManifestTooLarge {
                path: path.display().to_string(),
                size: bytes.len() as u64,
                limit: MAX_MANIFEST_BYTES,
            });
        }
        let text = std::str::from_utf8(bytes).map_err(|error| {
            RepoError::manifest(
                path,
                clevis_manifest::ManifestError::Invalid {
                    line: 1,
                    message: format!("manifest is not UTF-8: {error}"),
                },
            )
        })?;
        let mut keeps = Vec::new();
        let mut depth: usize = 0;
        let mut layer_explicit: Option<Layer> = None;
        let mut requires: Vec<Requirement> = Vec::new();
        let mut platform: Option<String> = None;
        let mut api_min: Option<u32> = None;
        let mut api_max: Option<u32> = None;
        let mut capabilities: Option<u64> = None;

        for (index, raw) in text.lines().enumerate() {
            let line_no = index + 1;
            let stripped = raw.split('#').next().unwrap_or("").trim();
            if stripped.is_empty() {
                keeps.push(raw.to_string());
                continue;
            }
            if stripped == "}" {
                depth = depth.saturating_sub(1);
                keeps.push(raw.to_string());
                continue;
            }
            if depth == 0 {
                let tokens: Vec<&str> = stripped.split_whitespace().collect();
                let keyword = tokens.first().copied().unwrap_or("");
                match keyword {
                    "layer" => {
                        if tokens.len() != 2 {
                            return Err(directive_error(
                                path,
                                line_no,
                                "layer requires exactly one value: kernel-public, kernel-internal or v-kernel",
                            ));
                        }
                        if layer_explicit.is_some() {
                            return Err(directive_error(
                                path,
                                line_no,
                                "duplicate layer directive",
                            ));
                        }
                        let parsed = Layer::parse(tokens[1]).ok_or_else(|| {
                            directive_error(
                                path,
                                line_no,
                                format!("unsupported layer value {:?}", tokens[1]),
                            )
                        })?;
                        layer_explicit = Some(parsed);
                        keeps.push(String::new());
                        continue;
                    }
                    "requires" => {
                        if tokens.len() != 4 || tokens[1] != "kernel" {
                            return Err(directive_error(
                                path,
                                line_no,
                                "requires syntax is `requires kernel <service_id> <api_version>`",
                            ));
                        }
                        let api_version: u32 = tokens[3].parse().map_err(|_| {
                            directive_error(
                                path,
                                line_no,
                                format!("invalid kernel API version {:?}", tokens[3]),
                            )
                        })?;
                        let requirement =
                            Requirement::new(tokens[2], api_version).map_err(|message| {
                                RepoError::RequirementInvalid {
                                    path: path.display().to_string(),
                                    line: line_no,
                                    message,
                                }
                            })?;
                        if requires
                            .iter()
                            .any(|item| item.service_id == requirement.service_id)
                        {
                            return Err(directive_error(
                                path,
                                line_no,
                                format!(
                                    "duplicate requires kernel for service {}",
                                    requirement.service_id
                                ),
                            ));
                        }
                        requires.push(requirement);
                        keeps.push(String::new());
                        continue;
                    }
                    "api_min" | "api_max" => {
                        if tokens.len() != 2 {
                            return Err(directive_error(
                                path,
                                line_no,
                                format!("{keyword} requires one integer value"),
                            ));
                        }
                        let value: u32 = tokens[1].parse().map_err(|_| {
                            directive_error(
                                path,
                                line_no,
                                format!("invalid {keyword} value {:?}", tokens[1]),
                            )
                        })?;
                        let slot = if keyword == "api_min" {
                            &mut api_min
                        } else {
                            &mut api_max
                        };
                        if slot.replace(value).is_some() {
                            return Err(directive_error(
                                path,
                                line_no,
                                format!("duplicate {keyword} directive"),
                            ));
                        }
                        keeps.push(String::new());
                        continue;
                    }
                    "capabilities" => {
                        if tokens.len() != 2 {
                            return Err(directive_error(
                                path,
                                line_no,
                                "capabilities requires one integer value",
                            ));
                        }
                        let value = parse_u64(tokens[1]).map_err(|message| {
                            directive_error(
                                path,
                                line_no,
                                format!("invalid capabilities: {message}"),
                            )
                        })?;
                        if capabilities.replace(value).is_some() {
                            return Err(directive_error(
                                path,
                                line_no,
                                "duplicate capabilities directive",
                            ));
                        }
                        keeps.push(String::new());
                        continue;
                    }
                    "platform" => {
                        if tokens.len() != 2 {
                            return Err(directive_error(
                                path,
                                line_no,
                                "platform requires one value such as any or linux-x86_64",
                            ));
                        }
                        validate_platform_value(tokens[1])?;
                        if platform.replace(tokens[1].to_string()).is_some() {
                            return Err(directive_error(
                                path,
                                line_no,
                                "duplicate platform directive",
                            ));
                        }
                        keeps.push(String::new());
                        continue;
                    }
                    _ => {}
                }
            } else if matches!(
                stripped.split_whitespace().next(),
                Some("layer" | "requires" | "api_min" | "api_max" | "capabilities" | "platform")
            ) {
                return Err(directive_error(
                    path,
                    line_no,
                    "repo metadata directives are only allowed at top level",
                ));
            }
            if stripped.ends_with('{') {
                let first = stripped.split_whitespace().next().unwrap_or("");
                if matches!(first, "struct" | "provide" | "import" | "initial" | "close") {
                    depth += 1;
                }
            }
            keeps.push(raw.to_string());
        }
        let base_text = keeps.join("\n");
        let manifest =
            Manifest::parse(&base_text).map_err(|error| RepoError::manifest(path, error))?;
        manifest
            .validate()
            .map_err(|error| RepoError::manifest(path, error))?;
        validate_plugin_id_component(&manifest.plugin.id, &manifest.plugin.id)?;
        validate_version_component(&manifest.plugin.version)?;
        let declared_artifact = manifest.plugin.artifact.clone();
        if let Some(artifact) = &declared_artifact {
            validate_artifact_name(artifact)?;
        }
        let layer = layer_explicit.unwrap_or(Layer::VKernel);
        if layer != Layer::VKernel && !requires.is_empty() {
            return Err(RepoError::layer(
                "requires kernel is only valid for layer v-kernel plugins",
            ));
        }
        requires.sort_by(|left, right| {
            left.service_id
                .cmp(&right.service_id)
                .then(left.api_version.cmp(&right.api_version))
        });
        let (default_min, default_max, default_caps) = match layer {
            Layer::KernelPublic => (
                KERNEL_API_V10,
                KERNEL_API_V10,
                CAP_SYNC | CAP_KERNEL_SERVICE,
            ),
            Layer::KernelInternal | Layer::VKernel => (1, 9, CAP_SYNC),
        };
        let api_min = api_min.unwrap_or(default_min);
        let api_max = api_max.unwrap_or(default_max);
        let capabilities = capabilities.unwrap_or(default_caps);
        if api_min == 0 || api_min > api_max {
            return Err(RepoError::layer(format!(
                "invalid HostApi range {api_min}..={api_max} for layer {layer}"
            )));
        }
        let platform = match platform {
            Some(value) => value,
            None => match layer {
                Layer::VKernel => "any".to_string(),
                Layer::KernelPublic | Layer::KernelInternal => host_platform(),
            },
        };
        validate_platform_value(&platform)?;
        let mount = manifest
            .plugin
            .mount
            .as_deref()
            .and_then(clevis_manifest::normalize_path);
        let interface_hash = format!("{:016x}", manifest.interface_hash());
        let state_schema = manifest.plugin.state_schema;
        Ok(Self {
            manifest,
            layer,
            requires,
            platform,
            api_min,
            api_max,
            capabilities,
            declared_artifact,
            mount,
            interface_hash,
            state_schema,
        })
    }

    pub fn kernel_api_version(&self) -> u32 {
        self.manifest
            .provides
            .iter()
            .map(|provide| provide.version)
            .max()
            .unwrap_or(1)
    }

    pub fn plugin_id(&self) -> &str {
        &self.manifest.plugin.id
    }

    pub fn version(&self) -> &str {
        &self.manifest.plugin.version
    }
}

fn directive_error(path: &Path, line: usize, message: impl Into<String>) -> RepoError {
    RepoError::InvalidDirective {
        path: path.display().to_string(),
        line,
        message: message.into(),
    }
}

fn parse_u64(raw: &str) -> Result<u64, String> {
    if let Some(hex) = raw.strip_prefix("0x").or_else(|| raw.strip_prefix("0X")) {
        u64::from_str_radix(hex, 16).map_err(|_| format!("invalid hex integer {raw:?}"))
    } else {
        raw.parse::<u64>()
            .map_err(|_| format!("invalid integer {raw:?}"))
    }
}
