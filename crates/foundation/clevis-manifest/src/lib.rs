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
}

#[derive(Debug, Clone)]
pub struct PluginMeta {
    pub id: String,
    pub version: String,
    pub mount: Option<String>,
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
    pub optional: bool,
    pub methods: Vec<String>,
    pub method_specs: Vec<MethodSpec>,
}

#[derive(Debug, Clone)]
pub struct ProvideSpec {
    pub path: String,
    pub version: u32,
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

impl Manifest {
    pub fn load(path: impl AsRef<Path>) -> Result<Self, ManifestError> {
        let bytes = std::fs::read(path)?;
        let text = std::str::from_utf8(&bytes).map_err(|e| ManifestError::Invalid {
            line: 1,
            message: format!("manifest is not UTF-8: {e}"),
        })?;
        Self::parse(text)
    }

    pub fn load_dir(dir: impl AsRef<Path>) -> Result<Self, ManifestError> {
        Self::load(dir.as_ref().join("plugin.clevis"))
    }

    pub fn parse(text: &str) -> Result<Self, ManifestError> {
        let mut manifest = Manifest {
            plugin: PluginMeta {
                id: String::new(),
                version: String::new(),
                mount: None,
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
        };
        let mut section: Option<Section> = None;
        let mut state_declared = false;
        let mut plugin_declared = false;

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

    pub fn validate(&self) -> Result<(), ManifestError> {
        let line = 1;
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
        hash.finish()
    }
}

fn hash_method(hash: &mut Fnv64, method: &MethodSpec) {
    hash.field(method.name.as_bytes());
    hash.field(method.kind.as_str().as_bytes());
    hash.field(method.input.as_bytes());
    hash.field(method.output.as_bytes());
}

struct Fnv64(u64);

impl Fnv64 {
    fn new() -> Self {
        Self(0xcbf29ce484222325)
    }

    fn field(&mut self, bytes: &[u8]) {
        for byte in bytes {
            self.0 ^= u64::from(*byte);
            self.0 = self.0.wrapping_mul(0x100000001b3);
        }
        self.0 ^= 0xff;
        self.0 = self.0.wrapping_mul(0x100000001b3);
    }

    fn finish(self) -> u64 {
        self.0
    }
}

pub fn normalize_path(path: &str) -> Option<String> {
    let trimmed = path.trim();
    if trimmed.is_empty() || !trimmed.starts_with('/') || trimmed.contains("..") {
        return None;
    }
    if trimmed.contains(char::is_whitespace) || trimmed.contains('\0') {
        return None;
    }
    let mut segments = Vec::new();
    for segment in trimmed.split('/') {
        if segment.is_empty() {
            continue;
        }
        if segment == "." || segment == ".." {
            return None;
        }
        segments.push(segment);
    }
    if segments.is_empty() {
        Some("/".into())
    } else {
        Some(format!("/{}", segments.join("/")))
    }
}

pub fn is_path_within(parent: &str, child: &str) -> bool {
    let Some(parent) = normalize_path(parent) else {
        return false;
    };
    let Some(child) = normalize_path(child) else {
        return false;
    };
    if parent == "/" {
        return true;
    }
    child == parent
        || (child.starts_with(&parent) && child.as_bytes().get(parent.len()) == Some(&b'/'))
}

pub fn path_suffix(root: &str, path: &str) -> Option<String> {
    let root = normalize_path(root)?;
    let normalized = normalize_path(path)?;
    if root == "/" {
        return Some(normalized.trim_start_matches('/').to_string());
    }
    if normalized == root {
        Some(String::new())
    } else if normalized.starts_with(&root) && normalized.as_bytes().get(root.len()) == Some(&b'/')
    {
        Some(normalized[root.len() + 1..].to_string())
    } else {
        None
    }
}

pub fn join_paths(root: &str, suffix: &str) -> String {
    let root = normalize_path(root).unwrap_or_else(|| "/".into());
    let suffix = suffix.trim_matches('/');
    if suffix.is_empty() {
        root
    } else if root == "/" {
        format!("/{suffix}")
    } else {
        format!("{root}/{suffix}")
    }
}

pub fn effective_service_path(
    declared_mount: Option<&str>,
    effective_mount: Option<&str>,
    service: &str,
) -> String {
    let (Some(declared), Some(effective)) = (declared_mount, effective_mount) else {
        return service.to_string();
    };
    let Some(suffix) = path_suffix(declared, service) else {
        return service.to_string();
    };
    join_paths(effective, &suffix)
}

#[derive(Debug, Clone, Copy)]
enum Section {
    Import(usize),
    Provide(usize),
    Struct(usize),
}

fn validate_method_types(
    service_path: &str,
    method: &MethodSpec,
    type_names: &HashSet<String>,
    line: usize,
) -> Result<(), ManifestError> {
    for ty in [&method.input, &method.output] {
        let parsed = TypeExpr::parse(ty).map_err(|message| ManifestError::Invalid {
            line,
            message: format!(
                "unsupported method type: {}.{} uses {} -> {}: {message}",
                service_path, method.name, method.input, method.output
            ),
        })?;
        let mut refs = Vec::new();
        parsed.named_refs(&mut refs);
        for name in refs {
            if !type_names.contains(&name) {
                return Err(ManifestError::Invalid {
                    line,
                    message: format!("unknown struct type: {name}"),
                });
            }
        }
    }
    Ok(())
}

fn parse_version(value: &str, line: usize) -> Result<u32, ManifestError> {
    let parsed: u32 = value.parse().map_err(|_| ManifestError::Invalid {
        line,
        message: format!("invalid version: {value}"),
    })?;
    if parsed == 0 {
        return Err(ManifestError::Invalid {
            line,
            message: "interface/state version must be >= 1".into(),
        });
    }
    Ok(parsed)
}

fn validate_plugin_id(value: &str, line: usize) -> Result<(), ManifestError> {
    if value.is_empty()
        || !value
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-'))
    {
        return Err(ManifestError::Invalid {
            line,
            message: format!("invalid plugin id: {value}"),
        });
    }
    Ok(())
}

fn validate_relative_artifact(path: &str, line: usize) -> Result<(), ManifestError> {
    if path.trim().is_empty() || path.starts_with('/') || path.contains("..") {
        return Err(ManifestError::Invalid {
            line,
            message: format!("invalid artifact path: {path}"),
        });
    }
    Ok(())
}

fn parse_methods(
    line: &str,
    line_no: usize,
    allow_bare: bool,
) -> Result<Vec<MethodSpec>, ManifestError> {
    let first = line.split_whitespace().next().unwrap_or("");
    if MethodKind::keyword(first).is_some() {
        return Ok(vec![parse_method(line, line_no)?]);
    }
    if !allow_bare {
        return Err(ManifestError::Invalid {
            line: line_no,
            message: format!("expected rpc/stream/subscribe declaration: {line}"),
        });
    }
    let mut methods = Vec::new();
    for name in line.split_whitespace() {
        if !is_identifier(name) {
            return Err(ManifestError::Invalid {
                line: line_no,
                message: format!("invalid method name: {name}"),
            });
        }
        methods.push(MethodSpec {
            name: name.into(),
            input: "bytes".into(),
            output: "bytes".into(),
            kind: MethodKind::Rpc,
        });
    }
    Ok(methods)
}

fn parse_method(line: &str, line_no: usize) -> Result<MethodSpec, ManifestError> {
    let (keyword, rest) =
        line.split_once(char::is_whitespace)
            .ok_or_else(|| ManifestError::Invalid {
                line: line_no,
                message: format!("expected method declaration: {line}"),
            })?;
    let kind = MethodKind::keyword(keyword).ok_or_else(|| ManifestError::Invalid {
        line: line_no,
        message: format!("unsupported method kind: {keyword}"),
    })?;
    let rest = rest.trim();
    if kind == MethodKind::Subscribe {
        let open = rest.find('(').ok_or_else(|| ManifestError::Invalid {
            line: line_no,
            message: format!("expected (event type): {line}"),
        })?;
        let close = rest.rfind(')').ok_or_else(|| ManifestError::Invalid {
            line: line_no,
            message: format!("expected ): {line}"),
        })?;
        if close <= open || !rest[close + 1..].trim().is_empty() {
            return Err(ManifestError::Invalid {
                line: line_no,
                message: format!("invalid subscribe declaration: {line}"),
            });
        }
        let name = rest[..open].trim();
        let event = rest[open + 1..close].trim();
        if name.is_empty() || event.is_empty() {
            return Err(ManifestError::Invalid {
                line: line_no,
                message: format!("invalid subscribe declaration: {line}"),
            });
        }
        return Ok(MethodSpec {
            name: name.into(),
            input: "bytes".into(),
            output: event.into(),
            kind,
        });
    }
    let (left, right) = rest
        .split_once("->")
        .ok_or_else(|| ManifestError::Invalid {
            line: line_no,
            message: format!("expected -> in method declaration: {line}"),
        })?;
    let left = left.trim();
    let right = right.trim();
    let open = left.find('(').ok_or_else(|| ManifestError::Invalid {
        line: line_no,
        message: format!("expected (input): {line}"),
    })?;
    let close = left.rfind(')').ok_or_else(|| ManifestError::Invalid {
        line: line_no,
        message: format!("expected ): {line}"),
    })?;
    if close <= open {
        return Err(ManifestError::Invalid {
            line: line_no,
            message: format!("invalid method declaration: {line}"),
        });
    }
    let name = left[..open].trim().to_string();
    let input = left[open + 1..close].trim().to_string();
    let mut output = right.to_string();
    if kind == MethodKind::Stream {
        if let Some(stripped) = output.strip_prefix("stream ") {
            output = stripped.trim().to_string();
        } else if output == "stream" {
            output.clear();
        }
    }
    if name.is_empty() || input.is_empty() || output.is_empty() {
        return Err(ManifestError::Invalid {
            line: line_no,
            message: format!("invalid method declaration: {line}"),
        });
    }
    Ok(MethodSpec {
        name,
        input,
        output,
        kind,
    })
}

fn parse_field(line: &str, line_no: usize) -> Result<FieldSpec, ManifestError> {
    let line = line.trim_end_matches(',').trim();
    let (name, ty) = line.split_once(':').ok_or_else(|| ManifestError::Invalid {
        line: line_no,
        message: format!("expected field declaration (name: type): {line}"),
    })?;
    let name = name.trim();
    let ty = ty.trim();
    if !is_identifier(name) {
        return Err(ManifestError::Invalid {
            line: line_no,
            message: format!("invalid field name: {name}"),
        });
    }
    TypeExpr::parse(ty).map_err(|message| ManifestError::Invalid {
        line: line_no,
        message,
    })?;
    Ok(FieldSpec {
        name: name.into(),
        ty: ty.into(),
    })
}

fn validate_path(path: &str, line: usize) -> Result<(), ManifestError> {
    if normalize_path(path).is_none() {
        return Err(ManifestError::Invalid {
            line,
            message: format!("invalid interface path: {path}"),
        });
    }
    Ok(())
}

fn validate_type_name(name: &str, line: usize) -> Result<(), ManifestError> {
    if !is_identifier(name) || is_reserved_type(name) {
        return Err(ManifestError::Invalid {
            line,
            message: format!("invalid struct name: {name}"),
        });
    }
    Ok(())
}

fn is_identifier(value: &str) -> bool {
    let mut chars = value.chars();
    match chars.next() {
        Some(ch) if ch.is_ascii_alphabetic() || ch == '_' => {}
        _ => return false,
    }
    chars.all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
}

fn is_reserved_type(value: &str) -> bool {
    matches!(
        value,
        "bytes"
            | "string"
            | "bool"
            | "i8"
            | "i16"
            | "i32"
            | "i64"
            | "u8"
            | "u16"
            | "u32"
            | "u64"
            | "f32"
            | "f64"
            | "list"
            | "option"
    )
}

fn strip_generic<'a>(input: &'a str, name: &str) -> Option<&'a str> {
    let rest = input.strip_prefix(name)?;
    let rest = rest.trim_start();
    let rest = rest.strip_prefix('<')?;
    let rest = rest.strip_suffix('>')?;
    Some(rest.trim())
}

fn detect_type_cycles(references: &HashMap<String, Vec<String>>) -> Result<(), ManifestError> {
    fn visit(
        name: &str,
        references: &HashMap<String, Vec<String>>,
        visiting: &mut HashSet<String>,
        visited: &mut HashSet<String>,
    ) -> Result<(), ManifestError> {
        if visited.contains(name) {
            return Ok(());
        }
        if !visiting.insert(name.to_string()) {
            return Err(ManifestError::Invalid {
                line: 1,
                message: format!("recursive struct type: {name}"),
            });
        }
        if let Some(next) = references.get(name) {
            for target in next {
                visit(target, references, visiting, visited)?;
            }
        }
        visiting.remove(name);
        visited.insert(name.to_string());
        Ok(())
    }

    let mut visiting = HashSet::new();
    let mut visited = HashSet::new();
    for name in references.keys() {
        visit(name, references, &mut visiting, &mut visited)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_concise_plugin_clevis() {
        let text = r#"
plugin plugin-a 0.1.0
mount /demo/a
priority 7
concurrency 4

import /demo/b 1 {
  ping
}

provide /demo/a 1 {
  rpc ping(bytes) -> bytes
  rpc call_b(bytes) -> bytes
}
"#;
        let manifest = Manifest::parse(text).unwrap();
        assert_eq!(manifest.plugin.id, "plugin-a");
        assert_eq!(manifest.plugin.mount.as_deref(), Some("/demo/a"));
        assert_eq!(manifest.plugin.state_schema, 1);
        assert_eq!(manifest.plugin.priority, 7);
        assert_eq!(manifest.plugin.concurrency, 4);
        assert!(manifest.types.is_empty());
        assert_eq!(manifest.imports[0].methods, vec!["ping"]);
        assert_eq!(manifest.imports[0].method_specs[0].input, "bytes");
        assert_eq!(manifest.provides[0].methods.len(), 2);
        assert_eq!(manifest.service_paths(), vec!["/demo/a"]);
    }

    #[test]
    fn parses_structured_types_and_state_schema() {
        let text = r#"
plugin demo 1.0.0
mount /demo
state 3

struct EchoRequest {
  message: string
  count: u32
}

struct EchoResponse {
  reply: string
  tags: list<string>
  trace: option<bytes>
}

provide /demo 1 {
  rpc echo(EchoRequest) -> EchoResponse
}
"#;
        let manifest = Manifest::parse(text).unwrap();
        assert_eq!(manifest.plugin.state_schema, 3);
        assert_eq!(manifest.types.len(), 2);
        assert_eq!(manifest.types[0].fields[0].name, "message");
        assert_eq!(manifest.types[1].fields[1].ty, "list<string>");
        assert_eq!(manifest.provides[0].methods[0].input, "EchoRequest");
        assert_eq!(manifest.provides[0].methods[0].output, "EchoResponse");
    }

    #[test]
    fn parses_stream_async_subscribe_and_optional_imports() {
        let text = r#"
plugin demo 1.0.0
mount /demo
backend process
build cargo
artifact target/release/libdemo.so

import /upstream 2 optional {
  rpc ping(bytes) -> bytes
  stream watch(bytes) -> stream bytes
  subscribe changes(bytes)
}

provide /demo 1 {
  rpc_async work(bytes) -> bytes
  stream chunks(bytes) -> stream bytes
  subscribe notices(bytes)
  mmap buffer(bytes) -> bytes
}
"#;
        let manifest = Manifest::parse(text).unwrap();
        assert_eq!(manifest.plugin.backend, "process");
        assert_eq!(manifest.plugin.build_backend.as_deref(), Some("cargo"));
        assert!(manifest.imports[0].optional);
        assert_eq!(manifest.imports[0].method_specs[1].kind, MethodKind::Stream);
        assert_eq!(
            manifest.imports[0].method_specs[2].kind,
            MethodKind::Subscribe
        );
        assert_eq!(manifest.provides[0].methods[0].kind, MethodKind::Async);
        assert_eq!(manifest.provides[0].methods[1].kind, MethodKind::Stream);
        assert_eq!(manifest.provides[0].methods[1].output, "bytes");
        assert_eq!(manifest.provides[0].methods[2].kind, MethodKind::Subscribe);
        assert_eq!(manifest.provides[0].methods[3].kind, MethodKind::Mmap);
    }

    #[test]
    fn rewrites_services_through_effective_mount() {
        let manifest = Manifest::parse(
            "plugin plugin-a 0.1.0
mount /demo/a
provide /demo/a 1 {
  rpc ping(bytes) -> bytes
}
",
        )
        .unwrap();
        let services = manifest.effective_services(Some("/team/alpha/a"));
        assert_eq!(services.len(), 1);
        assert_eq!(services[0].logical_path, "/demo/a");
        assert_eq!(services[0].effective_path, "/team/alpha/a");
        assert_eq!(
            effective_service_path(
                Some("/system/nexusdb"),
                Some("/team/db"),
                "/system/nexusdb/kv"
            ),
            "/team/db/kv"
        );
        assert!(is_path_within("/books", "/books/list"));
        assert!(!is_path_within("/books", "/bookshelf"));
        assert_eq!(path_suffix("/books", "/books/a/b").as_deref(), Some("a/b"));
    }

    #[test]
    fn interface_hash_is_stable_and_changes_with_schema() {
        let base = Manifest::parse(
            "plugin demo 1.0.0
mount /demo
state 1
provide /demo 1 {
  rpc ping(bytes) -> bytes
}
",
        )
        .unwrap();
        let same = Manifest::parse(
            "plugin demo 1.0.0
mount /elsewhere
state 1
concurrency 4
provide /demo 1 {
  rpc ping(bytes) -> bytes
}
",
        )
        .unwrap();
        assert_eq!(base.interface_hash(), same.interface_hash());
        let changed = Manifest::parse(
            "plugin demo 1.0.0
mount /demo
state 1
provide /demo 1 {
  rpc ping(string) -> bytes
}
",
        )
        .unwrap();
        assert_ne!(base.interface_hash(), changed.interface_hash());
    }

    #[test]
    fn rejects_unknown_and_recursive_types() {
        let unknown = Manifest::parse(
            "plugin demo 1.0
struct A {
  x: Missing
}
provide /a 1 {
  rpc ping(bytes) -> bytes
}
",
        )
        .unwrap_err();
        assert!(unknown.to_string().contains("unknown struct type"));

        let recursive = Manifest::parse(
            "plugin demo 1.0
struct A {
  b: B
}
struct B {
  a: A
}
provide /a 1 {
  rpc ping(bytes) -> bytes
}
",
        )
        .unwrap_err();
        assert!(recursive.to_string().contains("recursive struct type"));
    }

    #[test]
    fn rejects_duplicate_fields_and_types() {
        let duplicate_field = Manifest::parse(
            "plugin demo 1.0
struct A {
  x: string
  x: u32
}
provide /a 1 {
  rpc ping(bytes) -> bytes
}
",
        )
        .unwrap_err();
        assert!(duplicate_field.to_string().contains("duplicate field"));

        let duplicate_type = Manifest::parse(
            "plugin demo 1.0
struct A {
  x: string
}
struct A {
  y: string
}
provide /a 1 {
  rpc ping(bytes) -> bytes
}
",
        )
        .unwrap_err();
        assert!(duplicate_type.to_string().contains("duplicate struct"));
    }

    #[test]
    fn rejects_duplicate_mount() {
        let error = Manifest::parse(
            "plugin demo 1.0
mount /one
mount /two
",
        )
        .unwrap_err();
        assert!(error.to_string().contains("duplicate mount"));
    }

    #[test]
    fn rejects_invalid_mount_path() {
        let error = Manifest::parse(
            "plugin demo 1.0
mount relative/path
",
        )
        .unwrap_err();
        assert!(error.to_string().contains("invalid interface path"));
    }

    #[test]
    fn rejects_zero_concurrency_and_bad_backend() {
        let error = Manifest::parse(
            "plugin demo 1.0
concurrency 0
",
        )
        .unwrap_err();
        assert!(error.to_string().contains("concurrency"));
        let error = Manifest::parse(
            "plugin demo 1.0
backend container
",
        )
        .unwrap_err();
        assert!(error.to_string().contains("unsupported backend"));
    }
}
