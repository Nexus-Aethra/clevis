//! Idiomatic C++17 SDK generator.
//!
//! Layout (mirrors the C generator's `include/` + `src/` split):
//! - `include/{package}.hpp`: constants, `INTERFACES` metadata, structs,
//!   `Transport`, `Client` (client/both) and `ServerHandler` (server/both);
//! - `src/{package}.cpp`: out-of-line `Client` method definitions (client/both).
//!
//! The generated SDK is transport-agnostic: the caller implements
//! [`Transport`] and passes it to [`Client`]; server integrators implement
//! [`ServerHandler`]. Structs are plain aggregate data models (the wire
//! encoding stays owned by the runtime, exactly like the C/TS/Python/Go SDKs).
//! Like the C/TS/Python/Go clients, the generated C++ `Client` forwards raw
//! byte payloads and does not model async, streaming, or subscription RPCs.
//!
//! Standard-library types are emitted as `::std::...` so manifest type names
//! or package names such as `std` cannot shadow the global namespace.

use super::{c_struct_order, snake};
use crate::IdlIr;
use clevis_manifest::TypeExpr;
use std::collections::{HashMap, HashSet};

/// C++17 keywords plus a few C++20 keywords/contextual words that are safe to
/// reject defensively. Any identifier colliding with one gets a trailing `_`.
const CPP_KEYWORDS: &[&str] = &[
    "alignas",
    "alignof",
    "and",
    "and_eq",
    "asm",
    "auto",
    "bitand",
    "bitor",
    "bool",
    "break",
    "case",
    "catch",
    "char",
    "char8_t",
    "char16_t",
    "char32_t",
    "class",
    "compl",
    "concept",
    "const",
    "consteval",
    "constexpr",
    "constinit",
    "const_cast",
    "continue",
    "co_await",
    "co_return",
    "co_yield",
    "decltype",
    "default",
    "delete",
    "do",
    "double",
    "dynamic_cast",
    "else",
    "enum",
    "explicit",
    "export",
    "extern",
    "false",
    "float",
    "for",
    "friend",
    "goto",
    "if",
    "inline",
    "int",
    "long",
    "mutable",
    "namespace",
    "new",
    "noexcept",
    "not",
    "not_eq",
    "nullptr",
    "operator",
    "or",
    "or_eq",
    "private",
    "protected",
    "public",
    "register",
    "reinterpret_cast",
    "requires",
    "return",
    "short",
    "signed",
    "sizeof",
    "static",
    "static_assert",
    "static_cast",
    "struct",
    "switch",
    "template",
    "this",
    "thread_local",
    "throw",
    "true",
    "try",
    "typedef",
    "typeid",
    "typename",
    "union",
    "unsigned",
    "using",
    "virtual",
    "void",
    "volatile",
    "wchar_t",
    "while",
    "xor",
    "xor_eq",
];

/// Convert a manifest identifier into a valid C++ identifier, appending `_`
/// for keywords and sanitizing any unexpected characters.
fn cpp_ident(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut first = true;
    for ch in raw.chars() {
        if ch.is_ascii_alphabetic() || ch == '_' || (!first && ch.is_ascii_digit()) {
            out.push(ch);
        } else {
            out.push('_');
        }
        first = false;
    }
    // Collapse repeated underscores: identifiers containing `__` (anywhere) or
    // starting with `_` plus an uppercase letter are reserved in C++.
    let mut collapsed = String::with_capacity(out.len());
    let mut prev_underscore = false;
    for ch in out.chars() {
        if ch == '_' {
            if !prev_underscore {
                collapsed.push('_');
            }
            prev_underscore = true;
        } else {
            collapsed.push(ch);
            prev_underscore = false;
        }
    }
    let mut out = collapsed;
    if out.is_empty() {
        out.push('_');
    } else if out.starts_with(|c: char| c.is_ascii_digit()) {
        out.insert(0, '_');
    }
    if out.starts_with('_') {
        out.insert_str(0, "id");
    }
    if CPP_KEYWORDS.contains(&out.as_str()) {
        out.push('_');
    }
    out
}

