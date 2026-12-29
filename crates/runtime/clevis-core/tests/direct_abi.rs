use clevis_abi::{
    ClevisDirectService, ClevisHostServices, DIRECT_STATUS_INVALID_ARGUMENT, DIRECT_STATUS_OK,
    DIRECT_STATUS_STALE_GENERATION,
};
use clevis_bridge_protocol::ExecutionTarget;
use clevis_core::{
    inspect_library, validate_direct_policy, validate_direct_policy_with_options, BackendKind,
    DirectError, DirectExecution, DirectLoadOptions, DirectRegistry,
};
use clevis_manifest::Manifest;
use clevis_trust::{artifact_hash_hex, TrustMode};
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Barrier, OnceLock};

const PROVIDER_ID: &str = "direct-calc-provider";
const CONSUMER_ID: &str = "direct-calc-consumer";
const PROVIDER_SERVICE: &str = "/test/direct/calc";
const CONSUMER_SERVICE: &str = "/test/direct/consumer";

fn provider_manifest_text() -> &'static str {
    r#"
plugin direct-calc-provider 0.1.0
description Direct ABI test provider
layer v-kernel
backend native
mount /test/direct
provide /test/direct/calc 1 {
  description Test direct calc service
  rpc add(bytes) -> bytes
}
direct provide /test/direct/calc 1 abi 1 trust trusted-native symbol clevis_plugin_direct_v1
"#
}

fn consumer_manifest_text() -> &'static str {
    r#"
plugin direct-calc-consumer 0.1.0
description Direct ABI test consumer
layer v-kernel
backend native
mount /test/direct
import /test/direct/calc 1 {
  description Test direct calc import
  rpc add(bytes) -> bytes
}
direct import /test/direct/calc 1 abi 1 trust trusted-native required
provide /test/direct/consumer 1 {
  description Test direct consumer service
  rpc call_add(bytes) -> bytes
}
direct provide /test/direct/consumer 1 abi 1 trust trusted-native symbol clevis_plugin_direct_v1
"#
}

struct FixturePaths {
    provider: PathBuf,
    provider_bad_abi: PathBuf,
    provider_bad_artifact: PathBuf,
    provider_bad_symbol: PathBuf,
    consumer: PathBuf,
}

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(3)
        .expect("workspace root")
        .to_path_buf()
}

fn compile_fixture(
    output: &Path,
    source: &Path,
    interface_hash: u64,
    plugin_id: &str,
    extra_defines: &[&str],
) {
    let workspace = workspace_root();
    let include_abi = workspace.join("crates/foundation/clevis-abi/include");
    let include_templates = workspace.join("crates/foundation/clevis-codegen/templates");
    let include_fixtures = workspace.join("crates/runtime/clevis-core/tests/fixtures");
    let cxx = std::env::var("CXX").unwrap_or_else(|_| "g++".to_string());
    let mut command = Command::new(&cxx);
    command
        .arg("-std=c++17")
        .arg("-O2")
        .arg("-shared")
        .arg("-fPIC")
        .arg("-fvisibility=hidden")
        .arg(format!("-I{}", include_abi.display()))
        .arg(format!("-I{}", include_templates.display()))
        .arg(format!("-I{}", include_fixtures.display()))
        .arg(format!("-DTEST_PLUGIN_ID=\"{plugin_id}\""))
        .arg("-DTEST_PLUGIN_VERSION=\"0.1.0\"")
        .arg(format!("-DTEST_INTERFACE_HASH=0x{interface_hash:016x}ULL"));
    for define in extra_defines {
        command.arg(define);
    }
    command.arg(source).arg("-o").arg(output);
    let status = command
        .status()
        .unwrap_or_else(|error| panic!("failed to launch {cxx}: {error}"));
    assert!(
        status.success(),
        "g++ failed compiling {}",
        source.display()
    );
}

