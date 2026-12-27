use crate::{generate_rust_sdk, IdlIr};
use clevis_manifest::{Manifest, TypeExpr};
use clevis_trust::{hex_encode, sha256_bytes};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::Path;

mod cpp;

#[derive(Debug, Clone)]
pub struct GeneratedFile {
    pub path: String,
    pub content: Vec<u8>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SdkFileMeta {
    pub path: String,
    pub sha256: String,
    pub bytes: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SdkManifest {
    pub sdk_version: u32,
    pub language: String,
    pub mode: String,
    pub transport: String,
    pub plugin_id: String,
    pub plugin_version: String,
    pub interface_hash: String,
    pub generator_id: String,
    pub generator_version: String,
    pub ir_version: u32,
    pub files: Vec<SdkFileMeta>,
}

#[derive(Debug, Clone)]
pub struct GeneratedSdk {
    pub manifest: SdkManifest,
    pub files: Vec<GeneratedFile>,
}

pub const SUPPORTED_LANGUAGES: &[&str] = &["rust", "c", "cpp", "typescript", "python", "go"];
pub const SUPPORTED_MODES: &[&str] = &["client", "server", "both", "types", "docs"];
pub const SUPPORTED_TRANSPORTS: &[&str] = &["in-process", "ipc", "remote"];

pub fn generate_sdk(
    manifest: &Manifest,
    language: &str,
    mode: &str,
    package: Option<&str>,
    transport: &str,
) -> Result<GeneratedSdk, String> {
    if !SUPPORTED_LANGUAGES.contains(&language) {
        return Err(format!(
            "unsupported SDK language: {language} (supported: {})",
            SUPPORTED_LANGUAGES.join(", ")
        ));
    }
    if !SUPPORTED_MODES.contains(&mode) {
        return Err(format!(
            "unsupported SDK mode: {mode} (supported: {})",
            SUPPORTED_MODES.join(", ")
        ));
    }
    if !SUPPORTED_TRANSPORTS.contains(&transport) {
        return Err(format!(
            "unsupported transport: {transport} (supported: {})",
            SUPPORTED_TRANSPORTS.join(", ")
        ));
    }
    let ir = IdlIr::from_manifest(manifest);
    let package = package
        .map(sanitize_package_name)
        .unwrap_or_else(|| ir.package.clone());
    let generated_files: Vec<(String, String)> = if mode == "docs" {
        vec![("README.md".into(), generate_docs(&ir, language))]
    } else {
        match language {
            "rust" => vec![(
                "src/lib.rs".into(),
                generate_rust_sdk(manifest, mode, &package),
            )],
            "c" => generate_c(&ir, mode, &package),
            "cpp" => cpp::generate_cpp(&ir, mode, &package, transport),
            "typescript" => vec![(
                format!("src/{package}.ts"),
                generate_typescript(&ir, mode, &package),
            )],
            "python" => vec![(
                format!("src/{package}.py"),
                generate_python(&ir, mode, &package),
            )],
            "go" => vec![(
                format!("{package}/{package}.go"),
                generate_go(&ir, mode, &package),
            )],
            _ => unreachable!(),
        }
    };
    let files: Vec<GeneratedFile> = generated_files
        .into_iter()
        .map(|(path, text)| GeneratedFile {
            path,
            content: text.into_bytes(),
        })
        .collect();
    let file_meta = files
        .iter()
        .map(|file| SdkFileMeta {
            path: file.path.clone(),
            sha256: hex_encode(&sha256_bytes(&file.content)),
            bytes: file.content.len(),
        })
        .collect();
    let generator_id = format!("clevis/{language}");
    let manifest_meta = SdkManifest {
        sdk_version: 1,
        language: language.to_string(),
        mode: mode.to_string(),
        transport: transport.to_string(),
        plugin_id: ir.plugin_id,
        plugin_version: ir.version,
        interface_hash: ir.interface_hash,
        generator_id,
        generator_version: crate::GENERATOR_VERSION.to_string(),
        ir_version: ir.ir_version,
        files: file_meta,
    };
    Ok(GeneratedSdk {
        manifest: manifest_meta,
        files,
    })
}

pub fn write_sdk(out_dir: &Path, generated: &GeneratedSdk) -> Result<(), String> {
    std::fs::create_dir_all(out_dir).map_err(|e| format!("create {}: {e}", out_dir.display()))?;
    for file in &generated.files {
        let path = out_dir.join(&file.path);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("create {}: {e}", parent.display()))?;
        }
        std::fs::write(&path, &file.content)
            .map_err(|e| format!("write {}: {e}", path.display()))?;
    }
    let manifest_path = out_dir.join("sdk.json");
    let json = serde_json::to_vec_pretty(&generated.manifest).map_err(|e| e.to_string())?;
    std::fs::write(&manifest_path, json)
        .map_err(|e| format!("write {}: {e}", manifest_path.display()))?;
    Ok(())
}