/// Render a UTF-8 string as a C++ string literal. Control characters use
/// exactly three octal digits so the escape cannot swallow a following digit.
fn cpp_string(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for ch in value.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 || (c as u32) == 0x7f => {
                out.push_str(&format!("\\{:03o}", c as u32));
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Upper-case path slug used in constant names, e.g. `/common/registry` ->
/// `COMMON_REGISTRY`.
fn slug(path: &str) -> String {
    let mut out = String::new();
    for ch in path.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_uppercase());
        } else {
            out.push('_');
        }
    }
    let trimmed = out.trim_matches('_').to_string();
    if trimmed.is_empty() {
        "ROOT".to_string()
    } else {
        trimmed
    }
}

/// Return `base` when it is unused, otherwise `base_2`, `base_3`, ...
/// If `base` already ends with `_`, append the suffix directly so we never
/// introduce a reserved double underscore (e.g. `class_` -> `class_2`).
fn unique_name(base: String, used: &mut HashSet<String>) -> String {
    if used.insert(base.clone()) {
        return base;
    }
    let mut suffix = 2;
    loop {
        let candidate = if base.ends_with('_') {
            format!("{base}{suffix}")
        } else {
            format!("{base}_{suffix}")
        };
        if used.insert(candidate.clone()) {
            return candidate;
        }
        suffix += 1;
    }
}

fn cpp_type(expr: &TypeExpr, type_names: &HashMap<String, String>) -> String {
    match expr {
        TypeExpr::Bytes => "::std::vector<::std::uint8_t>".to_string(),
        TypeExpr::String => "::std::string".to_string(),
        TypeExpr::Bool => "bool".to_string(),
        TypeExpr::I8 => "::std::int8_t".to_string(),
        TypeExpr::I16 => "::std::int16_t".to_string(),
        TypeExpr::I32 => "::std::int32_t".to_string(),
        TypeExpr::I64 => "::std::int64_t".to_string(),
        TypeExpr::U8 => "::std::uint8_t".to_string(),
        TypeExpr::U16 => "::std::uint16_t".to_string(),
        TypeExpr::U32 => "::std::uint32_t".to_string(),
        TypeExpr::U64 => "::std::uint64_t".to_string(),
        TypeExpr::F32 => "float".to_string(),
        TypeExpr::F64 => "double".to_string(),
        TypeExpr::Named(name) => type_names
            .get(name)
            .cloned()
            .unwrap_or_else(|| cpp_ident(name)),
        TypeExpr::List(inner) => format!("::std::vector<{}>", cpp_type(inner, type_names)),
        TypeExpr::Option(inner) => format!("::std::optional<{}>", cpp_type(inner, type_names)),
    }
}

#[derive(Debug, Clone)]
struct PathConst {
    name: String,
    description_name: String,
    path: String,
    description: String,
}

#[derive(Debug, Clone)]
struct ClientMethod {
    decl_name: String,
    service_const: String,
    method_name: String,
}

