// clevis_plugin.hpp — canonical self-contained C++17 runtime for Clevis
// plugins.
//
// This header is emitted verbatim by `clevis sdk generate --lang cpp` into
// `include/clevis_plugin.hpp` and is the single supported way to write a
// loadable C++ plugin for the Clevis host:
//
//   * exact `#[repr(C)]` layouts for ABI_VERSION 6 / HostApi v11
//     (PluginDescriptor 104 bytes, PluginApi 64 bytes, HostApi 272 bytes with
//     33 callbacks, the last being `bridge_call` at offset 264);
//   * a small little-endian bincode 1.3.3 (Fixint) reader/writer and the
//     RpcRequest / RpcResponse / RpcError wire types. Discriminant widths
//     follow serde/bincode exactly: `Option<T>` uses a single **u8** tag
//     (None=0/Some=1), while general enums and `Result<T, E>` use a **u32**
//     variant index (Ok=0/Err=1);
//   * a `Plugin` base class, a `Router` for service+method dispatch and a
//     `HostContext` wrapper around the host callback table;
//   * the CLEVIS_PLUGIN_ENTRY macro that exports `clevis_plugin_entry`
//     (returns PluginApi by value) and `clevis_plugin_descriptor`, with a
//     panic/exception boundary and the two-stage BUFFER_TOO_SMALL contract.
//
// The header is header-only and has no third-party dependencies. It is safe to
// include from multiple translation units; all symbols it defines are inline.

#ifndef CLEVIS_PLUGIN_HPP
#define CLEVIS_PLUGIN_HPP

#include <cstddef>
#include <cstdint>
#include <cstring>
#include <functional>
#include <map>
#include <memory>
#include <stdexcept>
#include <string>
#include <utility>
#include <vector>

#if defined(__GNUC__) || defined(__clang__)
#define CLEVIS_PLUGIN_EXPORT __attribute__((visibility("default")))
#elif defined(_WIN32)
#define CLEVIS_PLUGIN_EXPORT __declspec(dllexport)
#else
#define CLEVIS_PLUGIN_EXPORT
#endif

namespace clevis {
namespace plugin {

// ---------------------------------------------------------------------------
// ABI / HostApi version constants (must match clevis-abi).
// ---------------------------------------------------------------------------

inline constexpr std::uint32_t ABI_VERSION = 6;
inline constexpr std::uint32_t HOST_API_VERSION = 11;
inline constexpr std::uint32_t API_MIN = 11;
inline constexpr std::uint32_t RPC_VERSION = 1;

inline constexpr int STATUS_OK = 0;
inline constexpr int STATUS_BUFFER_TOO_SMALL = 1;
inline constexpr int STATUS_ERROR = 2;
inline constexpr int STATUS_PERMISSION_DENIED = 3;
inline constexpr int STATUS_NOT_FOUND = 4;
inline constexpr int STATUS_UNAVAILABLE = 5;
inline constexpr int STATUS_NOT_SUPPORTED = 6;
inline constexpr int STATUS_CANCELLED = 7;
inline constexpr int STATUS_TIMEOUT = 8;

inline constexpr std::uint64_t CAP_SYNC = 1ULL << 0;
inline constexpr std::uint64_t CAP_STREAM = 1ULL << 1;
inline constexpr std::uint64_t CAP_STATE_MIGRATION = 1ULL << 2;
inline constexpr std::uint64_t CAP_EVENTS = 1ULL << 3;
inline constexpr std::uint64_t CAP_SHM = 1ULL << 4;
inline constexpr std::uint64_t CAP_KERNEL_SERVICE = 1ULL << 5;

// ---------------------------------------------------------------------------
// Exact #[repr(C)] ABI structures. static_asserts pin the layouts the host
// loader relies on; do not reorder fields or add #pragma pack.
// ---------------------------------------------------------------------------

struct PluginDescriptor {
  std::uint32_t descriptor_size;   // offset 0
  std::uint32_t abi_version;        // offset 4
  std::uint64_t interface_hash;     // offset 8
  std::uint32_t api_min;            // offset 16
  std::uint32_t api_max;            // offset 20
  std::uint64_t capabilities;      // offset 24
  const std::uint8_t* plugin_id_ptr;   // offset 32
  std::size_t plugin_id_len;           // offset 40
  const std::uint8_t* version_ptr;    // offset 48
  std::size_t version_len;             // offset 56
  std::uint8_t artifact_hash[32];      // offset 64
  std::uint32_t state_schema_version;  // offset 96
  std::uint32_t reserved;              // offset 100
};

struct HostApi {
  std::uint32_t abi_version;  // offset 0; 4 bytes padding before first pointer

