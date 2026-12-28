use std::collections::{HashMap, HashSet};
use std::path::Path;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum ManifestError {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("invalid manifest at line {line}: {message}")]
    Invalid { line: usize, message: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MethodKind {
    Rpc,
    Async,
    Stream,
    Subscribe,
    Mmap,
}

impl MethodKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Rpc => "rpc",
            Self::Async => "rpc_async",
            Self::Stream => "stream",
            Self::Subscribe => "subscribe",
            Self::Mmap => "mmap",
        }
    }

    pub fn keyword(value: &str) -> Option<Self> {
        match value {
            "rpc" => Some(Self::Rpc),
            "rpc_async" => Some(Self::Async),
            "stream" => Some(Self::Stream),
            "subscribe" => Some(Self::Subscribe),
            "mmap" => Some(Self::Mmap),
            _ => None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Manifest {
    pub plugin: PluginMeta,
    pub types: Vec<TypeSpec>,
    pub imports: Vec<ImportSpec>,
    pub provides: Vec<ProvideSpec>,
    /// Direct C ABI services provided by this plugin in the same process.
    pub direct_provides: Vec<DirectProvideSpec>,
    /// Direct C ABI imports resolved once at load time against loaded providers.
    pub direct_imports: Vec<DirectImportSpec>,
}

/// Minimum direct-ABI trust class accepted by the loader today.
pub const DIRECT_TRUST_TRUSTED_NATIVE: &str = "trusted-native";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirectProvideSpec {
    pub path: String,
    pub api_version: u32,
    pub direct_abi_version: u32,
    pub trust: String,
    pub symbol: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirectImportSpec {
    pub path: String,
    pub api_version: u32,
    pub direct_abi_version: u32,
    pub trust: String,
    pub required: bool,
}

#[derive(Debug, Clone)]
pub struct PluginMeta {
    pub id: String,
    pub version: String,
    pub description: String,
    pub mount: Option<String>,
    /// Execution/tier classification; defaults to `Layer::VKernel`.
    pub layer: Layer,
    /// Kernel-public services required by a v-kernel plugin
    /// (`requires kernel <service> <api_version>`).
    pub requires: Vec<Requirement>,
    pub state_schema: u32,
    pub priority: u32,
    pub concurrency: usize,
    pub backend: String,
    pub build_backend: Option<String>,
    pub artifact: Option<String>,
}

#[derive(Debug, Clone)]
pub struct TypeSpec {
    pub name: String,
    pub fields: Vec<FieldSpec>,
}

#[derive(Debug, Clone)]
pub struct FieldSpec {
    pub name: String,
    pub ty: String,
}

#[derive(Debug, Clone)]
pub struct ImportSpec {
    pub path: String,
    pub version: u32,
    pub description: String,
    pub optional: bool,
    pub methods: Vec<String>,
    pub method_specs: Vec<MethodSpec>,
}

#[derive(Debug, Clone)]
pub struct ProvideSpec {
    pub path: String,
    pub version: u32,
    pub description: String,
    pub methods: Vec<MethodSpec>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MethodSpec {
    pub name: String,
    pub input: String,
    pub output: String,
    pub kind: MethodKind,
}

/// A provided interface mapped through the plugin's effective mount point.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectiveService {
    pub logical_path: String,
    pub effective_path: String,
    pub version: u32,
    pub methods: Vec<MethodSpec>,
}

/// Type expression used by structured RPC declarations and struct fields.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TypeExpr {
    Bytes,
    String,
    Bool,
    I8,
    I16,
    I32,
    I64,
    U8,
    U16,
    U32,
    U64,
    F32,
    F64,
    Named(String),
    List(Box<TypeExpr>),
    Option(Box<TypeExpr>),
}

impl TypeExpr {
    pub fn parse(input: &str) -> Result<Self, String> {
        let input = input.trim();
        if input.is_empty() {
            return Err("empty type".into());
        }
        if let Some(inner) = strip_generic(input, "list") {
            return Ok(Self::List(Box::new(Self::parse(inner)?)));
        }
        if let Some(inner) = strip_generic(input, "option") {
            return Ok(Self::Option(Box::new(Self::parse(inner)?)));
        }
        let parsed = match input {
            "bytes" => Self::Bytes,
            "string" => Self::String,
            "bool" => Self::Bool,
            "i8" => Self::I8,
            "i16" => Self::I16,
            "i32" => Self::I32,
            "i64" => Self::I64,
            "u8" => Self::U8,
            "u16" => Self::U16,
            "u32" => Self::U32,
            "u64" => Self::U64,
            "f32" => Self::F32,
            "f64" => Self::F64,
            _ if is_identifier(input) && !is_reserved_type(input) => Self::Named(input.to_string()),
            _ => return Err(format!("invalid type: {input}")),
        };
        Ok(parsed)
    }

    pub fn is_bytes(&self) -> bool {
        matches!(self, Self::Bytes)
    }

    pub fn named_refs(&self, out: &mut Vec<String>) {
        match self {
            Self::Named(name) => out.push(name.clone()),
            Self::List(inner) | Self::Option(inner) => inner.named_refs(out),
            _ => {}
        }
    }
}

mod bundle;
mod hash;
mod layer;
mod manifest;
mod parse;
mod path;
mod syntax;
#[cfg(test)]
mod tests;
mod validate;

pub use bundle::*;
pub use layer::*;
pub use path::*;
use syntax::*;
