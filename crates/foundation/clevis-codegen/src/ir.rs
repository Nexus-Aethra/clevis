use clevis_manifest::{Manifest, MethodSpec};
use serde::{Deserialize, Serialize};

pub const IR_VERSION: u32 = 1;
pub const GENERATOR_VERSION: &str = "0.1.0";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct IdlIr {
    pub ir_version: u32,
    pub plugin_id: String,
    pub version: String,
    pub description: String,
    pub mount: Option<String>,
    pub package: String,
    pub state_schema: u32,
    pub priority: u32,
    pub concurrency: usize,
    pub backend: String,
    pub interface_hash: String,
    pub types: Vec<IrType>,
    pub provides: Vec<IrInterface>,
    pub imports: Vec<IrImport>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct IrType {
    pub name: String,
    pub fields: Vec<IrField>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct IrField {
    pub name: String,
    pub ty: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct IrInterface {
    pub path: String,
    pub version: u32,
    pub description: String,
    pub methods: Vec<IrMethod>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct IrImport {
    pub path: String,
    pub version: u32,
    pub description: String,
    pub optional: bool,
    pub methods: Vec<IrMethod>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct IrMethod {
    pub name: String,
    pub kind: String,
    pub input: String,
    pub output: String,
    pub method_id: u32,
}

impl IdlIr {
    pub fn from_manifest(manifest: &Manifest) -> Self {
        Self {
            ir_version: IR_VERSION,
            plugin_id: manifest.plugin.id.clone(),
            version: manifest.plugin.version.clone(),
            description: manifest.plugin.description.clone(),
            mount: manifest.plugin.mount.clone(),
            package: sanitize_package(&manifest.plugin.id),
            state_schema: manifest.plugin.state_schema,
            priority: manifest.plugin.priority,
            concurrency: manifest.plugin.concurrency,
            backend: manifest.plugin.backend.clone(),
            interface_hash: format!("{:016x}", manifest.interface_hash()),
            types: manifest
                .types
                .iter()
                .map(|ty| IrType {
                    name: ty.name.clone(),
                    fields: ty
                        .fields
                        .iter()
                        .map(|field| IrField {
                            name: field.name.clone(),
                            ty: field.ty.clone(),
                        })
                        .collect(),
                })
                .collect(),
            provides: manifest
                .provides
                .iter()
                .map(|provide| IrInterface {
                    path: provide.path.clone(),
                    version: provide.version,
                    description: provide.description.clone(),
                    methods: ir_methods(&provide.methods),
                })
                .collect(),
            imports: manifest
                .imports
                .iter()
                .map(|import| IrImport {
                    path: import.path.clone(),
                    version: import.version,
                    description: import.description.clone(),
                    optional: import.optional,
                    methods: ir_methods(&import.method_specs),
                })
                .collect(),
        }
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_else(|_| "{}".into())
    }
}

fn ir_methods(methods: &[MethodSpec]) -> Vec<IrMethod> {
    methods
        .iter()
        .enumerate()
        .map(|(index, method)| IrMethod {
            name: method.name.clone(),
            kind: method.kind.as_str().into(),
            input: method.input.clone(),
            output: method.output.clone(),
            method_id: (index + 1) as u32,
        })
        .collect()
}

pub fn sanitize_package(value: &str) -> String {
    let mut out = String::new();
    for ch in value.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
        } else {
            out.push('_');
        }
    }
    let trimmed = out.trim_matches('_');
    if trimmed.is_empty() {
        "clevis_sdk".into()
    } else if trimmed
        .chars()
        .next()
        .map(|ch| ch.is_ascii_digit())
        .unwrap_or(false)
    {
        format!("sdk_{trimmed}")
    } else {
        trimmed.to_string()
    }
}