  using HostCtx = void*;
  using BufferFn = int (*)(HostCtx, std::uint8_t*, std::size_t, std::size_t*);
  using RequestBufferFn = int (*)(HostCtx, const std::uint8_t*, std::size_t,
                                  std::uint8_t*, std::size_t, std::size_t*);

  RequestBufferFn invoke;            // 1  offset 8
  RequestBufferFn reload;            // 2
  BufferFn status;                   // 3
  int (*state_get)(HostCtx, const std::uint8_t*, std::size_t, std::uint8_t*,
                   std::size_t, std::size_t*);  // 4
  int (*state_set)(HostCtx, const std::uint8_t*, std::size_t,
                   const std::uint8_t*, std::size_t);  // 5
  int (*state_delete)(HostCtx, const std::uint8_t*, std::size_t);  // 6
  RequestBufferFn grant;             // 7
  RequestBufferFn revoke;            // 8
  BufferFn permissions;              // 9
  BufferFn plugin_mounts;            // 10
  int (*event_publish)(HostCtx, const std::uint8_t*, std::size_t,
                       const std::uint8_t*, std::size_t);  // 11
  int (*event_subscribe)(HostCtx, const std::uint8_t*, std::size_t,
                         std::uint64_t*);  // 12
  int (*event_poll)(HostCtx, std::uint64_t, std::uint64_t, std::uint8_t*,
                    std::size_t, std::size_t*);  // 13
  int (*event_unsubscribe)(HostCtx, std::uint64_t);  // 14
  int (*shm_create)(HostCtx, std::size_t, std::uint64_t*);  // 15
  int (*shm_map)(HostCtx, std::uint64_t, std::uint8_t**, std::size_t*);  // 16
  int (*shm_unmap)(HostCtx, std::uint64_t);  // 17
  int (*invoke_async)(HostCtx, const std::uint8_t*, std::size_t,
                      std::uint64_t*);  // 18
  int (*task_await)(HostCtx, std::uint64_t, std::uint8_t*, std::size_t,
                    std::size_t*);  // 19
  int (*task_status)(HostCtx, std::uint64_t, std::uint32_t*);  // 20
  int (*task_cancel)(HostCtx, std::uint64_t);  // 21
  int (*invoke_stream)(HostCtx, const std::uint8_t*, std::size_t,
                       std::uint64_t*);  // 22
  int (*stream_next)(HostCtx, std::uint64_t, std::uint8_t*, std::size_t,
                     std::size_t*);  // 23
  int (*stream_cancel)(HostCtx, std::uint64_t);  // 24
  BufferFn caller_id;                // 25
  BufferFn caller_mount;            // 26
  BufferFn interfaces_list;          // 27
  RequestBufferFn gateway_invoke;   // 28
  RequestBufferFn gateway_audit;     // 29
  BufferFn vkernel_id;               // 30
  RequestBufferFn kernel_data_call;  // 31
  int (*kernel_service_call)(HostCtx, const std::uint8_t*, std::size_t,
                             const std::uint8_t*, std::size_t,
                             const std::uint8_t*, std::size_t,
                             std::uint8_t*, std::size_t, std::size_t*);  // 32
  RequestBufferFn bridge_call;       // 33 offset 264
};

struct PluginApi {
  std::uint32_t abi_version;
  void* (*create)(const HostApi*, void*, const std::uint8_t*, std::size_t);
  int (*invoke)(void*, const std::uint8_t*, std::size_t, std::uint8_t*,
                std::size_t, std::size_t*);
  int (*health)(void*);
  void (*deactivate)(void*);
  void (*destroy)(void*);
  int (*stream)(void*, const std::uint8_t*, std::size_t, std::uint8_t*,
                std::size_t, std::size_t*);
  int (*migrate_state)(void*, std::uint32_t, std::uint32_t,
                       const std::uint8_t*, std::size_t, std::uint8_t*,
                       std::size_t, std::size_t*);
};

static_assert(sizeof(PluginDescriptor) == 104, "PluginDescriptor must be 104 bytes");
static_assert(offsetof(PluginDescriptor, interface_hash) == 8, "");
static_assert(offsetof(PluginDescriptor, plugin_id_ptr) == 32, "");
static_assert(offsetof(PluginDescriptor, artifact_hash) == 64, "");
static_assert(offsetof(PluginDescriptor, state_schema_version) == 96, "");
static_assert(sizeof(PluginApi) == 64, "PluginApi must be 64 bytes");
static_assert(offsetof(PluginApi, create) == 8, "");
static_assert(offsetof(PluginApi, migrate_state) == 56, "");
static_assert(sizeof(HostApi) == 272, "HostApi v11 must be 272 bytes");
static_assert(offsetof(HostApi, invoke) == 8, "first callback at offset 8");
static_assert(offsetof(HostApi, bridge_call) == 264, "bridge_call is the 33rd callback");

// ---------------------------------------------------------------------------
// Minimal little-endian bincode 1.3.3 (Fixint) reader/writer.
// ---------------------------------------------------------------------------

class Writer {
 public:
  std::vector<std::uint8_t> out;