pub(super) fn generate_cpp(
    ir: &IdlIr,
    mode: &str,
    package: &str,
    transport: &str,
) -> Vec<(String, String)> {
    let include_client = mode == "client" || mode == "both";
    let include_server = mode == "server" || mode == "both";
    let namespace = cpp_ident(package);
    let mut guard_package = String::new();
    let mut prev_underscore = false;
    for ch in package.chars() {
        if ch.is_ascii_alphanumeric() {
            guard_package.push(ch.to_ascii_uppercase());
            prev_underscore = false;
        } else if !prev_underscore && !guard_package.is_empty() {
            guard_package.push('_');
            prev_underscore = true;
        }
    }
    let guard_package = guard_package.trim_end_matches('_');
    let guard = format!(
        "CLEVIS_{}_SDK_HPP",
        if guard_package.is_empty() {
            "PACKAGE"
        } else {
            guard_package
        }
    );

    // Names reserved at namespace scope by the generator itself.
    let mut used = HashSet::new();
    for fixed in [
        "PLUGIN_ID",
        "PLUGIN_VERSION",
        "PLUGIN_DESCRIPTION",
        "INTERFACE_HASH",
        "STATE_SCHEMA",
        "PACKAGE_NAME",
        "INTERFACES",
        "InterfaceInfo",
        "Transport",
        "Client",
        "ServerHandler",
    ] {
        used.insert(fixed.to_string());
    }

    let mut import_consts: Vec<PathConst> = Vec::new();
    let mut provide_consts: Vec<PathConst> = Vec::new();

    if include_client {
        for import in &ir.imports {
            let path_slug = slug(&import.path);
            let name = unique_name(format!("IMPORT_{path_slug}_PATH"), &mut used);
            let description_name =
                unique_name(format!("IMPORT_{path_slug}_DESCRIPTION"), &mut used);
            import_consts.push(PathConst {
                name,
                description_name,
                path: import.path.clone(),
                description: import.description.clone(),
            });
        }
    }
    if include_server {
        for provide in &ir.provides {
            let path_slug = slug(&provide.path);
            let name = unique_name(format!("PROVIDE_{path_slug}_PATH"), &mut used);
            let description_name =
                unique_name(format!("PROVIDE_{path_slug}_DESCRIPTION"), &mut used);
            provide_consts.push(PathConst {
                name,
                description_name,
                path: provide.path.clone(),
                description: provide.description.clone(),
            });
        }
    }

    // Resolve struct names against reserved identifiers and each other, then
    // emit in dependency order so `list<Named>` / `option<Named>` value members
    // never reference an incomplete type.
    let mut type_names: HashMap<String, String> = HashMap::new();
    for ty in &ir.types {
        let resolved = unique_name(cpp_ident(&ty.name), &mut used);
        type_names.insert(ty.name.clone(), resolved);
    }

    // Resolve Client method names: duplicate RPC names across imports get an
    // import-slug suffix instead of producing duplicate member functions.
    let mut client_methods: Vec<ClientMethod> = Vec::new();
    if include_client {
        let mut method_used: HashSet<String> = ["transport_ref_".to_string(), "Client".to_string()]
            .into_iter()
            .collect();
        for (import_index, import) in ir.imports.iter().enumerate() {
            let service_const = import_consts[import_index].name.clone();
            let import_slug = snake(&import.path);
            for method in &import.methods {
                let base = cpp_ident(&method.name);
                let decl_name = if method_used.contains(&base) {
                    let suffixed = if base.ends_with('_') {
                        format!("{base}{import_slug}")
                    } else {
                        format!("{base}_{import_slug}")
                    };
                    unique_name(suffixed, &mut method_used)
                } else {
                    unique_name(base, &mut method_used)
                };
                client_methods.push(ClientMethod {
                    decl_name,
                    service_const: service_const.clone(),
                    method_name: method.name.clone(),
                });
            }
        }
    }

    let mut header = String::new();
    header.push_str("// @generated by clevis sdk generate. Do not edit manually.\n");
    header.push_str(&format!("#ifndef {guard}\n#define {guard}\n\n"));
    header.push_str(
        "#include <cstdint>\n#include <optional>\n#include <string>\n#include <vector>\n\n",
    );
    header.push_str("namespace clevis {\nnamespace sdk {\n");
    header.push_str(&format!("namespace {namespace} {{\n\n"));

    header.push_str(&format!(
        "inline constexpr const char* PLUGIN_ID = {};\n",
        cpp_string(&ir.plugin_id)
    ));
    header.push_str(&format!(
        "inline constexpr const char* PLUGIN_VERSION = {};\n",
        cpp_string(&ir.version)
    ));
    header.push_str(&format!(
        "inline constexpr const char* PLUGIN_DESCRIPTION = {};\n",
        cpp_string(&ir.description)
    ));
    header.push_str(&format!(
        "inline constexpr ::std::uint64_t INTERFACE_HASH = 0x{}ULL;\n",
        ir.interface_hash
    ));
    header.push_str(&format!(
        "inline constexpr ::std::uint32_t STATE_SCHEMA = {}u;\n",
        ir.state_schema
    ));
    header.push_str(&format!(
        "inline constexpr const char* PACKAGE_NAME = {};\n\n",
        cpp_string(package)
    ));

    header.push_str("struct InterfaceInfo {\n");
    header.push_str("  ::std::string path;\n");
    header.push_str("  ::std::uint32_t version = 0u;\n");
    header.push_str("  ::std::string direction;\n");
    header.push_str("  ::std::string description;\n");
    header.push_str("};\n\n");
    if ir.provides.is_empty() && ir.imports.is_empty() {
        header.push_str("inline const ::std::vector<InterfaceInfo> INTERFACES = {};\n\n");
    } else {
        header.push_str("inline const ::std::vector<InterfaceInfo> INTERFACES = {\n");
        for provide in &ir.provides {
            header.push_str(&format!(
                "  InterfaceInfo{{{}, {}u, \"provide\", {}}},\n",
                cpp_string(&provide.path),
                provide.version,
                cpp_string(&provide.description)
            ));
        }
        for import in &ir.imports {
            header.push_str(&format!(
                "  InterfaceInfo{{{}, {}u, \"import\", {}}},\n",
                cpp_string(&import.path),
                import.version,
                cpp_string(&import.description)
            ));
        }
        header.push_str("};\n\n");
    }

    let order = c_struct_order(ir);
    for index in order {
        let ty = &ir.types[index];
        let struct_name = type_names
            .get(&ty.name)
            .cloned()
            .unwrap_or_else(|| cpp_ident(&ty.name));
        header.push_str(&format!("struct {struct_name} {{\n"));
        let mut field_used = HashSet::new();
        for field in &ty.fields {
            let field_name = unique_name(cpp_ident(&field.name), &mut field_used);
            let expr = TypeExpr::parse(&field.ty).unwrap_or(TypeExpr::Bytes);
            let field_type = cpp_type(&expr, &type_names);
            header.push_str(&format!("  {field_type} {field_name} = {{}};\n"));
        }
        header.push_str("};\n\n");
    }

    header.push_str("class Transport {\n");
    header.push_str(" public:\n");
    header.push_str("  virtual ~Transport() = default;\n");
    header.push_str("  virtual ::std::vector<::std::uint8_t> call(\n");
    header.push_str("      const ::std::string& service,\n");
    header.push_str("      const ::std::string& method,\n");
    header.push_str("      const ::std::vector<::std::uint8_t>& payload) = 0;\n");
    header.push_str("};\n\n");

    if include_client {
        for const_ref in &import_consts {
            header.push_str(&format!(
                "inline constexpr const char* {} = {};\n",
                const_ref.name,
                cpp_string(&const_ref.path)
            ));
            header.push_str(&format!(
                "inline constexpr const char* {} = {};\n\n",
                const_ref.description_name,
                cpp_string(&const_ref.description)
            ));
        }
        header.push_str("class Client {\n");
        header.push_str(" public:\n");
        header.push_str("  explicit Client(Transport& transport);\n\n");
        for method in &client_methods {
            header.push_str(&format!(
                "  ::std::vector<::std::uint8_t> {}(const ::std::vector<::std::uint8_t>& payload);\n",
                method.decl_name
            ));
        }
        header.push_str("\n private:\n");
        header.push_str("  Transport& transport_ref_;\n");
        header.push_str("};\n\n");
    }

    if include_server {
        for const_ref in &provide_consts {
            header.push_str(&format!(
                "inline constexpr const char* {} = {};\n",
                const_ref.name,
                cpp_string(&const_ref.path)
            ));
            header.push_str(&format!(
                "inline constexpr const char* {} = {};\n\n",
                const_ref.description_name,
                cpp_string(&const_ref.description)
            ));
        }
        header.push_str("class ServerHandler {\n");
        header.push_str(" public:\n");
        header.push_str("  virtual ~ServerHandler() = default;\n");
        header.push_str("  virtual ::std::vector<::std::uint8_t> handle(\n");
        header.push_str("      const ::std::string& service,\n");
        header.push_str("      const ::std::string& method,\n");
        header.push_str("      const ::std::vector<::std::uint8_t>& payload) = 0;\n");
        header.push_str("};\n\n");
    }

    header.push_str(&format!("}}  // namespace {namespace}\n"));
    header.push_str("}  // namespace sdk\n");
    header.push_str("}  // namespace clevis\n\n");
    header.push_str(&format!("#endif  // {guard}\n"));

    // The canonical ABI/bincode runtime is embedded once and emitted next to
    // the package header for every non-docs mode.
    let runtime_header = include_str!("../../templates/clevis_plugin.hpp").to_string();
    let mut files = vec![
        (format!("include/{package}.hpp"), header),
        ("include/clevis_plugin.hpp".to_string(), runtime_header),
    ];

    if include_client {
        let mut source = String::new();
        source.push_str("// @generated by clevis sdk generate. Do not edit manually.\n");
        source.push_str(&format!("#include \"{package}.hpp\"\n\n"));
        source.push_str("namespace clevis {\nnamespace sdk {\n");
        source.push_str(&format!("namespace {namespace} {{\n\n"));
        source.push_str("Client::Client(Transport& transport) : transport_ref_(transport) {}\n\n");
        for method in &client_methods {
            source.push_str(&format!(
                "::std::vector<::std::uint8_t> Client::{}(const ::std::vector<::std::uint8_t>& payload) {{\n",
                method.decl_name
            ));
            source.push_str(&format!(
                "  return transport_ref_.call({}, {}, payload);\n",
                method.service_const,
                cpp_string(&method.method_name)
            ));
            source.push_str("}\n\n");
        }
        source.push_str(&format!("}}  // namespace {namespace}\n"));
        source.push_str("}  // namespace sdk\n");
        source.push_str("}  // namespace clevis\n");
        files.push((format!("src/{package}.cpp"), source));
    }

    // A loadable in-process plugin entry point. `remote` transport deploys the
    // server surface elsewhere, so no local dlopen entry is generated.
    if include_server && transport != "remote" {
        let main_source = render_plugin_main(ir, &namespace, package);
        files.push(("src/plugin_main.cpp".to_string(), main_source));
    }

    files
}