pub fn verify_sdk_dir(out_dir: &Path, expected: &GeneratedSdk) -> Result<(), String> {
    let manifest_path = out_dir.join("sdk.json");
    let actual_manifest: SdkManifest = serde_json::from_slice(
        &std::fs::read(&manifest_path)
            .map_err(|e| format!("read {}: {e}", manifest_path.display()))?,
    )
    .map_err(|e| format!("parse {}: {e}", manifest_path.display()))?;
    if actual_manifest.language != expected.manifest.language
        || actual_manifest.mode != expected.manifest.mode
        || actual_manifest.interface_hash != expected.manifest.interface_hash
        || actual_manifest.generator_version != expected.manifest.generator_version
        || actual_manifest.files != expected.manifest.files
    {
        return Err(format!(
            "{} is stale or inconsistent",
            manifest_path.display()
        ));
    }
    for file in &expected.files {
        let path = out_dir.join(&file.path);
        let actual = std::fs::read(&path).map_err(|e| format!("read {}: {e}", path.display()))?;
        if actual != file.content {
            return Err(format!(
                "{} does not match generated content",
                path.display()
            ));
        }
    }
    Ok(())
}

pub fn generate_docs(ir: &IdlIr, language: &str) -> String {
    let mut out = String::new();
    out.push_str(&format!("# Clevis SDK Interface: {}\n\n", ir.plugin_id));
    out.push_str(&format!("- Plugin version: {}\n", ir.version));
    if !ir.description.is_empty() {
        out.push_str(&format!("- Description: {}\n", ir.description));
    }
    out.push_str(&format!("- Target language: {}\n", language));
    out.push_str(&format!(
        "- Mount: {}\n",
        ir.mount.as_deref().unwrap_or("-")
    ));
    out.push_str(&format!("- State schema: {}\n", ir.state_schema));
    out.push_str(&format!("- Interface hash: 0x{}\n", ir.interface_hash));
    out.push_str(&format!("- Backend: {}\n\n", ir.backend));
    if !ir.types.is_empty() {
        out.push_str("## Types\n\n");
        for ty in &ir.types {
            out.push_str(&format!("### {}\n\n", ty.name));
            out.push_str("| Field | Type |\n|---|---|\n");
            for field in &ty.fields {
                out.push_str(&format!("| {} | {} |\n", field.name, field.ty));
            }
            out.push('\n');
        }
    }
    out.push_str("## Provides\n\n");
    if ir.provides.is_empty() {
        out.push_str("_(none)_\n\n");
    }
    for interface in &ir.provides {
        out.push_str(&format!(
            "### {} (v{})\n\n",
            interface.path, interface.version
        ));
        if !interface.description.is_empty() {
            out.push_str(&format!("{}\n\n", interface.description));
        }
        out.push_str("| Method | Kind | Input | Output |\n|---|---|---|---|\n");
        for method in &interface.methods {
            out.push_str(&format!(
                "| {} | {} | {} | {} |\n",
                method.name, method.kind, method.input, method.output
            ));
        }
        out.push('\n');
    }
    out.push_str("## Imports\n\n");
    if ir.imports.is_empty() {
        out.push_str("_(none)_\n\n");
    }
    for import in &ir.imports {
        out.push_str(&format!(
            "### {} (v{}, optional={})\n\n",
            import.path, import.version, import.optional
        ));
        if !import.description.is_empty() {
            out.push_str(&format!("{}\n\n", import.description));
        }
        out.push_str("| Method | Kind | Input | Output |\n|---|---|---|---|\n");
        for method in &import.methods {
            out.push_str(&format!(
                "| {} | {} | {} | {} |\n",
                method.name, method.kind, method.input, method.output
            ));
        }
        out.push('\n');
    }
    out
}