  void u8(std::uint8_t value) { out.push_back(value); }

  void u32(std::uint32_t value) {
    std::uint8_t b[4] = {
        static_cast<std::uint8_t>(value & 0xff),
        static_cast<std::uint8_t>((value >> 8) & 0xff),
        static_cast<std::uint8_t>((value >> 16) & 0xff),
        static_cast<std::uint8_t>((value >> 24) & 0xff),
    };
    out.insert(out.end(), b, b + 4);
  }

  void u64(std::uint64_t value) {
    std::uint8_t b[8];
    for (int i = 0; i < 8; ++i) {
      b[i] = static_cast<std::uint8_t>((value >> (8 * i)) & 0xff);
    }
    out.insert(out.end(), b, b + 8);
  }

  // bincode Vec<u8> / String: u64 length prefix followed by raw bytes.
  void bytes(const std::vector<std::uint8_t>& value) {
    u64(value.size());
    out.insert(out.end(), value.begin(), value.end());
  }

  void string(const std::string& value) {
    u64(value.size());
    out.insert(out.end(), value.begin(), value.end());
  }

  // bincode 1.x discriminants:
  //  - general enums / Result<T,E>: u32 variant index (Fixint)
  //  - Option<T>: special-cased by serde as a single u8 tag (None=0/Some=1)
  void tag(std::uint32_t value) { u32(value); }
  void option_tag(std::uint8_t value) { u8(value); }
};

class Reader {
 public:
  Reader(const std::uint8_t* data, std::size_t len) : data_(data), len_(len) {}

  std::uint8_t u8() {
    require(1);
    return data_[pos_++];
  }

  std::uint32_t u32() {
    require(4);
    std::uint32_t value = 0;
    for (int i = 0; i < 4; ++i) {
      value |= static_cast<std::uint32_t>(data_[pos_++]) << (8 * i);
    }
    return value;
  }

  std::uint64_t u64() {
    require(8);
    std::uint64_t value = 0;
    for (int i = 0; i < 8; ++i) {
      value |= static_cast<std::uint64_t>(data_[pos_++]) << (8 * i);
    }
    return value;
  }

  std::vector<std::uint8_t> bytes() {
    std::uint64_t length = this->u64();
    if (length > static_cast<std::uint64_t>(len_ - pos_)) {
      throw std::runtime_error("bincode: byte vector length out of bounds");
    }
    std::vector<std::uint8_t> value(data_ + pos_, data_ + pos_ + length);
    pos_ += static_cast<std::size_t>(length);
    return value;
  }

  std::string string() {
    std::vector<std::uint8_t> raw = bytes();
    return std::string(reinterpret_cast<const char*>(raw.data()), raw.size());
  }

 private:
  const std::uint8_t* data_;
  std::size_t len_;
  std::size_t pos_ = 0;

  void require(std::size_t count) {
    if (count > len_ - pos_) {
      throw std::runtime_error("bincode: unexpected end of input");
    }
  }
};

// ---------------------------------------------------------------------------
// RPC wire types (mirror clevis-rpc).
// ---------------------------------------------------------------------------

struct RpcError {
  std::string code;
  std::string message;

  RpcError() = default;
  RpcError(std::string code_, std::string message_)
      : code(std::move(code_)), message(std::move(message_)) {}
};

struct RpcRequest {
  std::uint32_t version = RPC_VERSION;
  std::uint64_t id = 0;
  std::string service;
  std::string method;
  std::vector<std::uint8_t> payload;
};

struct RpcResponse {
  std::uint32_t version = RPC_VERSION;
  std::uint64_t id = 0;
  bool ok = true;
  std::vector<std::uint8_t> payload;
  std::unique_ptr<RpcError> error;  // null => None
};

class RpcFailure : public std::runtime_error {
 public:
  RpcError error;
  explicit RpcFailure(RpcError err)
      : std::runtime_error(err.code + ": " + err.message),
        error(std::move(err)) {}

