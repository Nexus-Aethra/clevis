#include "clevis_plugin.hpp"
#include "clevis_direct_abi.h"
#include "test_direct_service.h"

#include <atomic>
#include <cstddef>
#include <cstdint>
#include <cstring>
#include <new>

#ifndef TEST_PLUGIN_ID
#define TEST_PLUGIN_ID "direct-calc-provider"
#endif
#ifndef TEST_PLUGIN_VERSION
#define TEST_PLUGIN_VERSION "0.1.0"
#endif
#ifndef TEST_INTERFACE_HASH
#error "TEST_INTERFACE_HASH must be supplied by the test build"
#endif
#ifndef TEST_DIRECT_ABI_VERSION
#define TEST_DIRECT_ABI_VERSION CLEVIS_DIRECT_ABI_VERSION
#endif
#ifndef TEST_EMBED_ARTIFACT_HASH
#define TEST_EMBED_ARTIFACT_HASH 0
#endif
#ifndef TEST_DIRECT_SYMBOL
#define TEST_DIRECT_SYMBOL clevis_plugin_direct_v1
#endif

static std::atomic<uint64_t> g_legacy_invoke_calls{0};

struct ProviderCtx {
    ClevisHostServices host{};
    bool has_host = false;
    std::atomic<uint64_t> calls{0};
};

static int32_t provider_create(const ClevisHostServices* host, void** out_ctx) {
    if (out_ctx == nullptr) {
        return CLEVIS_DIRECT_STATUS_INVALID_ARGUMENT;
    }
    ProviderCtx* ctx = new (std::nothrow) ProviderCtx();
    if (ctx == nullptr) {
        return CLEVIS_DIRECT_STATUS_OUT_OF_MEMORY;
    }
    if (host != nullptr) {
        ctx->host = *host;
        ctx->has_host = true;
        if (ctx->host.log != nullptr) {
            static const char message[] = "provider ready";
            ctx->host.log(ctx->host.host_ctx, 1,
                          reinterpret_cast<const uint8_t*>(message),
                          sizeof(message) - 1);
        }
    }
    *out_ctx = ctx;
    return CLEVIS_DIRECT_STATUS_OK;
}

static void provider_destroy(void* raw_ctx) {
    delete static_cast<ProviderCtx*>(raw_ctx);
}

static int32_t provider_add(ProviderCtx* ctx, int32_t a, int32_t b, int32_t* out) {
    if (ctx == nullptr || out == nullptr) {
        return CLEVIS_DIRECT_STATUS_INVALID_ARGUMENT;
    }
    ctx->calls.fetch_add(1, std::memory_order_relaxed);
    *out = a + b;
    return CLEVIS_DIRECT_STATUS_OK;
}

static int32_t provider_divide(ProviderCtx* ctx, int32_t a, int32_t b, int32_t* out) {
    if (ctx == nullptr || out == nullptr) {
        return CLEVIS_DIRECT_STATUS_INVALID_ARGUMENT;
    }
    if (b == 0) {
        if (ctx->has_host && ctx->host.report_error != nullptr) {
            static const char message[] = "division by zero";
            ctx->host.report_error(ctx->host.host_ctx,
                                   CLEVIS_DIRECT_STATUS_INVALID_ARGUMENT,
                                   reinterpret_cast<const uint8_t*>(message),
                                   sizeof(message) - 1);
        }
        return CLEVIS_DIRECT_STATUS_INVALID_ARGUMENT;
    }
    ctx->calls.fetch_add(1, std::memory_order_relaxed);
    *out = a / b;
    return CLEVIS_DIRECT_STATUS_OK;
}

static int32_t provider_call_count(ProviderCtx* ctx, uint64_t* out) {
    if (ctx == nullptr || out == nullptr) {
        return CLEVIS_DIRECT_STATUS_INVALID_ARGUMENT;
    }
    *out = ctx->calls.load(std::memory_order_acquire);
    return CLEVIS_DIRECT_STATUS_OK;
}

