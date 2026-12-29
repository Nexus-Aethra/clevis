#ifndef CLEVIS_DIRECT_ABI_H
#define CLEVIS_DIRECT_ABI_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

#define CLEVIS_DIRECT_ABI_VERSION 1u
#define CLEVIS_DIRECT_HOST_SERVICES_ABI_VERSION 1u
#define CLEVIS_DIRECT_TRUST_TRUSTED_NATIVE "trusted-native"

#define CLEVIS_DIRECT_CAP_THREAD_SAFE (1ULL << 0)
#define CLEVIS_DIRECT_CAP_REENTRANT_CALLBACKS (1ULL << 1)

enum ClevisDirectStatus {
    CLEVIS_DIRECT_STATUS_OK = 0,
    CLEVIS_DIRECT_STATUS_INVALID_ARGUMENT = 1,
    CLEVIS_DIRECT_STATUS_NOT_FOUND = 2,
    CLEVIS_DIRECT_STATUS_PERMISSION_DENIED = 3,
    CLEVIS_DIRECT_STATUS_UNSUPPORTED_VERSION = 4,
    CLEVIS_DIRECT_STATUS_STALE_GENERATION = 5,
    CLEVIS_DIRECT_STATUS_BUSY = 6,
    CLEVIS_DIRECT_STATUS_OUT_OF_MEMORY = 7,
    CLEVIS_DIRECT_STATUS_DEVICE_ERROR = 8,
    CLEVIS_DIRECT_STATUS_NOT_SUPPORTED = 9,
    CLEVIS_DIRECT_STATUS_INTERNAL = 10
};

#if defined(_WIN32) && defined(_MSC_VER)
#if defined(__cplusplus)
#define CLEVIS_DIRECT_EXPORT extern "C" __declspec(dllexport)
#else
#define CLEVIS_DIRECT_EXPORT __declspec(dllexport)
#endif
#else
#if defined(__cplusplus)
#define CLEVIS_DIRECT_EXPORT extern "C" __attribute__((visibility("default")))
#else
#define CLEVIS_DIRECT_EXPORT __attribute__((visibility("default")))
#endif
#endif

typedef struct ClevisDirectService {
    uint32_t struct_size;
    uint32_t api_version;
    const uint8_t* path_ptr;
    size_t path_len;
    const void* vtable;
    size_t vtable_size;
    uint64_t capabilities;
} ClevisDirectService;

typedef struct ClevisDirectDescriptor {
    uint32_t struct_size;
    uint32_t direct_abi_version;
    uint64_t interface_hash;
    uint8_t artifact_hash[32];
    const uint8_t* plugin_id_ptr;
    size_t plugin_id_len;
    const uint8_t* version_ptr;
    size_t version_len;
    uint64_t capabilities;
    uint32_t service_count;
    const ClevisDirectService* services;
    uint32_t host_services_abi_version;
    uint32_t reserved;
} ClevisDirectDescriptor;

typedef void (*ClevisDirectLogFn)(void* host_ctx, uint32_t level,
                                  const uint8_t* message_ptr, size_t message_len);
typedef void (*ClevisDirectMetricFn)(void* host_ctx, const uint8_t* name_ptr,
                                     size_t name_len, uint64_t value);
typedef void (*ClevisDirectReportErrorFn)(void* host_ctx, int32_t code,
                                         const uint8_t* message_ptr, size_t message_len);

typedef struct ClevisHostServices {
    uint32_t struct_size;
    uint32_t abi_version;
    void* host_ctx;
    uint64_t plugin_generation;
    const uint8_t* plugin_id_ptr;
    size_t plugin_id_len;
    ClevisDirectLogFn log;
    ClevisDirectMetricFn metric;
    ClevisDirectReportErrorFn report_error;
} ClevisHostServices;

typedef const ClevisDirectDescriptor* (*ClevisDirectDescriptorFn)(void);

/* Exported by direct-capable plugins. */
#define CLEVIS_DIRECT_PLUGIN_DESCRIPTOR_SYMBOL "clevis_plugin_direct_v1"

#ifdef __cplusplus
}  /* extern "C" */
#endif

#endif /* CLEVIS_DIRECT_ABI_H */