  static RpcFailure not_found(const std::string& message) {
    return RpcFailure(RpcError("NOT_FOUND", message));
  }
  static RpcFailure permission_denied(const std::string& message) {
    return RpcFailure(RpcError("PERMISSION_DENIED", message));
  }
  static RpcFailure invalid(const std::string& message) {
    return RpcFailure(RpcError("INVALID_ARGUMENT", message));
  }
};

inline RpcRequest decode_request(const std::uint8_t* data, std::size_t len) {
  Reader reader(data, len);
  RpcRequest request;
  request.version = reader.u32();
  request.id = reader.u64();
  request.service = reader.string();
  request.method = reader.string();
  request.payload = reader.bytes();
  return request;
}

inline std::vector<std::uint8_t> encode_response(
    std::uint64_t id, bool ok, const std::vector<std::uint8_t>& payload,
    const RpcError* error) {
  Writer writer;
  writer.u32(RPC_VERSION);
  writer.u64(id);
  writer.u8(ok ? 1 : 0);
  writer.bytes(payload);
  if (error == nullptr) {
    writer.option_tag(0);  // Option::None: single u8 discriminant
  } else {
    writer.option_tag(1);  // Option::Some: single u8 discriminant
    writer.string(error->code);
    writer.string(error->message);
  }
  return std::move(writer.out);
}

// Result<Vec<Vec<u8>>, RpcError> and Result<Vec<u8>, RpcError> share the same
// Err encoding: u32 tag 1 followed by the RpcError fields.
inline std::vector<std::uint8_t> encode_result_error(const std::string& code,
                                                      const std::string& message) {
  Writer writer;
  writer.tag(1);  // Result::Err
  writer.string(code);
  writer.string(message);
  return std::move(writer.out);
}

inline std::vector<std::uint8_t> encode_not_supported() {
  return encode_result_error("NOT_SUPPORTED",
                             "operation is not supported by this plugin");
}

// ---------------------------------------------------------------------------
// Two-stage response writer shared by every ABI callback.
// ---------------------------------------------------------------------------

inline int write_bytes(const std::vector<std::uint8_t>& bytes,
                        std::uint8_t* response_ptr, std::size_t response_cap,
                        std::size_t* response_len) {
  if (bytes.size() > response_cap) {
    if (response_len != nullptr) *response_len = bytes.size();
    return STATUS_BUFFER_TOO_SMALL;
  }
  if (response_ptr != nullptr && !bytes.empty()) {
    std::memcpy(response_ptr, bytes.data(), bytes.size());
  }
  if (response_len != nullptr) *response_len = bytes.size();
  return STATUS_OK;
}

// ---------------------------------------------------------------------------
// HostContext: convenience wrappers over the HostApi v11 table. Every helper
// uses the host's two-stage buffer contract (BUFFER_TOO_SMALL => resize to the
// returned length and retry, at most 8 times).
// ---------------------------------------------------------------------------

class HostContext {
 public:
  // Copies the HostApi table by value: the host's table pointer passed to
  // create() does not have to outlive the create call.
  HostContext(const HostApi& api, void* host_ctx) : api_(api), ctx_(host_ctx) {}

  const HostApi* api() const { return &api_; }
  void* raw_ctx() const { return ctx_; }

  // Simple `(ctx, out, cap, len)` callbacks: caller_id, caller_mount,
  // vkernel_id, permissions, plugin_mounts, interfaces_list, status, ...
  template <typename Fn>
  std::vector<std::uint8_t> read_simple(Fn fn, int* status_out = nullptr) const {
    std::size_t cap = 1u << 20;
    std::vector<std::uint8_t> buffer(cap);
    for (int attempt = 0; attempt < 8; ++attempt) {
      std::size_t len = 0;
      int rc = fn(ctx_, buffer.data(), buffer.size(), &len);
      if (rc == STATUS_OK) {
        buffer.resize(len);
        if (status_out != nullptr) *status_out = rc;
        return buffer;
      }
      if (rc == STATUS_BUFFER_TOO_SMALL && len > buffer.size()) {
        buffer.resize(len);
        continue;
      }
      if (status_out != nullptr) *status_out = rc;
      return {};
    }
    if (status_out != nullptr) *status_out = STATUS_ERROR;
    return {};
  }