static int32_t provider_legacy_invoke_count(ProviderCtx* ctx, uint64_t* out) {
    if (ctx == nullptr || out == nullptr) {
        return CLEVIS_DIRECT_STATUS_INVALID_ARGUMENT;
    }
    *out = g_legacy_invoke_calls.load(std::memory_order_acquire);
    return CLEVIS_DIRECT_STATUS_OK;
}

static int32_t provider_generation_check(ProviderCtx* ctx, uint64_t expected_generation) {
    if (ctx == nullptr || !ctx->has_host) {
        return CLEVIS_DIRECT_STATUS_INVALID_ARGUMENT;
    }
    return ctx->host.plugin_generation == expected_generation
               ? CLEVIS_DIRECT_STATUS_OK
               : CLEVIS_DIRECT_STATUS_STALE_GENERATION;
}

static int32_t provider_thread_checksum(ProviderCtx* ctx, uint64_t iterations,
                                        uint64_t* out) {
    if (ctx == nullptr || out == nullptr) {
        return CLEVIS_DIRECT_STATUS_INVALID_ARGUMENT;
    }
    uint64_t acc = 0;
    for (uint64_t i = 0; i < iterations; ++i) {
        ctx->calls.fetch_add(1, std::memory_order_relaxed);
        acc = acc * 1315423911ull + i;
    }
    *out = acc;
    return CLEVIS_DIRECT_STATUS_OK;
}

static const TestDirectVtable kProviderVtable = {
    static_cast<uint32_t>(sizeof(TestDirectVtable)),
    TEST_DIRECT_ABI_VERSION,
    [](const ClevisHostServices* host, void** out_ctx) -> int32_t {
        return provider_create(host, out_ctx);
    },
    [](void* ctx) { provider_destroy(ctx); },
    [](void* ctx, int32_t a, int32_t b, int32_t* out) -> int32_t {
        return provider_add(static_cast<ProviderCtx*>(ctx), a, b, out);
    },
    [](void* ctx, int32_t a, int32_t b, int32_t* out) -> int32_t {
        return provider_divide(static_cast<ProviderCtx*>(ctx), a, b, out);
    },
    [](void* ctx, uint64_t* out) -> int32_t {
        return provider_call_count(static_cast<ProviderCtx*>(ctx), out);
    },
    [](void* ctx, uint64_t* out) -> int32_t {
        return provider_legacy_invoke_count(static_cast<ProviderCtx*>(ctx), out);
    },
    [](void* ctx, uint64_t expected) -> int32_t {
        return provider_generation_check(static_cast<ProviderCtx*>(ctx), expected);
    },
    [](void* ctx, uint64_t iterations, uint64_t* out) -> int32_t {
        return provider_thread_checksum(static_cast<ProviderCtx*>(ctx), iterations, out);
    },
};

static ClevisDirectService g_provider_service;

static ClevisDirectDescriptor make_direct_descriptor() {
    ClevisDirectDescriptor descriptor{};
    descriptor.struct_size = static_cast<uint32_t>(sizeof(ClevisDirectDescriptor));
    descriptor.direct_abi_version = TEST_DIRECT_ABI_VERSION;
    descriptor.interface_hash = static_cast<uint64_t>(TEST_INTERFACE_HASH);
    if (TEST_EMBED_ARTIFACT_HASH != 0) {
        descriptor.artifact_hash[0] = 0xAA;
    }
    descriptor.plugin_id_ptr = reinterpret_cast<const uint8_t*>(TEST_PLUGIN_ID);
    descriptor.plugin_id_len = std::strlen(TEST_PLUGIN_ID);
    descriptor.version_ptr = reinterpret_cast<const uint8_t*>(TEST_PLUGIN_VERSION);
    descriptor.version_len = std::strlen(TEST_PLUGIN_VERSION);
    descriptor.capabilities = CLEVIS_DIRECT_CAP_THREAD_SAFE;
    descriptor.service_count = 1;
    descriptor.host_services_abi_version = CLEVIS_DIRECT_HOST_SERVICES_ABI_VERSION;
    g_provider_service.struct_size = static_cast<uint32_t>(sizeof(ClevisDirectService));
    g_provider_service.api_version = TEST_DIRECT_API_VERSION;
    g_provider_service.path_ptr =
        reinterpret_cast<const uint8_t*>(TEST_DIRECT_SERVICE_PATH);
    g_provider_service.path_len = std::strlen(TEST_DIRECT_SERVICE_PATH);
    g_provider_service.vtable = &kProviderVtable;
    g_provider_service.vtable_size = sizeof(kProviderVtable);
    g_provider_service.capabilities = CLEVIS_DIRECT_CAP_THREAD_SAFE;
    descriptor.services = &g_provider_service;
    return descriptor;
}