fn fixtures() -> &'static FixturePaths {
    static FIXTURES: OnceLock<FixturePaths> = OnceLock::new();
    FIXTURES.get_or_init(|| {
        let workspace = workspace_root();
        let out_dir = workspace.join("target/direct-abi-fixtures");
        std::fs::create_dir_all(&out_dir).expect("create fixture output dir");
        let fixtures_dir = workspace.join("crates/runtime/clevis-core/tests/fixtures");
        let provider_src = fixtures_dir.join("direct_provider.cpp");
        let consumer_src = fixtures_dir.join("direct_consumer.cpp");
        let provider_hash = Manifest::parse(provider_manifest_text())
            .expect("provider manifest")
            .interface_hash();
        let consumer_hash = Manifest::parse(consumer_manifest_text())
            .expect("consumer manifest")
            .interface_hash();
        let provider = out_dir.join("libdirect_calc_provider.so");
        let provider_bad_abi = out_dir.join("libdirect_calc_provider_bad_abi.so");
        let provider_bad_artifact = out_dir.join("libdirect_calc_provider_bad_artifact.so");
        let provider_bad_symbol = out_dir.join("libdirect_calc_provider_bad_symbol.so");
        let consumer = out_dir.join("libdirect_calc_consumer.so");
        compile_fixture(&provider, &provider_src, provider_hash, PROVIDER_ID, &[]);
        compile_fixture(
            &provider_bad_abi,
            &provider_src,
            provider_hash,
            PROVIDER_ID,
            &["-DTEST_DIRECT_ABI_VERSION=2"],
        );
        compile_fixture(
            &provider_bad_artifact,
            &provider_src,
            provider_hash,
            PROVIDER_ID,
            &["-DTEST_EMBED_ARTIFACT_HASH=1"],
        );
        compile_fixture(
            &provider_bad_symbol,
            &provider_src,
            provider_hash,
            PROVIDER_ID,
            &["-DTEST_DIRECT_SYMBOL=wrong_direct_symbol"],
        );
        compile_fixture(&consumer, &consumer_src, consumer_hash, CONSUMER_ID, &[]);
        FixturePaths {
            provider,
            provider_bad_abi,
            provider_bad_artifact,
            provider_bad_symbol,
            consumer,
        }
    })
}

fn provider_manifest() -> Manifest {
    Manifest::parse(provider_manifest_text()).expect("parse provider manifest")
}

fn consumer_manifest() -> Manifest {
    Manifest::parse(consumer_manifest_text()).expect("parse consumer manifest")
}

fn native_options(path: &Path) -> DirectLoadOptions {
    DirectLoadOptions {
        expected_artifact_hash: Some(artifact_hash_hex(path).expect("hash fixture")),
        trust_mode: TrustMode::Permissive,
        ..DirectLoadOptions::default()
    }
}

fn cxx_available() -> bool {
    let cxx = std::env::var("CXX").unwrap_or_else(|_| "g++".to_string());
    Command::new(&cxx)
        .arg("--version")
        .output()
        .map(|output| output.status.success())
        .unwrap_or(false)
}

#[repr(C)]
struct TestDirectVtable {
    struct_size: u32,
    abi_version: u32,
    create: unsafe extern "C" fn(*const ClevisHostServices, *mut *mut c_void) -> i32,
    destroy: unsafe extern "C" fn(*mut c_void),
    add_i32: unsafe extern "C" fn(*mut c_void, i32, i32, *mut i32) -> i32,
    divide_i32: unsafe extern "C" fn(*mut c_void, i32, i32, *mut i32) -> i32,
    call_count: unsafe extern "C" fn(*mut c_void, *mut u64) -> i32,
    legacy_invoke_count: unsafe extern "C" fn(*mut c_void, *mut u64) -> i32,
    generation_check: unsafe extern "C" fn(*mut c_void, u64) -> i32,
    thread_checksum: unsafe extern "C" fn(*mut c_void, u64, *mut u64) -> i32,
}