  // `(ctx, in, in_len, out, cap, len)` callbacks: invoke, reload, grant,
  // revoke, gateway_*, kernel_data_call, bridge_call.
  template <typename Fn>
  std::vector<std::uint8_t> read_request_buffer(
      Fn fn, const std::vector<std::uint8_t>& request, int* status_out = nullptr) const {
    std::size_t cap = 1u << 20;
    std::vector<std::uint8_t> buffer(cap);
    const std::uint8_t* in = request.empty() ? nullptr : request.data();
    for (int attempt = 0; attempt < 8; ++attempt) {
      std::size_t len = 0;
      int rc = fn(ctx_, in, request.size(), buffer.data(), buffer.size(), &len);
      if (rc == STATUS_OK) {
        buffer.resize(len);
        if (status_out != nullptr) *status_out = rc;
        return buffer;
      }
      if (rc == STATUS_BUFFER_TOO_SMALL && len > buffer.size()) {
        buffer.resize(len);
        continue;
      }
      if (status_out != nullptr) *status_out = rc;
      return {};
    }
    if (status_out != nullptr) *status_out = STATUS_ERROR;
    return {};
  }

  std::string caller_id() const {
    auto bytes = read_simple(api_.caller_id);
    return std::string(reinterpret_cast<const char*>(bytes.data()), bytes.size());
  }

  std::string caller_mount() const {
    auto bytes = read_simple(api_.caller_mount);
    return std::string(reinterpret_cast<const char*>(bytes.data()), bytes.size());
  }

  std::string vkernel_id() const {
    auto bytes = read_simple(api_.vkernel_id);
    return std::string(reinterpret_cast<const char*>(bytes.data()), bytes.size());
  }

  std::vector<std::uint8_t> state_get(const std::string& key,
                                     int* status_out = nullptr) const {
    std::size_t cap = 1u << 20;
    std::vector<std::uint8_t> buffer(cap);
    for (int attempt = 0; attempt < 8; ++attempt) {
      std::size_t len = 0;
      int rc = api_.state_get(
          ctx_, reinterpret_cast<const std::uint8_t*>(key.data()), key.size(),
          buffer.data(), buffer.size(), &len);
      if (rc == STATUS_OK) {
        buffer.resize(len);
        if (status_out != nullptr) *status_out = rc;
        return buffer;
      }
      if (rc == STATUS_BUFFER_TOO_SMALL && len > buffer.size()) {
        buffer.resize(len);
        continue;
      }
      if (status_out != nullptr) *status_out = rc;
      return {};
    }
    if (status_out != nullptr) *status_out = STATUS_ERROR;
    return {};
  }

  int state_set(const std::string& key, const std::vector<std::uint8_t>& value) const {
    return api_.state_set(
        ctx_, reinterpret_cast<const std::uint8_t*>(key.data()), key.size(),
        value.empty() ? nullptr : value.data(), value.size());
  }

  int state_delete(const std::string& key) const {
    return api_.state_delete(
        ctx_, reinterpret_cast<const std::uint8_t*>(key.data()), key.size());
  }

  std::vector<std::uint8_t> kernel_data_call(
      const std::vector<std::uint8_t>& request, int* status_out = nullptr) const {
    return read_request_buffer(api_.kernel_data_call, request, status_out);
  }

  std::vector<std::uint8_t> bridge_call(
      const std::vector<std::uint8_t>& request, int* status_out = nullptr) const {
    return read_request_buffer(api_.bridge_call, request, status_out);
  }

  // Invoke another interface through the host gateway. `request` is an encoded
  // RpcRequest; the returned bytes are the encoded RpcResponse.
  std::vector<std::uint8_t> invoke_raw(
      const std::vector<std::uint8_t>& request, int* status_out = nullptr) const {
    return read_request_buffer(api_.invoke, request, status_out);
  }

  std::vector<std::uint8_t> kernel_service_call(
      const std::string& service, const std::string& method,
      const std::vector<std::uint8_t>& payload, int* status_out = nullptr) const {
    std::size_t cap = 1u << 20;
    std::vector<std::uint8_t> buffer(cap);
    const std::uint8_t* svc = reinterpret_cast<const std::uint8_t*>(service.data());
    const std::uint8_t* meth = reinterpret_cast<const std::uint8_t*>(method.data());
    const std::uint8_t* in = payload.empty() ? nullptr : payload.data();
    for (int attempt = 0; attempt < 8; ++attempt) {
      std::size_t len = 0;
      int rc = api_.kernel_service_call(
          ctx_, svc, service.size(), meth, method.size(), in, payload.size(),
          buffer.data(), buffer.size(), &len);
      if (rc == STATUS_OK) {
        buffer.resize(len);
        if (status_out != nullptr) *status_out = rc;
        return buffer;
      }
      if (rc == STATUS_BUFFER_TOO_SMALL && len > buffer.size()) {
        buffer.resize(len);
        continue;
      }
      if (status_out != nullptr) *status_out = rc;
      return {};
    }
    if (status_out != nullptr) *status_out = STATUS_ERROR;
    return {};
  }