extern "C" CLEVIS_DIRECT_EXPORT const ClevisDirectDescriptor* TEST_DIRECT_SYMBOL() {
    static const ClevisDirectDescriptor descriptor = make_direct_descriptor();
    return &descriptor;
}

// Legacy routed descriptor/entry remain valid so existing Clevis ABI checks
// and the old RPC path stay compatible.
static void* legacy_create(const clevis::plugin::HostApi*, void*,
                           const std::uint8_t*, std::size_t) {
    return new (std::nothrow) int(0);
}
static int legacy_invoke(void*, const std::uint8_t*, std::size_t, std::uint8_t*,
                         std::size_t, std::size_t* response_len) {
    g_legacy_invoke_calls.fetch_add(1, std::memory_order_relaxed);
    if (response_len != nullptr) {
        *response_len = 0;
    }
    return clevis::plugin::STATUS_ERROR;
}
static int legacy_health(void*) { return clevis::plugin::STATUS_OK; }
static void legacy_deactivate(void*) {}
static void legacy_destroy(void* ptr) { delete static_cast<int*>(ptr); }
static int legacy_stream(void*, const std::uint8_t*, std::size_t, std::uint8_t*,
                         std::size_t, std::size_t* response_len) {
    if (response_len != nullptr) {
        *response_len = 0;
    }
    return clevis::plugin::STATUS_ERROR;
}
static int legacy_migrate(void*, std::uint32_t, std::uint32_t, const std::uint8_t*,
                          std::size_t, std::uint8_t*, std::size_t,
                          std::size_t* response_len) {
    if (response_len != nullptr) {
        *response_len = 0;
    }
    return clevis::plugin::STATUS_ERROR;
}

extern "C" CLEVIS_PLUGIN_EXPORT clevis::plugin::PluginDescriptor*
clevis_plugin_descriptor() {
    static const clevis::plugin::PluginDescriptor descriptor =
        clevis::plugin::make_descriptor(TEST_PLUGIN_ID, TEST_PLUGIN_VERSION,
                                        static_cast<std::uint64_t>(TEST_INTERFACE_HASH),
                                        1, clevis::plugin::CAP_SYNC);
    return const_cast<clevis::plugin::PluginDescriptor*>(&descriptor);
}

extern "C" CLEVIS_PLUGIN_EXPORT clevis::plugin::PluginApi clevis_plugin_entry() {
    clevis::plugin::PluginApi api{};
    api.abi_version = clevis::plugin::ABI_VERSION;
    api.create = &legacy_create;
    api.invoke = &legacy_invoke;
    api.health = &legacy_health;
    api.deactivate = &legacy_deactivate;
    api.destroy = &legacy_destroy;
    api.stream = &legacy_stream;
    api.migrate_state = &legacy_migrate;
    return api;
}

static_assert(sizeof(ClevisDirectService) == 48, "direct service layout");
static_assert(sizeof(ClevisDirectDescriptor) == 112, "direct descriptor layout");
static_assert(sizeof(ClevisHostServices) == 64, "host services layout");