#[repr(C)]
struct TestConsumerVtable {
    struct_size: u32,
    abi_version: u32,
    bind_provider: unsafe extern "C" fn(*const ClevisDirectService) -> i32,
    call_add: unsafe extern "C" fn(i32, i32, *mut i32) -> i32,
    call_divide: unsafe extern "C" fn(i32, i32, *mut i32) -> i32,
    provider_call_count: unsafe extern "C" fn(*mut u64) -> i32,
    unbind_provider: unsafe extern "C" fn(),
    legacy_invoke_count: unsafe extern "C" fn() -> u64,
}

#[cfg_attr(
    not(target_os = "linux"),
    ignore = "direct ABI fixtures build Linux .so files"
)]
#[test]
fn direct_two_cpp_cdylibs_bypass_routed_path_and_follow_lifecycle() {
    if !cxx_available() {
        eprintln!("skipping direct ABI integration test: C++ compiler unavailable");
        return;
    }
    assert_eq!(std::mem::size_of::<TestDirectVtable>(), 72);
    assert_eq!(std::mem::size_of::<TestConsumerVtable>(), 56);
    let fixtures = fixtures();
    let provider_manifest = provider_manifest();
    let consumer_manifest = consumer_manifest();
    let registry = DirectRegistry::new();

    let provider = registry
        .load_plugin(
            &fixtures.provider,
            &provider_manifest,
            native_options(&fixtures.provider),
        )
        .expect("load provider");
    assert_eq!(provider.plugin_id(), PROVIDER_ID);
    assert_eq!(provider.version(), "0.1.0");
    assert_eq!(provider.generation(), 1);
    assert_eq!(provider.direct_abi_version(), 1);
    assert_eq!(
        provider.interface_hash(),
        provider_manifest.interface_hash()
    );
    assert_eq!(
        provider.artifact_hash(),
        artifact_hash_hex(&fixtures.provider).unwrap()
    );
    assert_eq!(provider.service_paths(), vec![PROVIDER_SERVICE.to_string()]);
    assert_eq!(registry.metrics().loaded_plugins(), 1);

    // The same .so is still a valid legacy ABI v6 / HostApi v11 plugin.
    let legacy_info = inspect_library(&fixtures.provider, None).expect("legacy inspect");
    assert_eq!(legacy_info.plugin_id, PROVIDER_ID);
    assert_eq!(legacy_info.effective_api, 11);
    assert_eq!(legacy_info.descriptor_size, 104);

    let provider_handle = registry
        .lookup_service(PROVIDER_ID, PROVIDER_SERVICE)
        .expect("lookup provider service");
    assert_eq!(provider_handle.api_version(), 1);
    assert_eq!(provider_handle.direct_abi_version(), 1);
    assert!(provider_handle.is_thread_safe());
    assert_eq!(provider_handle.plugin_generation(), 1);
    let provider_vtable = unsafe { provider_handle.vtable::<TestDirectVtable>() };
    assert_eq!(provider_vtable.abi_version, 1);
    assert_eq!(
        provider_vtable.struct_size as usize,
        std::mem::size_of::<TestDirectVtable>()
    );

    // HostServices callbacks are injected through the direct pointer.
    let mut provider_ctx: *mut c_void = std::ptr::null_mut();
    let code = unsafe { (provider_vtable.create)(provider.host_services_ptr(), &mut provider_ctx) };
    assert_eq!(code, DIRECT_STATUS_OK);
    assert!(!provider_ctx.is_null());
    assert_eq!(provider.host_log_count(), 1);

    let mut out = 0i32;
    assert_eq!(
        unsafe { (provider_vtable.add_i32)(provider_ctx, 10, 32, &mut out) },
        DIRECT_STATUS_OK
    );
    assert_eq!(out, 42);
    assert_eq!(
        unsafe { (provider_vtable.divide_i32)(provider_ctx, 10, 0, &mut out) },
        DIRECT_STATUS_INVALID_ARGUMENT
    );
    assert_eq!(provider.host_error_count(), 1);
    assert_eq!(
        provider.last_host_error_code(),
        DIRECT_STATUS_INVALID_ARGUMENT
    );
    assert_eq!(
        unsafe { (provider_vtable.generation_check)(provider_ctx, provider.generation()) },
        DIRECT_STATUS_OK
    );
    assert_eq!(
        unsafe { (provider_vtable.generation_check)(provider_ctx, provider.generation() + 1) },
        DIRECT_STATUS_STALE_GENERATION
    );
    assert_eq!(
        unsafe { (provider_vtable.add_i32)(std::ptr::null_mut(), 1, 2, &mut out) },
        DIRECT_STATUS_INVALID_ARGUMENT
    );

    // Load the second C++ cdylib; its required import resolves once at load
    // time and pins provider generation 1.
    let consumer = registry
        .load_plugin(
            &fixtures.consumer,
            &consumer_manifest,
            native_options(&fixtures.consumer),
        )
        .expect("load consumer");
    assert_eq!(consumer.plugin_id(), CONSUMER_ID);
    assert_eq!(consumer.generation(), 2);
    assert_eq!(consumer.resolved_imports().len(), 1);
    let resolved = &consumer.resolved_imports()[0];
    assert_eq!(resolved.path, PROVIDER_SERVICE);
    assert_eq!(resolved.provider_plugin_id, PROVIDER_ID);
    assert_eq!(resolved.provider_generation, 1);
    assert!(resolved.required);
    let import_handle = consumer
        .import(PROVIDER_SERVICE)
        .expect("resolved import handle");

    let consumer_handle = registry
        .lookup_service(CONSUMER_ID, CONSUMER_SERVICE)
        .expect("lookup consumer service");
    let consumer_vtable = unsafe { consumer_handle.vtable::<TestConsumerVtable>() };
    assert_eq!(consumer_vtable.abi_version, 1);
    let bind_code = unsafe { (consumer_vtable.bind_provider)(&import_handle.ffi_service()) };
    assert_eq!(bind_code, DIRECT_STATUS_OK);
    let mut out = 0i32;
    assert_eq!(
        unsafe { (consumer_vtable.call_add)(20, 22, &mut out) },
        DIRECT_STATUS_OK
    );
    assert_eq!(out, 42);
    assert_eq!(
        unsafe { (consumer_vtable.call_divide)(20, 4, &mut out) },
        DIRECT_STATUS_OK
    );
    assert_eq!(out, 5);
    assert_eq!(
        unsafe { (consumer_vtable.call_divide)(20, 0, &mut out) },
        DIRECT_STATUS_INVALID_ARGUMENT
    );
    let mut provider_calls_from_consumer = 0u64;
    assert_eq!(
        unsafe { (consumer_vtable.provider_call_count)(&mut provider_calls_from_consumer) },
        DIRECT_STATUS_OK
    );
    assert_eq!(provider_calls_from_consumer, 2);
    assert_eq!(unsafe { (consumer_vtable.legacy_invoke_count)() }, 0);

    // Calls went directly through function tables: routed HostApi/bincode and
    // legacy invoke counters stayed at zero.
    assert_eq!(registry.metrics().host_api_calls(), 0);
    assert_eq!(registry.metrics().bincode_calls(), 0);
    let mut legacy_provider_invokes = 0u64;
    assert_eq!(
        unsafe {
            (provider_vtable.legacy_invoke_count)(provider_ctx, &mut legacy_provider_invokes)
        },
        DIRECT_STATUS_OK
    );
    assert_eq!(legacy_provider_invokes, 0);
    assert_eq!(registry.metrics().service_lookups(), 2);

    // Thread-safe direct vtable calls concurrently on one opaque context.
    let mut thread_ctx: *mut c_void = std::ptr::null_mut();
    assert_eq!(
        unsafe { (provider_vtable.create)(std::ptr::null(), &mut thread_ctx) },
        DIRECT_STATUS_OK
    );
    let ctx_addr = thread_ctx as usize;
    std::thread::scope(|scope| {
        for _ in 0..8 {
            scope.spawn(move || {
                for _ in 0..2 {
                    let mut checksum = 0u64;
                    let code = unsafe {
                        (provider_vtable.thread_checksum)(
                            ctx_addr as *mut c_void,
                            1000,
                            &mut checksum,
                        )
                    };
                    assert_eq!(code, DIRECT_STATUS_OK);
                }
            });
        }
    });
    let mut thread_calls = 0u64;
    assert_eq!(
        unsafe { (provider_vtable.call_count)(thread_ctx, &mut thread_calls) },
        DIRECT_STATUS_OK
    );
    assert_eq!(thread_calls, 8 * 2 * 1000);
    unsafe { (provider_vtable.destroy)(thread_ctx) };

    // Unload lifecycle: live handles / dependent generations block unload.
    assert!(matches!(
        registry.unload(PROVIDER_ID),
        Err(DirectError::Busy(_))
    ));
    assert_eq!(registry.metrics().active_handles(), 4); // provider, import clone, consumer import, consumer service

    // Release consumer-side handles and the consumer generation first.
    unsafe { (consumer_vtable.unbind_provider)() };
    drop(consumer_handle);
    drop(import_handle);
    registry.unload(CONSUMER_ID).expect("unload consumer");
    assert!(matches!(
        consumer.service(CONSUMER_SERVICE),
        Err(DirectError::NotFound(_))
    ));
    assert!(matches!(
        consumer.import(PROVIDER_SERVICE),
        Err(DirectError::NotFound(_))
    ));
    // Dropping the consumer wrapper releases its resolved import handle on the
    // provider; the caller still holds one provider service handle.
    drop(consumer);
    assert!(matches!(
        registry.unload(PROVIDER_ID),
        Err(DirectError::Busy(_))
    ));
    unsafe { (provider_vtable.destroy)(provider_ctx) };
    drop(provider_handle);
    assert_eq!(registry.metrics().active_handles(), 0);
    registry.unload(PROVIDER_ID).expect("unload provider");
    assert!(matches!(
        registry.lookup_service(PROVIDER_ID, PROVIDER_SERVICE),
        Err(DirectError::NotFound(_))
    ));
    assert!(registry.plugin(PROVIDER_ID).is_err());
    drop(provider);

    // Reload gets a new generation; old-generation checks are stale.
    let reloaded = registry
        .load_plugin(
            &fixtures.provider,
            &provider_manifest,
            native_options(&fixtures.provider),
        )
        .expect("reload provider");
    assert_eq!(reloaded.generation(), 3);
    let reloaded_handle = registry
        .lookup_service(PROVIDER_ID, PROVIDER_SERVICE)
        .expect("lookup reloaded service");
    assert_eq!(reloaded_handle.plugin_generation(), 3);
    let reloaded_vtable = unsafe { reloaded_handle.vtable::<TestDirectVtable>() };
    let mut reloaded_ctx: *mut c_void = std::ptr::null_mut();
    assert_eq!(
        unsafe { (reloaded_vtable.create)(reloaded.host_services_ptr(), &mut reloaded_ctx) },
        DIRECT_STATUS_OK
    );
    assert_eq!(
        unsafe { (reloaded_vtable.generation_check)(reloaded_ctx, 3) },
        DIRECT_STATUS_OK
    );
    assert_eq!(
        unsafe { (reloaded_vtable.generation_check)(reloaded_ctx, 1) },
        DIRECT_STATUS_STALE_GENERATION
    );
    unsafe { (reloaded_vtable.destroy)(reloaded_ctx) };
    drop(reloaded_handle);
    registry.unload(PROVIDER_ID).expect("unload reloaded");
    drop(reloaded);
    assert_eq!(registry.metrics().loaded_plugins(), 0);
}

