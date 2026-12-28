#ifndef CLEVIS_TEST_DIRECT_SERVICE_H
#define CLEVIS_TEST_DIRECT_SERVICE_H

#include "clevis_direct_abi.h"

#define TEST_DIRECT_SERVICE_PATH "/test/direct/calc"
#define TEST_DIRECT_API_VERSION 1u
#define TEST_CONSUMER_SERVICE_PATH "/test/direct/consumer"
#define TEST_CONSUMER_API_VERSION 1u

typedef struct TestDirectVtable {
    uint32_t struct_size;
    uint32_t abi_version;
    int32_t (*create)(const ClevisHostServices* host, void** out_ctx);
    void (*destroy)(void* ctx);
    int32_t (*add_i32)(void* ctx, int32_t a, int32_t b, int32_t* out);
    int32_t (*divide_i32)(void* ctx, int32_t a, int32_t b, int32_t* out);
    int32_t (*call_count)(void* ctx, uint64_t* out);
    int32_t (*legacy_invoke_count)(void* ctx, uint64_t* out);
    int32_t (*generation_check)(void* ctx, uint64_t expected_generation);
    int32_t (*thread_checksum)(void* ctx, uint64_t iterations, uint64_t* out);
} TestDirectVtable;

typedef struct TestConsumerVtable {
    uint32_t struct_size;
    uint32_t abi_version;
    int32_t (*bind_provider)(const ClevisDirectService* service);
    int32_t (*call_add)(int32_t a, int32_t b, int32_t* out);
    int32_t (*call_divide)(int32_t a, int32_t b, int32_t* out);
    int32_t (*provider_call_count)(uint64_t* out);
    void (*unbind_provider)(void);
    uint64_t (*legacy_invoke_count)(void);
} TestConsumerVtable;

#endif /* CLEVIS_TEST_DIRECT_SERVICE_H */