 private:
  HostApi api_;
  void* ctx_;
};

// ---------------------------------------------------------------------------
// Plugin base class and Router.
// ---------------------------------------------------------------------------

class Plugin {
 public:
  explicit Plugin(HostContext host) : host_(std::move(host)) {}
  virtual ~Plugin() = default;

  // Bytes-to-bytes business logic. Throw RpcFailure (or std::exception) to
  // produce an error RpcResponse.
  virtual std::vector<std::uint8_t> handle(
      const std::string& service, const std::string& method,
      const std::vector<std::uint8_t>& payload) = 0;

  // The ABI invoke callback decodes the request and calls invoke_request; the
  // default implementation forwards to handle(). Override to inspect id/meta.
  virtual std::vector<std::uint8_t> invoke_request(const RpcRequest& request) {
    return handle(request.service, request.method, request.payload);
  }

  virtual int health() { return STATUS_OK; }
  virtual void deactivate() {}

  // Returns the bincode encoding of Result<Vec<Vec<u8>>, RpcError>. The default
  // is NOT_SUPPORTED (the host decodes the Err branch uniformly).
  virtual std::vector<std::uint8_t> stream(const RpcRequest& /*request*/) {
    return encode_not_supported();
  }

  // Returns the bincode encoding of Result<Vec<u8>, RpcError>.
  virtual std::vector<std::uint8_t> migrate_state(
      std::uint32_t /*from_schema*/, std::uint32_t /*to_schema*/,
      const std::vector<std::uint8_t>& /*input*/) {
    return encode_not_supported();
  }

 protected:
  HostContext host_;
};

class Router : public Plugin {
 public:
  using Handler =
      std::function<std::vector<std::uint8_t>(const std::vector<std::uint8_t>&)>;

  explicit Router(HostContext host) : Plugin(std::move(host)) {}

  void add(const std::string& service, const std::string& method, Handler handler) {
    routes_[service + '\0' + method] = std::move(handler);
  }

  std::vector<std::uint8_t> handle(
      const std::string& service, const std::string& method,
      const std::vector<std::uint8_t>& payload) override {
    auto it = routes_.find(service + '\0' + method);
    if (it == routes_.end()) {
      throw RpcFailure::not_found("no route for " + service + " / " + method);
    }
    return it->second(payload);
  }

 private:
  std::map<std::string, Handler> routes_;
};

// Builds the static descriptor. The id/version pointers point at the string
// literals passed to the entry macro, which have static storage duration.
inline PluginDescriptor make_descriptor(const char* plugin_id,
                                        const char* version,
                                        std::uint64_t interface_hash,
                                        std::uint32_t state_schema,
                                        std::uint64_t capabilities) {
  PluginDescriptor descriptor{};
  descriptor.descriptor_size = static_cast<std::uint32_t>(sizeof(PluginDescriptor));
  descriptor.abi_version = ABI_VERSION;
  descriptor.interface_hash = interface_hash;
  descriptor.api_min = API_MIN;
  descriptor.api_max = HOST_API_VERSION;
  descriptor.capabilities = capabilities;
  descriptor.plugin_id_ptr = reinterpret_cast<const std::uint8_t*>(plugin_id);
  descriptor.plugin_id_len = std::char_traits<char>::length(plugin_id);
  descriptor.version_ptr = reinterpret_cast<const std::uint8_t*>(version);
  descriptor.version_len = std::char_traits<char>::length(version);
  // artifact_hash stays zero: the host computes and verifies the digest.
  descriptor.state_schema_version = state_schema;
  descriptor.reserved = 0;
  return descriptor;
}

}  // namespace plugin
}  // namespace clevis

