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
    pub methods: Vec<String>,
    pub method_specs: Vec<MethodSpec>,
}

#[derive(Debug, Clone)]
pub struct ProvideSpec {
    pub path: String,
    pub version: u32,
    pub methods: Vec<MethodSpec>,
}

#[derive(Debug, Clone)]
pub struct MethodSpec {
    pub name: String,
    pub input: String,
    pub output: String,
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
            },
            types: Vec::new(),
            imports: Vec::new(),
            provides: Vec::new(),
        };
        let mut section: Option<Section> = None;
        let mut state_declared = false;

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
                        manifest.plugin.id = (*id).into();
                        manifest.plugin.version = (*version).into();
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
                    [keyword, path, version, "{"] if *keyword == "import" => {
                        manifest.imports.push(ImportSpec {
                            path: (*path).into(),
                            version: parse_version(version, line_no)?,
                            methods: Vec::new(),
                            method_specs: Vec::new(),
                        });
                        section = Some(Section::Import(manifest.imports.len() - 1));
                    }
                    [keyword, path, version, "{"] if *keyword == "provide" => {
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
                    let import = &mut manifest.imports[import_index];
                    if line.starts_with("rpc ") {
                        let method = parse_rpc(line, line_no)?;
                        import.methods.push(method.name.clone());
                        import.method_specs.push(method);
                    } else {
                        for name in line.split_whitespace() {
                            import.methods.push((*name).into());
                            import.method_specs.push(MethodSpec {
                                name: (*name).into(),
                                input: "bytes".into(),
                                output: "bytes".into(),
                            });
                        }
                    }
                }
                Some(Section::Provide(provide_index)) => {
                    let provide = &mut manifest.provides[provide_index];
                    provide.methods.push(parse_rpc(line, line_no)?);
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
        if let Some(mount) = &self.plugin.mount {
            validate_path(mount, line)?;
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
    value.parse().map_err(|_| ManifestError::Invalid {
        line,
        message: format!("invalid version: {value}"),
    })
}

fn parse_rpc(line: &str, line_no: usize) -> Result<MethodSpec, ManifestError> {
    let rest = line
        .strip_prefix("rpc ")
        .ok_or_else(|| ManifestError::Invalid {
            line: line_no,
            message: format!("expected rpc declaration: {line}"),
        })?;
    let (left, right) = rest
        .split_once("->")
        .ok_or_else(|| ManifestError::Invalid {
            line: line_no,
            message: format!("expected -> in rpc declaration: {line}"),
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
            message: format!("invalid rpc declaration: {line}"),
        });
    }
    let name = left[..open].trim().to_string();
    let input = left[open + 1..close].trim().to_string();
    let output = right.to_string();
    if name.is_empty() || input.is_empty() || output.is_empty() {
        return Err(ManifestError::Invalid {
            line: line_no,
            message: format!("invalid rpc declaration: {line}"),
        });
    }
    Ok(MethodSpec {
        name,
        input,
        output,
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
    if !path.starts_with('/') || path.contains("..") {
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
}
