use super::*;

#[test]
fn parses_concise_plugin_clevis() {
    let text = r#"
plugin plugin-a 0.1.0
description Test plugin for manifest tests
mount /demo/a
priority 7
concurrency 4

import /demo/b 1 {
  description Test imported interface
  ping
}

provide /demo/a 1 {
  description Test provided interface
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
description Test plugin for manifest tests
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
  description Test provided interface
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
description Test plugin for manifest tests
mount /demo
backend process
build cargo
artifact target/release/libdemo.so

import /upstream 2 optional {
  description Test imported interface
  rpc ping(bytes) -> bytes
  stream watch(bytes) -> stream bytes
  subscribe changes(bytes)
}

provide /demo 1 {
  description Test provided interface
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
description Test plugin for manifest tests
mount /demo/a
provide /demo/a 1 {
  description Test provided interface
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
description Test plugin for manifest tests
mount /demo
state 1
provide /demo 1 {
  description Test provided interface
  rpc ping(bytes) -> bytes
}
",
    )
    .unwrap();
    let same = Manifest::parse(
        "plugin demo 1.0.0
description Test plugin for manifest tests
mount /elsewhere
state 1
concurrency 4
provide /demo 1 {
  description Test provided interface
  rpc ping(bytes) -> bytes
}
",
    )
    .unwrap();
    assert_eq!(base.interface_hash(), same.interface_hash());
    let changed = Manifest::parse(
        "plugin demo 1.0.0
description Test plugin for manifest tests
mount /demo
state 1
provide /demo 1 {
  description Test provided interface
  rpc ping(string) -> bytes
}
",
    )
    .unwrap();
    assert_ne!(base.interface_hash(), changed.interface_hash());
}

#[test]
fn parses_initial_and_close_lifecycle_blocks() {
    let manifest = Manifest::parse(
        "plugin lifecycle-demo 0.1.0
description Test plugin with lifecycle interfaces
mount /demo/lifecycle
initial {
  description Plugin-defined initialization interface called externally
  rpc bootstrap(bytes) -> bytes
  rpc seed(bytes) -> bytes
  rpc initial(bytes) -> bytes
}
close {
  description Graceful shutdown hook called before the plugin is retired
  rpc close(bytes) -> bytes
}
",
    )
    .unwrap();
    assert_eq!(
        manifest.service_paths(),
        vec![
            "/common/initial/lifecycle-demo".to_string(),
            "/common/close/lifecycle-demo".to_string()
        ]
    );
    let initial = &manifest.provides[0];
    assert_eq!(
        initial.description,
        "Plugin-defined initialization interface called externally"
    );
    assert_eq!(initial.methods.len(), 3);
    assert_eq!(initial.methods[0].name, "bootstrap");
    assert_eq!(initial.methods[2].name, "initial");
    let close = &manifest.provides[1];
    assert_eq!(close.methods.len(), 1);
    assert_eq!(close.methods[0].name, "close");
    assert_eq!(close.methods[0].kind, MethodKind::Rpc);
}

#[test]
fn rejects_misplaced_or_malformed_lifecycle_blocks() {
    let foreign_initial = Manifest::parse(
        "plugin demo 0.1.0
description Test plugin
provide /initial/other 1 {
  description Wrong owner
  rpc bootstrap(bytes) -> bytes
}
",
    )
    .unwrap_err();
    assert!(foreign_initial
        .to_string()
        .contains("initial interface must use /common/initial/demo"));

    let foreign_close = Manifest::parse(
        "plugin demo 0.1.0
description Test plugin
provide /close/other 1 {
  description Wrong owner
  rpc close(bytes) -> bytes
}
",
    )
    .unwrap_err();
    assert!(foreign_close
        .to_string()
        .contains("close interface must use /common/close/demo"));

    let empty_initial = Manifest::parse(
        "plugin demo 0.1.0
description Test plugin
initial {
  description Empty initialization interface
}
",
    )
    .unwrap_err();
    assert!(empty_initial.to_string().contains("at least one method"));

    let wrong_initial = Manifest::parse(
        "plugin demo 0.1.0
description Test plugin
initial {
  description Wrong standard initial signature
  rpc initial(string) -> bytes
}
",
    )
    .unwrap_err();
    assert!(wrong_initial
        .to_string()
        .contains("standard initial hook requires rpc initial(bytes) -> bytes"));

    let wrong_close = Manifest::parse(
        "plugin demo 0.1.0
description Test plugin
close {
  description Wrong close signature
  rpc shutdown(bytes) -> bytes
}
",
    )
    .unwrap_err();
    assert!(wrong_close
        .to_string()
        .contains("rpc close(bytes) -> bytes"));

    let duplicate = Manifest::parse(
        "plugin demo 0.1.0
description Test plugin
initial {
  description First
  rpc bootstrap(bytes) -> bytes
}
initial {
  description Second
  rpc bootstrap(bytes) -> bytes
}
",
    )
    .unwrap_err();
    assert!(duplicate.to_string().contains("duplicate initial block"));

    let late = Manifest::parse(
        "initial {
  description Too early
  rpc bootstrap(bytes) -> bytes
}
plugin demo 0.1.0
description Test plugin
",
    )
    .unwrap_err();
    assert!(late.to_string().contains("after the plugin declaration"));

    let reserved_mount = Manifest::parse(
        "plugin demo 0.1.0
description Test plugin
mount /initial/demo
",
    )
    .unwrap_err();
    assert!(reserved_mount
        .to_string()
        .contains("reserved for lifecycle"));
}

#[test]
fn rejects_unknown_and_recursive_types() {
    let unknown = Manifest::parse(
        "plugin demo 1.0
description Test plugin for manifest tests
struct A {
  x: Missing
}
provide /a 1 {
  description Test provided interface
  rpc ping(bytes) -> bytes
}
",
    )
    .unwrap_err();
    assert!(unknown.to_string().contains("unknown struct type"));

    let recursive = Manifest::parse(
        "plugin demo 1.0
description Test plugin for manifest tests
struct A {
  b: B
}
struct B {
  a: A
}
provide /a 1 {
  description Test provided interface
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
description Test plugin for manifest tests
struct A {
  x: string
  x: u32
}
provide /a 1 {
  description Test provided interface
  rpc ping(bytes) -> bytes
}
",
    )
    .unwrap_err();
    assert!(duplicate_field.to_string().contains("duplicate field"));

    let duplicate_type = Manifest::parse(
        "plugin demo 1.0
description Test plugin for manifest tests
struct A {
  x: string
}
struct A {
  y: string
}
provide /a 1 {
  description Test provided interface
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
description Test plugin for manifest tests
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
description Test plugin for manifest tests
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
description Test plugin for manifest tests
concurrency 0
",
    )
    .unwrap_err();
    assert!(error.to_string().contains("concurrency"));
    let error = Manifest::parse(
        "plugin demo 1.0
description Test plugin for manifest tests
backend container
",
    )
    .unwrap_err();
    assert!(error.to_string().contains("unsupported backend"));
}

#[test]
fn requires_plugin_and_interface_descriptions() {
    let missing_plugin = Manifest::parse(
            "plugin demo 1.0\nmount /demo\nprovide /demo 1 {\n  description Demo interface\n  rpc ping(bytes) -> bytes\n}\n",
        )
        .unwrap_err();
    assert!(missing_plugin
        .to_string()
        .contains("plugin description is required"));
    let missing_provide = Manifest::parse(
            "plugin demo 1.0\ndescription Demo plugin\nmount /demo\nprovide /demo 1 {\n  rpc ping(bytes) -> bytes\n}\n",
        )
        .unwrap_err();
    assert!(missing_provide
        .to_string()
        .contains("provide /demo: description is required"));
    let missing_import = Manifest::parse(
            "plugin demo 1.0\ndescription Demo plugin\nmount /demo\nimport /up 1 {\n  rpc ping(bytes) -> bytes\n}\n",
        )
        .unwrap_err();
    assert!(missing_import
        .to_string()
        .contains("import /up: description is required"));
    let quoted = Manifest::parse(
            "plugin demo 1.0\ndescription \"Quoted plugin description\"\nprovide /demo 1 {\n  description 'Interface description'\n  rpc ping(bytes) -> bytes\n}\n",
        )
        .unwrap();
    assert_eq!(quoted.plugin.description, "Quoted plugin description");
    assert_eq!(quoted.provides[0].description, "Interface description");
}

#[test]
fn rejects_control_characters_in_descriptions() {
    let error = Manifest::parse(
        "plugin demo 1.0\ndescription Demo\u{7}plugin\nprovide /demo 1 {\n  description Demo interface\n  rpc ping(bytes) -> bytes\n}\n",
    )
    .unwrap_err();
    assert!(error.to_string().contains("control characters"), "{error}");

    let error = Manifest::parse(
        "plugin demo 1.0\ndescription Demo plugin\nimport /up 1 {\n  description Up\u{1b}stream\n  ping\n}\n",
    )
    .unwrap_err();
    assert!(error.to_string().contains("control characters"), "{error}");

    // Format characters need a unicode escape that generated C/Go/Python
    // literals cannot carry.
    let error = Manifest::parse(
        "plugin demo 1.0\ndescription Demo\u{200b}plugin\nprovide /demo 1 {\n  description Demo interface\n  rpc ping(bytes) -> bytes\n}\n",
    )
    .unwrap_err();
    assert!(error.to_string().contains("control characters"), "{error}");
}

#[test]
fn parses_bundle_manifest_in_listed_order() {
    let manifest = BundleManifest::parse(
        r#"
bundle clevis-banana 0.1.0
description Banana agent plugin bundle
plugins {
  plugins/agent/context
  ./plugins/agent/model/
  # comments and blank lines are ignored
  plugins/agent/ui
}
"#,
    )
    .unwrap();
    assert_eq!(manifest.bundle.id, "clevis-banana");
    assert_eq!(manifest.bundle.version, "0.1.0");
    assert_eq!(manifest.bundle.description, "Banana agent plugin bundle");
    assert_eq!(
        manifest.plugins,
        vec![
            "plugins/agent/context".to_string(),
            "plugins/agent/model".to_string(),
            "plugins/agent/ui".to_string(),
        ]
    );
    assert_eq!(normalize_bundle_plugin_path("a//b/./c/").unwrap(), "a/b/c");
}

#[test]
fn parses_bundle_with_quoted_description_and_comment() {
    let manifest = BundleManifest::parse(
        "bundle demo-bundle 1.2.3 # inline comment\ndescription \"Quoted bundle description\"\nplugins {\n  plugins/a # plugin a\n}\n",
    )
    .unwrap();
    assert_eq!(manifest.bundle.id, "demo-bundle");
    assert_eq!(manifest.bundle.version, "1.2.3");
    assert_eq!(manifest.bundle.description, "Quoted bundle description");
    assert_eq!(manifest.plugins, vec!["plugins/a".to_string()]);
}

#[test]
fn rejects_incomplete_bundle_manifests() {
    let missing_bundle =
        BundleManifest::parse("description Demo bundle\nplugins {\n  plugins/a\n}\n").unwrap_err();
    assert!(missing_bundle
        .to_string()
        .contains("bundle declaration is required"));

    let missing_description =
        BundleManifest::parse("bundle demo 0.1.0\nplugins {\n  plugins/a\n}\n").unwrap_err();
    assert!(missing_description
        .to_string()
        .contains("bundle description is required"));

    let missing_plugins =
        BundleManifest::parse("bundle demo 0.1.0\ndescription Demo bundle\n").unwrap_err();
    assert!(missing_plugins
        .to_string()
        .contains("bundle must list at least one plugin"));

    let empty_plugins =
        BundleManifest::parse("bundle demo 0.1.0\ndescription Demo bundle\nplugins {\n}\n")
            .unwrap_err();
    assert!(empty_plugins
        .to_string()
        .contains("bundle must list at least one plugin"));
}

#[test]
fn rejects_duplicate_bundle_declarations_and_entries() {
    let duplicate_bundle = BundleManifest::parse(
        "bundle demo 0.1.0\nbundle demo 0.1.0\ndescription Demo bundle\nplugins {\n  plugins/a\n}\n",
    )
    .unwrap_err();
    assert!(duplicate_bundle
        .to_string()
        .contains("duplicate bundle declaration"));

    let duplicate_description = BundleManifest::parse(
        "bundle demo 0.1.0\ndescription First\ndescription Second\nplugins {\n  plugins/a\n}\n",
    )
    .unwrap_err();
    assert!(duplicate_description
        .to_string()
        .contains("duplicate bundle description"));

    let duplicate_block = BundleManifest::parse(
        "bundle demo 0.1.0\ndescription Demo\nplugins {\n  plugins/a\n}\nplugins {\n  plugins/b\n}\n",
    )
    .unwrap_err();
    assert!(duplicate_block
        .to_string()
        .contains("duplicate plugins block"));

    let duplicate_directory = BundleManifest::parse(
        "bundle demo 0.1.0\ndescription Demo\nplugins {\n  plugins/a\n  ./plugins/a/\n}\n",
    )
    .unwrap_err();
    assert!(duplicate_directory
        .to_string()
        .contains("duplicate plugin directory in bundle"));
}

#[test]
fn rejects_bundle_path_escapes_and_invalid_entries() {
    for (path, needle) in [
        ("/plugins/a", "plugin path must be relative"),
        ("C:/plugins/a", "plugin path must be relative"),
        ("plugins/../escape", "escapes bundle root"),
        ("plugins\\a", "separators"),
        ("plugins/a b", "whitespace"),
        (".", "must name a plugin directory"),
    ] {
        let text = format!("bundle demo 0.1.0\ndescription Demo\nplugins {{\n  {path}\n}}\n");
        let error = BundleManifest::parse(&text).unwrap_err().to_string();
        assert!(error.contains(needle), "path {path}: {error}");
    }
}

#[test]
fn rejects_malformed_bundle_syntax() {
    let invalid_id =
        BundleManifest::parse("bundle bad$id 0.1.0\ndescription Demo\nplugins {\n  plugins/a\n}\n")
            .unwrap_err();
    assert!(invalid_id.to_string().contains("invalid bundle id"));

    let description_in_block = BundleManifest::parse(
        "bundle demo 0.1.0\ndescription Demo\nplugins {\n  description Nope\n}\n",
    )
    .unwrap_err();
    assert!(description_in_block
        .to_string()
        .contains("description is not allowed inside plugins block"));

    let unclosed =
        BundleManifest::parse("bundle demo 0.1.0\ndescription Demo\nplugins {\n  plugins/a\n")
            .unwrap_err();
    assert!(unclosed.to_string().contains("unclosed plugins block"));

    let stray_brace =
        BundleManifest::parse("bundle demo 0.1.0\ndescription Demo\n}\n").unwrap_err();
    assert!(stray_brace.to_string().contains("unexpected }"));

    let control = BundleManifest::parse(
        "bundle demo 0.1.0\ndescription Demo\u{7}bundle\nplugins {\n  plugins/a\n}\n",
    )
    .unwrap_err();
    assert!(control.to_string().contains("control characters"));
}

#[test]
fn parses_layer_with_vkernel_default_and_rejects_invalid_values() {
    let legacy = Manifest::parse(
        "plugin legacy 0.1.0
description Legacy manifest without layer
mount /demo/legacy
provide /demo/legacy 1 {
  description Legacy service
  rpc ping(bytes) -> bytes
}
",
    )
    .unwrap();
    assert_eq!(legacy.plugin.layer, Layer::VKernel);
    assert!(legacy.plugin.requires.is_empty());

    for (text, expected) in [
        ("v-kernel", Layer::VKernel),
        ("kernel-public", Layer::KernelPublic),
        ("kernel-internal", Layer::KernelInternal),
    ] {
        let manifest = Manifest::parse(&format!(
            "plugin demo 0.1.0\ndescription Layer test\nlayer {text}\nmount /demo\nprovide /demo 1 {{\n  description Demo\n  rpc ping(bytes) -> bytes\n}}\n"
        ))
        .unwrap();
        assert_eq!(manifest.plugin.layer, expected);
        assert_eq!(expected.as_str(), text);
        assert_eq!(Layer::parse(text), Some(expected));
    }

    let invalid_layer = Manifest::parse(
        "plugin demo 0.1.0
description Invalid layer
layer base-public
provide /demo 1 {
  description Demo
  rpc ping(bytes) -> bytes
}
",
    )
    .unwrap_err();
    assert!(invalid_layer
        .to_string()
        .contains("unsupported layer value"));

    let duplicate = Manifest::parse(
        "plugin demo 0.1.0
description Duplicate layer
layer v-kernel
layer kernel-internal
provide /demo 1 {
  description Demo
  rpc ping(bytes) -> bytes
}
",
    )
    .unwrap_err();
    assert!(duplicate.to_string().contains("duplicate layer directive"));

    let extra = Manifest::parse(
        "plugin demo 0.1.0
description Extra layer token
layer v-kernel extra
provide /demo 1 {
  description Demo
  rpc ping(bytes) -> bytes
}
",
    )
    .unwrap_err();
    assert!(extra
        .to_string()
        .contains("layer requires exactly one value"));
}

#[test]
fn parses_requires_kernel_for_vkernel_and_validates() {
    let manifest = Manifest::parse(
        "plugin storage 0.1.0
description Storage facade
mount /common/storage
layer v-kernel
requires kernel storage-data 1
requires kernel nexusdb 2
provide /common/storage 1 {
  description Storage facade
  rpc put(bytes) -> bytes
}
",
    )
    .unwrap();
    assert_eq!(manifest.plugin.layer, Layer::VKernel);
    assert_eq!(
        manifest.plugin.requires,
        vec![
            Requirement::new("storage-data", 1).unwrap(),
            Requirement::new("nexusdb", 2).unwrap()
        ]
    );
    assert_eq!(
        manifest.plugin.requires[0].to_string(),
        "kernel:storage-data@1"
    );

    let default_layer = Manifest::parse(
        "plugin facade 0.1.0
description Facade with default layer
requires kernel storage-data 1
provide /facade 1 {
  description Facade
  rpc ping(bytes) -> bytes
}
",
    )
    .unwrap();
    assert_eq!(default_layer.plugin.layer, Layer::VKernel);
    assert_eq!(default_layer.plugin.requires.len(), 1);

    let duplicate = Manifest::parse(
        "plugin facade 0.1.0
description Duplicate requires
requires kernel storage-data 1
requires kernel storage-data 2
provide /facade 1 {
  description Facade
  rpc ping(bytes) -> bytes
}
",
    )
    .unwrap_err();
    assert!(duplicate.to_string().contains("duplicate requires kernel"));

    for bad in [
        "requires storage-data 1",
        "requires kernel storage-data",
        "requires kernel storage-data 0",
        "requires kernel storage-data nope",
        "requires kernel /bad 1",
    ] {
        let error = Manifest::parse(&format!(
            "plugin facade 0.1.0\ndescription Bad requires\n{bad}\nprovide /facade 1 {{\n  description Facade\n  rpc ping(bytes) -> bytes\n}}\n"
        ))
        .unwrap_err();
        assert!(
            error.to_string().contains("requires")
                || error.to_string().contains("kernel")
                || error.to_string().contains("service id")
                || error.to_string().contains("API version"),
            "{bad}: {error}"
        );
    }

    for layer in ["kernel-public", "kernel-internal"] {
        let error = Manifest::parse(&format!(
            "plugin facade 0.1.0\ndescription Requires on {layer}\nlayer {layer}\nrequires kernel storage-data 1\nprovide /facade 1 {{\n  description Facade\n  rpc ping(bytes) -> bytes\n}}\n"
        ))
        .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("requires kernel is only valid for layer v-kernel plugins"),
            "{error}"
        );
    }
}

#[test]
fn layer_and_requires_do_not_change_interface_hash() {
    let base = Manifest::parse(
        "plugin demo 0.1.0
description Base
mount /demo
provide /demo 1 {
  description Demo
  rpc ping(bytes) -> bytes
}
",
    )
    .unwrap();
    let vkernel = Manifest::parse(
        "plugin demo 0.1.0
description With layer and requires
mount /demo
layer v-kernel
requires kernel storage-data 1
provide /demo 1 {
  description Demo
  rpc ping(bytes) -> bytes
}
",
    )
    .unwrap();
    let kernel_public = Manifest::parse(
        "plugin demo 0.1.0
description Kernel public
mount /demo
layer kernel-public
provide /demo 1 {
  description Demo
  rpc ping(bytes) -> bytes
}
",
    )
    .unwrap();
    assert_eq!(base.interface_hash(), vkernel.interface_hash());
    assert_eq!(base.interface_hash(), kernel_public.interface_hash());
}

#[test]
fn parses_direct_abi_declarations_and_includes_them_in_hash() {
    let base = r#"
plugin demo-direct 0.1.0
description Direct ABI plugin
layer v-kernel
backend native
provide /demo/direct 1 {
  description Direct service
  rpc call(bytes) -> bytes
}
"#;
    let without = Manifest::parse(base).unwrap();
    let text = format!(
        "{base}direct provide /demo/direct 1 abi 1 trust trusted-native symbol clevis_plugin_direct_v1
"
    );
    let manifest = Manifest::parse(&text).unwrap();
    assert_eq!(manifest.direct_provides.len(), 1);
    let spec = &manifest.direct_provides[0];
    assert_eq!(spec.path, "/demo/direct");
    assert_eq!(spec.api_version, 1);
    assert_eq!(spec.direct_abi_version, 1);
    assert_eq!(spec.trust, "trusted-native");
    assert_eq!(spec.symbol, "clevis_plugin_direct_v1");
    assert_ne!(manifest.interface_hash(), without.interface_hash());

    let consumer_text = r#"
plugin direct-consumer 0.1.0
description Direct consumer plugin
layer v-kernel
backend native
import /demo/direct 1 optional {
  description Direct import
  rpc call(bytes) -> bytes
}
direct import /demo/direct 1 abi 1 trust trusted-native optional
"#;
    let consumer = Manifest::parse(consumer_text).unwrap();
    assert_eq!(consumer.direct_imports.len(), 1);
    assert_eq!(consumer.direct_imports[0].path, "/demo/direct");
    assert!(consumer.direct_imports[0].required == false);
}

#[test]
fn rejects_invalid_direct_abi_declarations() {
    let cases = [
        // trust other than trusted-native
        ("provide /demo/direct 1 {\n  description Direct service\n  rpc call(bytes) -> bytes\n}\ndirect provide /demo/direct 1 abi 1 trust process symbol clevis_plugin_direct_v1\n", "unsupported trust"),
        // direct declaration on non-native backend
        ("backend process\nprovide /demo/direct 1 {\n  description Direct service\n  rpc call(bytes) -> bytes\n}\ndirect provide /demo/direct 1 abi 1 trust trusted-native symbol clevis_plugin_direct_v1\n", "require backend native"),
        // missing regular provide
        ("direct provide /demo/direct 1 abi 1 trust trusted-native symbol clevis_plugin_direct_v1\n", "matching provide"),
        // mismatched api version
        ("provide /demo/direct 1 {\n  description Direct service\n  rpc call(bytes) -> bytes\n}\ndirect provide /demo/direct 2 abi 1 trust trusted-native symbol clevis_plugin_direct_v1\n", "does not match"),
        // bad symbol
        ("provide /demo/direct 1 {\n  description Direct service\n  rpc call(bytes) -> bytes\n}\ndirect provide /demo/direct 1 abi 1 trust trusted-native symbol \"bad\"\n", "invalid direct symbol"),
        // malformed syntax
        ("direct provide /demo/direct 1 abi 1\n", "direct syntax"),
    ];
    for (body, expected) in cases {
        let text = format!(
            "plugin demo-direct 0.1.0\ndescription Direct ABI plugin\nlayer v-kernel\n{body}"
        );
        let error = Manifest::parse(&text).expect_err("expected rejection");
        assert!(
            error.to_string().contains(expected),
            "expected {expected:?} in {error}"
        );
    }

    // required flag must match import optional flag
    let mismatch = r#"
plugin direct-consumer 0.1.0
description Direct consumer plugin
layer v-kernel
backend native
import /demo/direct 1 optional {
  description Direct import
  rpc call(bytes) -> bytes
}
direct import /demo/direct 1 abi 1 trust trusted-native required
"#;
    let error = Manifest::parse(mismatch).expect_err("expected flag mismatch");
    assert!(error.to_string().contains("required flag must match"));

    let duplicate_provide = r#"
plugin demo-direct 0.1.0
description Direct ABI plugin
layer v-kernel
backend native
provide /demo/direct 1 {
  description Direct service
  rpc call(bytes) -> bytes
}
direct provide /demo/direct 1 abi 1 trust trusted-native symbol clevis_plugin_direct_v1
direct provide /demo/direct 1 abi 1 trust trusted-native symbol clevis_plugin_direct_v1
"#;
    let error = Manifest::parse(duplicate_provide).expect_err("duplicate direct provide");
    assert!(error.to_string().contains("duplicate direct provide"));

    let direct_lifecycle = r#"
plugin demo-direct 0.1.0
description Direct lifecycle conflict
layer v-kernel
backend native
provide /demo/direct 1 {
  description Direct service
  rpc call(bytes) -> bytes
}
direct provide /demo/direct 1 abi 1 trust trusted-native symbol clevis_plugin_direct_v1
initial {
  description Init
  rpc initial(bytes) -> bytes
}
"#;
    let error = Manifest::parse(direct_lifecycle).expect_err("direct + lifecycle");
    assert!(error
        .to_string()
        .contains("cannot be combined with initial/close"));
}