// ---------------------------------------------------------------------------
// Entry-point macro. Expands to the two exported symbols plus the seven ABI
// callbacks. The plugin class must be constructible as
//   PluginClass(clevis::plugin::HostContext host,
//               const std::vector<std::uint8_t>& config)
// and derive from clevis::plugin::Plugin (typically clevis::plugin::Router).
//
// One invocation per shared object. `interface_hash` is the 0x...ULL literal
// from the generated <package>.hpp; `state_schema` is a u32 literal;
// `capabilities` is a bitmask of clevis::plugin::CAP_* constants.
// ---------------------------------------------------------------------------
#define CLEVIS_PLUGIN_ENTRY(PLUGIN_CLASS, PLUGIN_ID_LITERAL,                       \
                            PLUGIN_VERSION_LITERAL, INTERFACE_HASH_VALUE,         \
                            STATE_SCHEMA_VALUE, CAPABILITIES_VALUE)              \
  extern "C" {                                                                    \
  static void* clevis_cpp_create_##PLUGIN_CLASS(                                  \
      const ::clevis::plugin::HostApi* host_api, void* host_ctx,                  \
      const std::uint8_t* config_ptr, std::size_t config_len) {                   \
    if (host_api == nullptr || (config_len > 0 && config_ptr == nullptr)) {      \
      return nullptr;                                                             \
    }                                                                             \
    if (host_api->abi_version != ::clevis::plugin::ABI_VERSION) {                 \
      return nullptr;                                                             \
    }                                                                             \
    try {                                                                         \
      ::clevis::plugin::HostContext host(*host_api, host_ctx);                      \
      std::vector<std::uint8_t> config;                                            \
      if (config_len > 0) {                                                       \
        config.assign(config_ptr, config_ptr + config_len);                       \
      }                                                                           \
      return new PLUGIN_CLASS(host, config);                                      \
    } catch (...) {                                                               \
      return nullptr;                                                             \
    }                                                                             \
  }                                                                               \
                                                                                  \
  static int clevis_cpp_invoke_##PLUGIN_CLASS(                                     \
      void* instance, const std::uint8_t* request_ptr, std::size_t request_len,   \
      std::uint8_t* response_ptr, std::size_t response_cap,                       \
      std::size_t* response_len) {                                                 \
    using namespace ::clevis::plugin;                                             \
    if (instance == nullptr || response_len == nullptr ||                         \
        (request_len > 0 && request_ptr == nullptr)) {                            \
      return STATUS_ERROR;                                                        \
    }                                                                             \
    std::vector<std::uint8_t> out;                                               \
    try {                                                                         \
      RpcRequest request = decode_request(request_ptr, request_len);             \
      auto* plugin = static_cast<PLUGIN_CLASS*>(instance);                        \
      std::vector<std::uint8_t> payload;                                         \
      try {                                                                       \
        payload = plugin->invoke_request(request);                                \
      } catch (const RpcFailure& failure) {                                       \
        out = encode_response(request.id, false, {}, &failure.error);            \
        return write_bytes(out, response_ptr, response_cap, response_len);        \
      } catch (const std::exception& error) {                                     \
        RpcError rpc_error("INTERNAL", error.what());                             \
        out = encode_response(request.id, false, {}, &rpc_error);                \
        return write_bytes(out, response_ptr, response_cap, response_len);        \
      } catch (...) {                                                             \
        RpcError rpc_error("PANIC", "plugin threw an unknown exception");        \
        out = encode_response(request.id, false, {}, &rpc_error);                \
        return write_bytes(out, response_ptr, response_cap, response_len);        \
      }                                                                           \
      out = encode_response(request.id, true, payload, nullptr);                  \
    } catch (const std::exception& error) {                                       \
      RpcError rpc_error("DECODE", error.what());                                 \
      out = encode_response(0, false, {}, &rpc_error);                          \
    } catch (...) {                                                               \
      RpcError rpc_error("DECODE", "malformed request frame");                    \
      out = encode_response(0, false, {}, &rpc_error);                           \
    }                                                                             \
    return write_bytes(out, response_ptr, response_cap, response_len);            \
  }                                                                               \
                                                                                  \
  static int clevis_cpp_health_##PLUGIN_CLASS(void* instance) {                   \
    using namespace ::clevis::plugin;                                             \
    if (instance == nullptr) return STATUS_ERROR;                                 \
    try {                                                                         \
      return static_cast<PLUGIN_CLASS*>(instance)->health() == STATUS_OK          \
                 ? STATUS_OK                                                      \
                 : STATUS_ERROR;                                                  \
    } catch (...) {                                                               \
      return STATUS_ERROR;                                                        \
    }                                                                             \
  }                                                                               \
                                                                                  \
  static void clevis_cpp_deactivate_##PLUGIN_CLASS(void* instance) {             \
    if (instance == nullptr) return;                                              \
    try {                                                                         \
      static_cast<PLUGIN_CLASS*>(instance)->deactivate();                         \
    } catch (...) {                                                               \
    }                                                                             \
  }                                                                               \
                                                                                  \
  static void clevis_cpp_destroy_##PLUGIN_CLASS(void* instance) {                 \
    if (instance == nullptr) return;                                              \
    try {                                                                         \
      delete static_cast<PLUGIN_CLASS*>(instance);                                \
    } catch (...) {                                                               \
    }                                                                             \
  }                                                                               \
                                                                                  \
  static int clevis_cpp_stream_##PLUGIN_CLASS(                                    \
      void* instance, const std::uint8_t* request_ptr, std::size_t request_len,   \
      std::uint8_t* response_ptr, std::size_t response_cap,                       \
      std::size_t* response_len) {                                                 \
    using namespace ::clevis::plugin;                                             \
    if (instance == nullptr || response_len == nullptr ||                         \
        (request_len > 0 && request_ptr == nullptr)) {                            \
      return STATUS_ERROR;                                                        \
    }                                                                             \
    std::vector<std::uint8_t> out;                                               \
    try {                                                                         \
      RpcRequest request = decode_request(request_ptr, request_len);             \
      out = static_cast<PLUGIN_CLASS*>(instance)->stream(request);               \
    } catch (...) {                                                               \
      out = encode_result_error("PANIC", "stream callback failed");              \
    }                                                                             \
    return write_bytes(out, response_ptr, response_cap, response_len);          \
  }                                                                               \
                                                                                  \
  static int clevis_cpp_migrate_##PLUGIN_CLASS(                                   \
      void* instance, std::uint32_t from_schema, std::uint32_t to_schema,        \
      const std::uint8_t* input_ptr, std::size_t input_len,                       \
      std::uint8_t* response_ptr, std::size_t response_cap,                       \
      std::size_t* response_len) {                                                \
    using namespace ::clevis::plugin;                                             \
    if (instance == nullptr || response_len == nullptr ||                         \
        (input_len > 0 && input_ptr == nullptr)) {                                \
      return STATUS_ERROR;                                                        \
    }                                                                             \
    std::vector<std::uint8_t> input;                                             \
    if (input_len > 0) input.assign(input_ptr, input_ptr + input_len);           \
    std::vector<std::uint8_t> out;                                               \
    try {                                                                         \
      out = static_cast<PLUGIN_CLASS*>(instance)->migrate_state(                  \
          from_schema, to_schema, input);                                         \
    } catch (...) {                                                               \
      out = encode_result_error("PANIC", "state migration failed");             \
    }                                                                             \
    return write_bytes(out, response_ptr, response_cap, response_len);            \
  }                                                                               \
  }  /* extern "C" */                                                             \
                                                                                  \
  extern "C" CLEVIS_PLUGIN_EXPORT ::clevis::plugin::PluginDescriptor*            \
  clevis_plugin_descriptor() {                                                    \
    static const ::clevis::plugin::PluginDescriptor descriptor =                   \
        ::clevis::plugin::make_descriptor(                                         \
            PLUGIN_ID_LITERAL, PLUGIN_VERSION_LITERAL,                            \
            static_cast<std::uint64_t>(INTERFACE_HASH_VALUE),                    \
            static_cast<std::uint32_t>(STATE_SCHEMA_VALUE),                       \
            static_cast<std::uint64_t>(CAPABILITIES_VALUE));                     \
    return const_cast<::clevis::plugin::PluginDescriptor*>(&descriptor);          \
  }                                                                               \
                                                                                  \
  extern "C" CLEVIS_PLUGIN_EXPORT ::clevis::plugin::PluginApi                     \
  clevis_plugin_entry() {                                                         \
    ::clevis::plugin::PluginApi api{};                                            \
    api.abi_version = ::clevis::plugin::ABI_VERSION;                              \
    api.create = &clevis_cpp_create_##PLUGIN_CLASS;                                \
    api.invoke = &clevis_cpp_invoke_##PLUGIN_CLASS;                              \
    api.health = &clevis_cpp_health_##PLUGIN_CLASS;                              \
    api.deactivate = &clevis_cpp_deactivate_##PLUGIN_CLASS;                      \
    api.destroy = &clevis_cpp_destroy_##PLUGIN_CLASS;                            \
    api.stream = &clevis_cpp_stream_##PLUGIN_CLASS;                                \
    api.migrate_state = &clevis_cpp_migrate_##PLUGIN_CLASS;                       \
    return api;                                                                    \
  }

#endif  // CLEVIS_PLUGIN_HPP