#[cfg_attr(
    not(target_os = "linux"),
    ignore = "direct ABI fixtures build Linux .so files"
)]
#[test]
fn rejects_hash_abi_interface_dependency_trust_and_execution_mismatches() {
    if !cxx_available() {
        eprintln!("skipping direct ABI integration test: C++ compiler unavailable");
        return;
    }
    let fixtures = fixtures();
    let provider_manifest = provider_manifest();
    let consumer_manifest = consumer_manifest();
    let provider_hash = artifact_hash_hex(&fixtures.provider).expect("provider hash");

    // Expected artifact hash mismatch.
    let registry = DirectRegistry::new();
    let mut options = native_options(&fixtures.provider);
    options.expected_artifact_hash = Some("00".repeat(32));
    let error = registry
        .load_plugin(&fixtures.provider, &provider_manifest, options)
        .expect_err("wrong expected artifact hash");
    assert!(matches!(error, DirectError::ArtifactHashMismatch { .. }));
    assert_eq!(registry.metrics().loaded_plugins(), 0);

    // Embedded descriptor artifact hash mismatch.
    let bad_artifact_hash =
        artifact_hash_hex(&fixtures.provider_bad_artifact).expect("bad artifact hash");
    let mut options = native_options(&fixtures.provider_bad_artifact);
    options.expected_artifact_hash = Some(bad_artifact_hash);
    let error = registry
        .load_plugin(&fixtures.provider_bad_artifact, &provider_manifest, options)
        .expect_err("embedded artifact hash mismatch");
    assert!(matches!(error, DirectError::ArtifactHashMismatch { .. }));

    // Descriptor direct ABI mismatch.
    let error = registry
        .load_plugin(
            &fixtures.provider_bad_abi,
            &provider_manifest,
            native_options(&fixtures.provider_bad_abi),
        )
        .expect_err("bad direct ABI");
    assert!(matches!(error, DirectError::AbiMismatch(_)));

    // Manifest interface hash mismatch (descriptor built for a different
    // interface definition with the same plugin identity/path).
    let other_manifest = Manifest::parse(
        r#"
plugin direct-calc-provider 0.1.0
description Direct ABI test provider
layer v-kernel
backend native
mount /test/direct
provide /test/direct/calc 1 {
  description Test direct calc service
  rpc add(bytes) -> bytes
  rpc multiply(bytes) -> bytes
}
direct provide /test/direct/calc 1 abi 1 trust trusted-native symbol clevis_plugin_direct_v1
"#,
    )
    .expect("other provider manifest");
    assert_ne!(
        other_manifest.interface_hash(),
        provider_manifest.interface_hash()
    );
    let error = registry
        .load_plugin(&fixtures.provider, &other_manifest, {
            let mut o = native_options(&fixtures.provider);
            o.expected_artifact_hash = Some(provider_hash.clone());
            o
        })
        .expect_err("interface hash mismatch");
    assert!(matches!(error, DirectError::InterfaceHashMismatch { .. }));

    // Required dependency missing when consumer loads before provider.
    let error = registry
        .load_plugin(
            &fixtures.consumer,
            &consumer_manifest,
            native_options(&fixtures.consumer),
        )
        .expect_err("missing dependency");
    assert!(matches!(error, DirectError::DependencyMissing(_)));

    // Missing exported direct symbol declared by manifest.
    let bad_symbol_manifest = Manifest::parse(
        r#"
plugin direct-calc-provider 0.1.0
description Direct ABI test provider
layer v-kernel
backend native
mount /test/direct
provide /test/direct/calc 1 {
  description Direct calc service
  rpc add(bytes) -> bytes
}
direct provide /test/direct/calc 1 abi 1 trust trusted-native symbol missing_direct_symbol
"#,
    )
    .expect("manifest with missing symbol");
    let error = registry
        .load_plugin(
            &fixtures.provider,
            &bad_symbol_manifest,
            native_options(&fixtures.provider),
        )
        .expect_err("missing symbol");
    assert!(matches!(error, DirectError::Load(_)));
    let rendered = error.to_string();
    assert!(
        rendered.contains("missing direct symbol"),
        "unexpected error: {rendered}"
    );

    // Direct symbol exists but is exported under a different name than the
    // normal manifest expects.
    let error = registry
        .load_plugin(
            &fixtures.provider_bad_symbol,
            &provider_manifest,
            native_options(&fixtures.provider_bad_symbol),
        )
        .expect_err("wrong exported symbol");
    assert!(matches!(error, DirectError::Load(_)));

    // Unsigned fixture under strict trust policy is denied.
    let mut options = native_options(&fixtures.provider);
    options.trust_mode = TrustMode::Strict;
    options.trust_store = None;
    options.is_system = false;
    let error = registry
        .load_plugin(&fixtures.provider, &provider_manifest, options)
        .expect_err("strict trust unsigned");
    assert!(matches!(error, DirectError::TrustDenied(_)));

    // Only same-process NativeLocal is allowed.
    assert_eq!(
        DirectExecution::from_backend(BackendKind::Process),
        DirectExecution::Process
    );
    assert_eq!(
        DirectExecution::from_runtime_target(BackendKind::Native, &ExecutionTarget::Local),
        DirectExecution::NativeLocal
    );
    assert_eq!(
        DirectExecution::from_runtime_target(
            BackendKind::Native,
            &ExecutionTarget::Group("workers".into())
        ),
        DirectExecution::RemoteGroup("workers".into())
    );
    assert_eq!(
        DirectExecution::from_runtime_target(BackendKind::Wasm, &ExecutionTarget::Local),
        DirectExecution::Wasm
    );
    let denied = [
        DirectExecution::Process,
        DirectExecution::Wasm,
        DirectExecution::Worker,
        DirectExecution::PluginBridge,
        DirectExecution::RemoteGroup("workers".into()),
    ];
    for execution in denied {
        assert!(
            validate_direct_policy(&provider_manifest, &execution).is_err(),
            "policy should reject {execution:?}"
        );
        let mut options = native_options(&fixtures.provider);
        options.execution = execution;
        let error = registry
            .load_plugin(&fixtures.provider, &provider_manifest, options)
            .expect_err("non-native-local execution");
        assert!(matches!(error, DirectError::PolicyDenied(_)));
    }

    // A manifest claiming a non-native backend is also rejected by the
    // policy check even if validation was bypassed.
    let mut process_manifest = provider_manifest.clone();
    process_manifest.plugin.backend = "process".into();
    let error = validate_direct_policy(&process_manifest, &DirectExecution::NativeLocal)
        .expect_err("process manifest policy");
    assert!(matches!(error, DirectError::PolicyDenied(_)));

    // Direct provide ABI must match the host ABI, not only descriptor ABI.
    let mut wrong_provide_abi = provider_manifest.clone();
    wrong_provide_abi.direct_provides[0].direct_abi_version = 2;
    let error = validate_direct_policy(&wrong_provide_abi, &DirectExecution::NativeLocal)
        .expect_err("direct provide ABI mismatch");
    assert!(matches!(error, DirectError::AbiMismatch(_)));
    let error = registry
        .load_plugin(
            &fixtures.provider,
            &wrong_provide_abi,
            native_options(&fixtures.provider),
        )
        .expect_err("direct provide ABI mismatch on load");
    assert!(matches!(error, DirectError::AbiMismatch(_)));

    // Ordinary direct plugins require a mount and cannot claim protected paths.
    let mut missing_mount = provider_manifest.clone();
    missing_mount.plugin.mount = None;
    assert!(matches!(
        validate_direct_policy(&missing_mount, &DirectExecution::NativeLocal),
        Err(DirectError::PolicyDenied(_))
    ));
    let mut protected_mount = provider_manifest.clone();
    protected_mount.plugin.mount = Some("/system/direct".into());
    assert!(matches!(
        validate_direct_policy(&protected_mount, &DirectExecution::NativeLocal),
        Err(DirectError::PolicyDenied(_))
    ));
    let mut protected_service = provider_manifest.clone();
    protected_service.plugin.mount = Some("/test/direct".into());
    protected_service.provides[0].path = "/system/secret".into();
    protected_service.direct_provides[0].path = "/system/secret".into();
    assert!(matches!(
        validate_direct_policy(&protected_service, &DirectExecution::NativeLocal),
        Err(DirectError::PolicyDenied(_))
    ));

    // System direct plugins may use /system or /common services, with a
    // matching mount when present; the public ordinary wrapper rejects them.
    let mut system_manifest = provider_manifest.clone();
    system_manifest.plugin.mount = None;
    system_manifest.provides[0].path = "/system/direct/calc".into();
    system_manifest.direct_provides[0].path = "/system/direct/calc".into();
    assert!(matches!(
        validate_direct_policy(&system_manifest, &DirectExecution::NativeLocal),
        Err(DirectError::PolicyDenied(_))
    ));
    validate_direct_policy_with_options(&system_manifest, &DirectExecution::NativeLocal, true)
        .expect("system direct provide without mount is allowed");
    let mut system_bad_mount = system_manifest.clone();
    system_bad_mount.plugin.mount = Some("/test/direct".into());
    assert!(matches!(
        validate_direct_policy_with_options(&system_bad_mount, &DirectExecution::NativeLocal, true),
        Err(DirectError::PolicyDenied(_))
    ));

    // Ordinary direct plugins cannot import protected shared services; system
    // plugins may import trusted direct services.
    let mut protected_import = consumer_manifest.clone();
    protected_import.imports[0].path = "/common/storage".into();
    protected_import.direct_imports[0].path = "/common/storage".into();
    assert!(matches!(
        validate_direct_policy(&protected_import, &DirectExecution::NativeLocal),
        Err(DirectError::PolicyDenied(_))
    ));
    let mut system_import = protected_import.clone();
    system_import.plugin.mount = None;
    system_import.provides[0].path = "/system/direct/consumer".into();
    system_import.direct_provides[0].path = "/system/direct/consumer".into();
    validate_direct_policy_with_options(&system_import, &DirectExecution::NativeLocal, true)
        .expect("system direct plugin may import protected service");

    // Default options are fail-closed (Strict without a trust store rejects
    // unsigned fixtures); tests explicitly opt into Permissive above.
    let mut strict_default = DirectLoadOptions::default();
    strict_default.expected_artifact_hash = Some(provider_hash);
    let error = registry
        .load_plugin(&fixtures.provider, &provider_manifest, strict_default)
        .expect_err("default strict policy must reject unsigned fixture");
    assert!(matches!(error, DirectError::TrustDenied(_)));
    assert_eq!(registry.metrics().loaded_plugins(), 0);
}