fn sanitize_package_name(value: &str) -> String {
    crate::sanitize_package(value)
}

fn snake(value: &str) -> String {
    let mut out = String::new();
    for (index, ch) in value.chars().enumerate() {
        if ch.is_ascii_uppercase() {
            if index > 0 && !out.ends_with('_') {
                out.push('_');
            }
            out.push(ch.to_ascii_lowercase());
        } else if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
        } else {
            out.push('_');
        }
    }
    out.trim_matches('_').to_string()
}

fn pascal(value: &str) -> String {
    let mut out = String::new();
    for part in value.split('_') {
        let mut chars = part.chars();
        if let Some(first) = chars.next() {
            out.push(first.to_ascii_uppercase());
            out.extend(chars.map(|ch| ch.to_ascii_lowercase()));
        }
    }
    out
}

fn ts_type(expr: &TypeExpr) -> String {
    match expr {
        TypeExpr::Bytes => "Uint8Array".into(),
        TypeExpr::String => "string".into(),
        TypeExpr::Bool => "boolean".into(),
        TypeExpr::I8
        | TypeExpr::I16
        | TypeExpr::I32
        | TypeExpr::I64
        | TypeExpr::U8
        | TypeExpr::U16
        | TypeExpr::U32
        | TypeExpr::U64
        | TypeExpr::F32
        | TypeExpr::F64 => "number".into(),
        TypeExpr::Named(name) => name.clone(),
        TypeExpr::List(inner) => format!("Array<{}>", ts_type(inner)),
        TypeExpr::Option(inner) => format!("{} | null", ts_type(inner)),
    }
}

fn py_type(expr: &TypeExpr) -> String {
    match expr {
        TypeExpr::Bytes => "bytes".into(),
        TypeExpr::String => "str".into(),
        TypeExpr::Bool => "bool".into(),
        TypeExpr::I8
        | TypeExpr::I16
        | TypeExpr::I32
        | TypeExpr::I64
        | TypeExpr::U8
        | TypeExpr::U16
        | TypeExpr::U32
        | TypeExpr::U64 => "int".into(),
        TypeExpr::F32 | TypeExpr::F64 => "float".into(),
        TypeExpr::Named(name) => name.clone(),
        TypeExpr::List(inner) => format!("list[{}]", py_type(inner)),
        TypeExpr::Option(inner) => format!("Optional[{}]", py_type(inner)),
    }
}

fn go_type(expr: &TypeExpr) -> String {
    match expr {
        TypeExpr::Bytes => "[]byte".into(),
        TypeExpr::String => "string".into(),
        TypeExpr::Bool => "bool".into(),
        TypeExpr::I8 => "int8".into(),
        TypeExpr::I16 => "int16".into(),
        TypeExpr::I32 => "int32".into(),
        TypeExpr::I64 => "int64".into(),
        TypeExpr::U8 => "uint8".into(),
        TypeExpr::U16 => "uint16".into(),
        TypeExpr::U32 => "uint32".into(),
        TypeExpr::U64 => "uint64".into(),
        TypeExpr::F32 => "float32".into(),
        TypeExpr::F64 => "float64".into(),
        TypeExpr::Named(name) => name.clone(),
        TypeExpr::List(inner) => format!("[]{}", go_type(inner)),
        TypeExpr::Option(inner) => format!("*{}", go_type(inner)),
    }
}

