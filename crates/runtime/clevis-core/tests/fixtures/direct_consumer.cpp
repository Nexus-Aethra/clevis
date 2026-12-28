#include "clevis_plugin.hpp"
#include "clevis_direct_abi.h"
#include "test_direct_service.h"

#include <atomic>
#include <cstddef>
#include <cstdint>
#include <cstring>
#include <mutex>
#include <new>

#ifndef TEST_PLUGIN_ID
#define TEST_PLUGIN_ID "direct-calc-consumer"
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

static std::atomic<uint64_t> g_legacy_invoke_calls{0};
static std::mutex g_provider_mutex;
static const TestDirectVtable* g_provider_vtable = nullptr;
static void* g_provider_ctx = nullptr;

static int32_t consumer_bind_provider(const ClevisDirectService* service) {
    if (service == nullptr || service->path_ptr == nullptr ||
        service->vtable == nullptr) {
        return CLEVIS_DIRECT_STATUS_INVALID_ARGUMENT;
    }
    const char* expected_path = TEST_DIRECT_SERVICE_PATH;
    const size_t expected_len = std::strlen(expected_path);
    if (service->api_version != TEST_DIRECT_API_VERSION ||
        service->path_len != expected_len ||
        std::memcmp(service->path_ptr, expected_path, expected_len) != 0) {
        return CLEVIS_DIRECT_STATUS_INVALID_ARGUMENT;
    }
    if (service->vtable_size < sizeof(TestDirectVtable)) {
        return CLEVIS_DIRECT_STATUS_UNSUPPORTED_VERSION;
    }
    const auto* vtable = static_cast<const TestDirectVtable*>(service->vtable);
    if (vtable->struct_size < sizeof(TestDirectVtable) ||
        vtable->abi_version != CLEVIS_DIRECT_ABI_VERSION) {
        return CLEVIS_DIRECT_STATUS_UNSUPPORTED_VERSION;
    }
    std::lock_guard<std::mutex> lock(g_provider_mutex);
    if (g_provider_vtable != nullptr && g_provider_vtable->destroy != nullptr) {
        g_provider_vtable->destroy(g_provider_ctx);
        g_provider_vtable = nullptr;
        g_provider_ctx = nullptr;
    }
    void* ctx = nullptr;
    int32_t code = vtable->create(nullptr, &ctx);
    if (code != CLEVIS_DIRECT_STATUS_OK) {
        return code;
    }
    g_provider_vtable = vtable;
    g_provider_ctx = ctx;
    return CLEVIS_DIRECT_STATUS_OK;
}

static int32_t consumer_call_add(int32_t a, int32_t b, int32_t* out) {
    std::lock_guard<std::mutex> lock(g_provider_mutex);
    if (g_provider_vtable == nullptr || g_provider_ctx == nullptr) {
        return CLEVIS_DIRECT_STATUS_NOT_FOUND;
    }
    return g_provider_vtable->add_i32(g_provider_ctx, a, b, out);
}

static int32_t consumer_call_divide(int32_t a, int32_t b, int32_t* out) {
    std::lock_guard<std::mutex> lock(g_provider_mutex);
    if (g_provider_vtable == nullptr || g_provider_ctx == nullptr) {
        return CLEVIS_DIRECT_STATUS_NOT_FOUND;
    }
    return g_provider_vtable->divide_i32(g_provider_ctx, a, b, out);
}

static int32_t consumer_provider_call_count(uint64_t* out) {
    std::lock_guard<std::mutex> lock(g_provider_mutex);
    if (out == nullptr) {
        return CLEVIS_DIRECT_STATUS_INVALID_ARGUMENT;
    }
    if (g_provider_vtable == nullptr || g_provider_ctx == nullptr) {
        return CLEVIS_DIRECT_STATUS_NOT_FOUND;
    }
    return g_provider_vtable->call_count(g_provider_ctx, out);
}

static void consumer_unbind_provider() {
    std::lock_guard<std::mutex> lock(g_provider_mutex);
    if (g_provider_vtable != nullptr && g_provider_vtable->destroy != nullptr) {
        g_provider_vtable->destroy(g_provider_ctx);
    }
    g_provider_vtable = nullptr;
    g_provider_ctx = nullptr;
}

static uint64_t consumer_legacy_invoke_count() {
    return g_legacy_invoke_calls.load(std::memory_order_acquire);
}

static const TestConsumerVtable kConsumerVtable = {
    static_cast<uint32_t>(sizeof(TestConsumerVtable)),
    TEST_DIRECT_ABI_VERSION,
    &consumer_bind_provider,
    &consumer_call_add,
    &consumer_call_divide,
    &consumer_provider_call_count,
    &consumer_unbind_provider,
    &consumer_legacy_invoke_count,
};

static ClevisDirectService g_consumer_service;

static ClevisDirectDescriptor make_direct_descriptor() {
    ClevisDirectDescriptor descriptor{};
    descriptor.struct_size = static_cast<uint32_t>(sizeof(ClevisDirectDescriptor));
    descriptor.direct_abi_version = TEST_DIRECT_ABI_VERSION;
    descriptor.interface_hash = static_cast<uint64_t>(TEST_INTERFACE_HASH);
    descriptor.plugin_id_ptr = reinterpret_cast<const uint8_t*>(TEST_PLUGIN_ID);
    descriptor.plugin_id_len = std::strlen(TEST_PLUGIN_ID);
    descriptor.version_ptr = reinterpret_cast<const uint8_t*>(TEST_PLUGIN_VERSION);
    descriptor.version_len = std::strlen(TEST_PLUGIN_VERSION);
    descriptor.capabilities = CLEVIS_DIRECT_CAP_THREAD_SAFE;
    descriptor.service_count = 1;
    descriptor.host_services_abi_version = CLEVIS_DIRECT_HOST_SERVICES_ABI_VERSION;
    g_consumer_service.struct_size = static_cast<uint32_t>(sizeof(ClevisDirectService));
    g_consumer_service.api_version = TEST_CONSUMER_API_VERSION;
    g_consumer_service.path_ptr =
        reinterpret_cast<const uint8_t*>(TEST_CONSUMER_SERVICE_PATH);
    g_consumer_service.path_len = std::strlen(TEST_CONSUMER_SERVICE_PATH);
    g_consumer_service.vtable = &kConsumerVtable;
    g_consumer_service.vtable_size = sizeof(kConsumerVtable);
    g_consumer_service.capabilities = CLEVIS_DIRECT_CAP_THREAD_SAFE;
    descriptor.services = &g_consumer_service;
    return descriptor;
}

extern "C" CLEVIS_DIRECT_EXPORT const ClevisDirectDescriptor*
clevis_plugin_direct_v1() {
    static const ClevisDirectDescriptor descriptor = make_direct_descriptor();
    return &descriptor;
}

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