/// Render `src/plugin_main.cpp`: a `Router`-backed `Plugin` subclass that
/// registers every provided interface/method as a bytes-to-bytes echo scaffold
/// (replace the handler bodies with real logic) and exports the v11 entry.
fn render_plugin_main(ir: &IdlIr, namespace: &str, package: &str) -> String {
    let mut out = String::new();
    out.push_str("// @generated by clevis sdk generate. Do not edit manually.\n");
    out.push_str("// Scaffold entry point: every provided method currently echoes its\n");
    out.push_str("// request payload. Replace the lambda bodies with real business logic.\n");
    out.push_str("#include \"clevis_plugin.hpp\"\n");
    out.push_str(&format!("#include \"{package}.hpp\"\n\n"));

    out.push_str("namespace {\n\n");
    out.push_str("class GeneratedPlugin : public clevis::plugin::Router {\n");
    out.push_str(" public:\n");
    out.push_str("  GeneratedPlugin(clevis::plugin::HostContext host,\n");
    out.push_str("                  const ::std::vector<::std::uint8_t>& config)\n");
    out.push_str("      : clevis::plugin::Router(::std::move(host)) {\n");
    out.push_str("    (void)config;\n");

    for provide in &ir.provides {
        let path_const = format!("PROVIDE_{}_PATH", slug(&provide.path));
        for method in &provide.methods {
            out.push_str(&format!(
                "    add(::clevis::sdk::{ns}::{const}, {method},\n",
                ns = namespace,
                const = path_const,
                method = cpp_string(&method.name)
            ));
            out.push_str("        [](const ::std::vector<::std::uint8_t>& payload)\n");
            out.push_str("            -> ::std::vector<::std::uint8_t> { return payload; });\n");
        }
    }

    out.push_str("  }\n");
    out.push_str("};\n\n");
    out.push_str("}  // namespace\n\n");

    out.push_str(&format!(
        "CLEVIS_PLUGIN_ENTRY(GeneratedPlugin, {}, {}, 0x{}ULL, {}u, \
         clevis::plugin::CAP_SYNC)\n",
        cpp_string(&ir.plugin_id),
        cpp_string(&ir.version),
        ir.interface_hash,
        ir.state_schema
    ));
    out
}