fn generate_typescript(ir: &IdlIr, mode: &str, package: &str) -> String {
    let mut out = String::new();
    out.push_str("// @generated by clevis sdk generate. Do not edit manually.\n");
    out.push_str(&format!("export const PLUGIN_ID = {:?};\n", ir.plugin_id));
    out.push_str(&format!(
        "export const PLUGIN_VERSION = {:?};\n",
        ir.version
    ));
    out.push_str(&format!(
        "export const INTERFACE_HASH = 0x{}n;\n",
        ir.interface_hash
    ));
    out.push_str(&format!(
        "export const STATE_SCHEMA = {};\n",
        ir.state_schema
    ));
    out.push_str(&format!("export const PACKAGE_NAME = {:?};\n", package));
    out.push_str(&format!(
        "export const PLUGIN_DESCRIPTION = {:?};\n",
        ir.description
    ));
    out.push_str(
        "export const INTERFACES: { path: string; version: number; direction: string; description: string }[] = [\n",
    );
    for provide in &ir.provides {
        out.push_str(&format!(
            "  {{ path: {:?}, version: {}, direction: \"provide\", description: {:?} }},\n",
            provide.path, provide.version, provide.description
        ));
    }
    for import in &ir.imports {
        out.push_str(&format!(
            "  {{ path: {:?}, version: {}, direction: \"import\", description: {:?} }},\n",
            import.path, import.version, import.description
        ));
    }
    out.push_str("];\n\n");
    for ty in &ir.types {
        out.push_str(&format!("export interface {} {{\n", ty.name));
        for field in &ty.fields {
            let expr = TypeExpr::parse(&field.ty).unwrap_or(TypeExpr::Bytes);
            out.push_str(&format!("  {}: {};\n", field.name, ts_type(&expr)));
        }
        out.push_str("}\n\n");
    }
    out.push_str("export interface Transport {\n  call(service: string, method: string, payload: Uint8Array): Promise<Uint8Array>;\n}\n\n");
    if mode == "client" || mode == "both" || mode == "server" {
        out.push_str(
            "export class Client {\n  constructor(private readonly transport: Transport) {}\n",
        );
        if mode != "server" {
            for import in &ir.imports {
                out.push_str(&format!(
                    "  static readonly {}_PATH = {:?};\n",
                    import
                        .path
                        .to_uppercase()
                        .replace(|c: char| !c.is_ascii_alphanumeric(), "_"),
                    import.path
                ));
                for method in &import.methods {
                    out.push_str(&format!(
                        "  async {}(payload: Uint8Array): Promise<Uint8Array> {{\n    return this.transport.call({:?}, {:?}, payload);\n  }}\n",
                        method.name, import.path, method.name
                    ));
                }
            }
        }
        if mode != "client" {
            out.push_str(&format!(
                "  static readonly PROVIDES: string[] = [{}];\n",
                ir.provides
                    .iter()
                    .map(|item| format!("{item:?}").replace('\"', "\""))
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
        out.push_str("}\n\n");
    }
    if mode == "server" || mode == "both" {
        out.push_str("export interface ServerHandler {\n  handle(service: string, method: string, payload: Uint8Array): Promise<Uint8Array>;\n}\n\n");
        for provide in &ir.provides {
            out.push_str(&format!(
                "export const {}_PATH = {:?};\n",
                provide
                    .path
                    .to_uppercase()
                    .replace(|c: char| !c.is_ascii_alphanumeric(), "_"),
                provide.path
            ));
        }
    }
    out
}

fn generate_python(ir: &IdlIr, mode: &str, package: &str) -> String {
    let mut out = String::new();
    out.push_str("# @generated by clevis sdk generate. Do not edit manually.\n");
    out.push_str("from __future__ import annotations\n\n");
    out.push_str(
        "from dataclasses import dataclass\nfrom typing import Any, Optional, Protocol\n\n",
    );
    out.push_str(&format!("PLUGIN_ID = {:?}\n", ir.plugin_id));
    out.push_str(&format!("PLUGIN_VERSION = {:?}\n", ir.version));
    out.push_str(&format!("INTERFACE_HASH = 0x{}\n", ir.interface_hash));
    out.push_str(&format!("STATE_SCHEMA = {}\n", ir.state_schema));
    out.push_str(&format!("PACKAGE_NAME = {:?}\n", package));
    out.push_str(&format!("PLUGIN_DESCRIPTION = {:?}\n", ir.description));
    out.push_str("INTERFACES = [\n");
    for provide in &ir.provides {
        out.push_str(&format!(
            "    {{\"path\": {:?}, \"version\": {}, \"direction\": \"provide\", \"description\": {:?}}},\n",
            provide.path, provide.version, provide.description
        ));
    }
    for import in &ir.imports {
        out.push_str(&format!(
            "    {{\"path\": {:?}, \"version\": {}, \"direction\": \"import\", \"description\": {:?}}},\n",
            import.path, import.version, import.description
        ));
    }
    out.push_str("]\n\n");
    for ty in &ir.types {
        out.push_str("@dataclass\n");
        out.push_str(&format!("class {}:\n", ty.name));
        if ty.fields.is_empty() {
            out.push_str("    pass\n\n");
        } else {
            for field in &ty.fields {
                let expr = TypeExpr::parse(&field.ty).unwrap_or(TypeExpr::Bytes);
                out.push_str(&format!("    {}: {}\n", field.name, py_type(&expr)));
            }
            out.push('\n');
        }
    }
    out.push_str("class Transport(Protocol):\n    def call(self, service: str, method: str, payload: bytes) -> bytes: ...\n\n");
    if mode == "client" || mode == "both" || mode == "server" {
        out.push_str("class Client:\n    def __init__(self, transport: Transport) -> None:\n        self.transport = transport\n");
        if mode != "server" {
            for import in &ir.imports {
                for method in &import.methods {
                    out.push_str(&format!(
                        "\n    def {}(self, payload: bytes) -> bytes:\n        return self.transport.call({:?}, {:?}, payload)\n",
                        method.name, import.path, method.name
                    ));
                }
            }
        }
        if mode != "client" {
            out.push_str(&format!(
                "\n    PROVIDES = {}\n",
                ir.provides
                    .iter()
                    .map(|item| format!("{:?}", item.path))
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
        out.push('\n');
    }
    if mode == "server" || mode == "both" {
        out.push_str("class ServerHandler(Protocol):\n    def handle(self, service: str, method: str, payload: bytes) -> bytes: ...\n\n");
        for provide in &ir.provides {
            out.push_str(&format!(
                "PATH_{} = {:?}\n",
                provide
                    .path
                    .to_uppercase()
                    .replace(|c: char| !c.is_ascii_alphanumeric(), "_"),
                provide.path
            ));
        }
    }
    out
}

fn generate_go(ir: &IdlIr, mode: &str, package: &str) -> String {
    let mut out = String::new();
    out.push_str("// @generated by clevis sdk generate. Do not edit manually.\n");
    out.push_str(&format!("package {}\n\n", package));
    if mode != "types" {
        out.push_str("import \"context\"\n\n");
    }
    out.push_str(&format!("const PluginID = {:?}\n", ir.plugin_id));
    out.push_str(&format!("const PluginVersion = {:?}\n", ir.version));
    out.push_str(&format!(
        "const InterfaceHash uint64 = 0x{}\n",
        ir.interface_hash
    ));
    out.push_str(&format!("const StateSchema = {}\n\n", ir.state_schema));
    out.push_str(&format!(
        "const PluginDescription = {:?}\n\n",
        ir.description
    ));
    out.push_str("type InterfaceInfo struct {\n\tPath string\n\tVersion uint32\n\tDirection string\n\tDescription string\n}\n\n");
    out.push_str("var Interfaces = []InterfaceInfo{\n");
    for provide in &ir.provides {
        out.push_str(&format!(
            "\t{{{:?}, {}, \"provide\", {:?}}},\n",
            provide.path, provide.version, provide.description
        ));
    }
    for import in &ir.imports {
        out.push_str(&format!(
            "\t{{{:?}, {}, \"import\", {:?}}},\n",
            import.path, import.version, import.description
        ));
    }
    out.push_str("}\n\n");
    for ty in &ir.types {
        out.push_str(&format!("type {} struct {{\n", ty.name));
        for field in &ty.fields {
            let expr = TypeExpr::parse(&field.ty).unwrap_or(TypeExpr::Bytes);
            out.push_str(&format!("\t{} {}\n", pascal(&field.name), go_type(&expr)));
        }
        out.push_str("}\n\n");
    }
    out.push_str("type Transport interface {\n\tCall(ctx context.Context, service string, method string, payload []byte) ([]byte, error)\n}\n\n");
    if mode == "client" || mode == "both" || mode == "server" {
        out.push_str("type Client struct {\n\tTransport Transport\n}\n\n");
        if mode != "server" {
            for import in &ir.imports {
                for method in &import.methods {
                    let fn_name = pascal(&method.name);
                    out.push_str(&format!(
                        "func (c *Client) {}(ctx context.Context, payload []byte) ([]byte, error) {{\n\treturn c.Transport.Call(ctx, {:?}, {:?}, payload)\n}}\n\n",
                        fn_name, import.path, method.name
                    ));
                }
            }
        }
        if mode != "client" {
            out.push_str(&format!(
                "var Provides = []string{{{}}}\n\n",
                ir.provides
                    .iter()
                    .map(|item| format!("{:?}", item.path))
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
    }
    if mode == "server" || mode == "both" {
        out.push_str("type ServerHandler interface {\n\tHandle(ctx context.Context, service string, method string, payload []byte) ([]byte, error)\n}\n\n");
    }
    out
}

fn c_type(expr: &TypeExpr, field_path: &str, helpers: &mut Vec<String>) -> String {
    match expr {
        TypeExpr::Bytes => "clevis_bytes".into(),
        TypeExpr::String => "const char *".into(),
        TypeExpr::Bool => "bool".into(),
        TypeExpr::I8 => "int8_t".into(),
        TypeExpr::I16 => "int16_t".into(),
        TypeExpr::I32 => "int32_t".into(),
        TypeExpr::I64 => "int64_t".into(),
        TypeExpr::U8 => "uint8_t".into(),
        TypeExpr::U16 => "uint16_t".into(),
        TypeExpr::U32 => "uint32_t".into(),
        TypeExpr::U64 => "uint64_t".into(),
        TypeExpr::F32 => "float".into(),
        TypeExpr::F64 => "double".into(),
        TypeExpr::Named(name) => format!("clevis_{}", snake(name)),
        TypeExpr::List(inner) => {
            let inner_ty = c_type(inner, field_path, helpers);
            let helper = format!("clevis_{}_list", field_path);
            helpers.push(format!(
                "typedef struct {{ {inner_ty} *items; size_t len; }} {helper};\n"
            ));
            helper
        }
        TypeExpr::Option(inner) => {
            let inner_ty = c_type(inner, field_path, helpers);
            let helper = format!("clevis_{}_option", field_path);
            helpers.push(format!(
                "typedef struct {{ bool has_value; {inner_ty} value; }} {helper};\n"
            ));
            helper
        }
    }
}

fn c_struct_order(ir: &IdlIr) -> Vec<usize> {
    let mut deps: HashMap<usize, Vec<usize>> = HashMap::new();
    let names: HashMap<&str, usize> = ir
        .types
        .iter()
        .enumerate()
        .map(|(index, ty)| (ty.name.as_str(), index))
        .collect();
    for (index, ty) in ir.types.iter().enumerate() {
        let mut list = Vec::new();
        for field in &ty.fields {
            let expr = TypeExpr::parse(&field.ty).unwrap_or(TypeExpr::Bytes);
            let mut refs = Vec::new();
            expr.named_refs(&mut refs);
            for name in refs {
                if let Some(dep) = names.get(name.as_str()) {
                    list.push(*dep);
                }
            }
        }
        deps.insert(index, list);
    }
    let mut visited = HashSet::new();
    let mut order = Vec::new();
    fn visit(
        index: usize,
        deps: &HashMap<usize, Vec<usize>>,
        visiting: &mut HashSet<usize>,
        visited: &mut HashSet<usize>,
        order: &mut Vec<usize>,
    ) {
        if visited.contains(&index) || visiting.contains(&index) {
            return;
        }
        visiting.insert(index);
        if let Some(list) = deps.get(&index) {
            for dep in list {
                visit(*dep, deps, visiting, visited, order);
            }
        }
        visiting.remove(&index);
        visited.insert(index);
        order.push(index);
    }
    let mut visiting = HashSet::new();
    for index in 0..ir.types.len() {
        visit(index, &deps, &mut visiting, &mut visited, &mut order);
    }
    order
}

fn generate_c(ir: &IdlIr, mode: &str, package: &str) -> Vec<(String, String)> {
    let guard = format!("CLEVIS_{}_SDK_H", package.to_uppercase());
    let mut header = String::new();
    header.push_str("/* @generated by clevis sdk generate. Do not edit manually. */\n");
    header.push_str(&format!("#ifndef {guard}\n#define {guard}\n\n"));
    header.push_str("#include <stdbool.h>\n#include <stddef.h>\n#include <stdint.h>\n\n");
    header.push_str("typedef struct { uint8_t *data; size_t len; } clevis_bytes;\n\n");
    header.push_str(&format!(
        "#define CLEVIS_PLUGIN_ID {:?}\n#define CLEVIS_PLUGIN_VERSION {:?}\n#define CLEVIS_PLUGIN_DESCRIPTION {:?}\n#define CLEVIS_INTERFACE_HASH UINT64_C(0x{})\n#define CLEVIS_STATE_SCHEMA {}\n\n",
        ir.plugin_id, ir.version, ir.description, ir.interface_hash, ir.state_schema
    ));
    let order = c_struct_order(ir);
    for index in order {
        let ty = &ir.types[index];
        let mut helpers = Vec::new();
        let mut fields = Vec::new();
        for field in &ty.fields {
            let expr = TypeExpr::parse(&field.ty).unwrap_or(TypeExpr::Bytes);
            let path = format!("{}_{}", snake(&ty.name), snake(&field.name));
            let c_ty = c_type(&expr, &path, &mut helpers);
            fields.push(format!("    {c_ty} {};", field.name));
        }
        for helper in helpers {
            header.push_str(&helper);
        }
        header.push_str(&format!("typedef struct clevis_{} {{\n", snake(&ty.name)));
        for field in fields {
            header.push_str(&field);
            header.push('\n');
        }
        header.push_str(&format!("}} clevis_{};\n\n", snake(&ty.name)));
    }
    header.push_str("typedef int (*clevis_transport_call)(void *ctx, const char *service, const char *method, const uint8_t *input, size_t input_len, uint8_t *output, size_t output_cap, size_t *output_len);\n\n");
    if mode == "client" || mode == "both" || mode == "server" {
        for provide in &ir.provides {
            let macro_name = format!(
                "CLEVIS_PATH_{}",
                provide
                    .path
                    .to_uppercase()
                    .replace(|c: char| !c.is_ascii_alphanumeric(), "_")
            );
            header.push_str(&format!("#define {macro_name} {:?}\n", provide.path));
            header.push_str(&format!(
                "#define {macro_name}_DESCRIPTION {:?}\n",
                provide.description
            ));
        }
        header.push('\n');
    }
    if mode == "client" || mode == "both" {
        for import in &ir.imports {
            let macro_name = format!(
                "CLEVIS_IMPORT_{}",
                import
                    .path
                    .to_uppercase()
                    .replace(|c: char| !c.is_ascii_alphanumeric(), "_")
                    .trim_matches('_')
            );
            header.push_str(&format!("#define {macro_name} {:?}\n", import.path));
            header.push_str(&format!(
                "#define {macro_name}_DESCRIPTION {:?}\n",
                import.description
            ));
        }
        header.push('\n');
        for import in &ir.imports {
            for method in &import.methods {
                header.push_str(&format!(
                    "int clevis_client_{}_{}(clevis_transport_call call, void *ctx, const uint8_t *payload, size_t payload_len, uint8_t *reply, size_t reply_cap, size_t *reply_len);\n",
                    package, snake(&method.name)
                ));
            }
        }
        header.push('\n');
    }
    if mode == "server" || mode == "both" {
        header.push_str("typedef int (*clevis_server_dispatch)(void *ctx, const char *service, const char *method, const uint8_t *input, size_t input_len, uint8_t *output, size_t output_cap, size_t *output_len);\n\n");
    }
    header.push_str(&format!("#endif /* {guard} */\n"));

    let mut files = vec![(format!("include/{package}.h"), header)];
    if mode == "client" || mode == "both" {
        let mut source = String::new();
        source.push_str("/* @generated by clevis sdk generate. Do not edit manually. */\n");
        source.push_str(&format!("#include \"{package}.h\"\n\n"));
        for import in &ir.imports {
            for method in &import.methods {
                source.push_str(&format!(
                    "int clevis_client_{}_{}(clevis_transport_call call, void *ctx, const uint8_t *payload, size_t payload_len, uint8_t *reply, size_t reply_cap, size_t *reply_len) {{\n    if (!call) return -1;\n    return call(ctx, {:?}, {:?}, payload, payload_len, reply, reply_cap, reply_len);\n}}\n\n",
                    package, snake(&method.name), import.path, method.name
                ));
            }
        }
        files.push((format!("src/{package}.c"), source));
    }
    files
}