#[cfg_attr(
    not(target_os = "linux"),
    ignore = "direct ABI fixtures build Linux .so files"
)]
#[test]
fn service_acquisition_and_unload_are_serialized() {
    if !cxx_available() {
        eprintln!("skipping direct ABI integration test: C++ compiler unavailable");
        return;
    }
    let fixtures = fixtures();
    let manifest = provider_manifest();
    let registry = Arc::new(DirectRegistry::new());
    for _ in 0..32 {
        let plugin = registry
            .load_plugin(
                &fixtures.provider,
                &manifest,
                native_options(&fixtures.provider),
            )
            .expect("load provider for race test");
        let registry_bg = registry.clone();
        let plugin_bg = plugin.clone();
        let barrier = Arc::new(Barrier::new(2));
        let barrier_bg = barrier.clone();
        let worker = std::thread::spawn(move || {
            barrier_bg.wait();
            plugin_bg.service(PROVIDER_SERVICE)
        });
        barrier.wait();
        let unload = registry_bg.unload(PROVIDER_ID);
        match worker.join().unwrap() {
            Ok(handle) => {
                assert!(
                    matches!(unload, Err(DirectError::Busy(_))),
                    "unload must be blocked when a service handle was acquired: {unload:?}"
                );
                assert!(!plugin.is_retired());
                drop(handle);
                registry.unload(PROVIDER_ID).expect("unload after drain");
            }
            Err(error) => {
                assert!(
                    matches!(error, DirectError::NotFound(_)),
                    "only retired acquisition may fail: {error:?}"
                );
                unload.expect("unload succeeds when service acquisition lost the race");
            }
        }
        assert!(plugin.is_retired());
    }
    assert_eq!(registry.metrics().loaded_plugins(), 0);
}
