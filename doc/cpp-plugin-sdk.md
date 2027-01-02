# C++ 插件 SDK（`clevis sdk generate --lang cpp`）

Clevis 插件的 C++ 入口由代码生成器统一产出，不再需要手写 ABI 结构或 bincode
编解码。生成器把一份**零第三方依赖、header-only 的 C++17 运行时**
（`include/clevis_plugin.hpp`）原样写到 SDK 目录，并为 `server` / `both`
模式生成可直接编译成动态库的 `src/plugin_main.cpp` 脚手架。

- ABI：`ABI_VERSION = 6`（与 `clevis-abi` 一致）。
- HostApi：仅支持 **v11**（描述符 `api_min = api_max = 11`），没有 v9/v10 兼容层；
  旧的 `1..=9`、`9..=11`、`10..=11` 等范围会被宿主 `negotiate_host_api`  fail-closed 拒绝。
- 线格式：bincode 1.3.3，little-endian、Fixint。
- 运行时头同时可被 GCC/Clang（Linux/macOS）与 MSVC（Windows）编译；自动化
  `g++` + `dlopen` 往返测试在 Linux 上运行（见文末“验证”）。

## 1. 生成

```bash
# 仅类型/常量与 Client、ServerHandler 声明
clevis sdk generate plugins/example/plugin-a --lang cpp --mode both --out sdk/cpp

# 校验已生成产物与当前 manifest/生成器一致（CI 用）
clevis sdk check plugins/example/plugin-a --lang cpp --mode both --out sdk/cpp
```

`--mode` 取值 `types | client | server | both | docs`，`--transport` 取值
`in-process`（默认，生成可 `dlopen` 的入口）或 `remote`（只生成服务端声明，
不生成本地入口，因为服务端部署在别处）。

### 产物文件

| 文件 | 生成条件 | 作用 |
| --- | --- | --- |
| `include/<package>.hpp` | 除 `docs` 外所有模式 | 类型化 struct、`Transport`、`Client`、`ServerHandler`、`PROVIDE_*_PATH` / `IMPORT_*_PATH` 常量、接口哈希等 |
| `include/clevis_plugin.hpp` | 除 `docs` 外所有模式 | 规范化运行时：`repr(C)` 布局、bincode 读写、`Plugin`/`Router`/`HostContext`、`CLEVIS_PLUGIN_ENTRY` 宏 |
| `src/<package>.cpp` | `client` / `both` | 类型化 `Client` 方法实现 |
| `src/plugin_main.cpp` | `server` / `both` 且 `--transport in-process` | 插件入口脚手架：`Router` 子类 + `CLEVIS_PLUGIN_ENTRY` |
| `README.md` | 仅 `docs` | 人类可读的接口文档 |
| `sdk.json` | 每次生成 | 每个文件的 sha256、接口哈希、生成器版本、模式与 transport |

`package` 默认由插件 id 规范化得到（`cpp-echo` → `cpp_echo`），也可用
`--package <name>` 覆盖；`plugin_main.cpp` 与头文件中的命名空间随之变化。

## 2. 运行时头 `include/clevis_plugin.hpp`

该头文件由 `clevis-codegen` 的 `templates/clevis_plugin.hpp` 通过
`include_str!` 嵌入，**不要手改生成目录里的副本**；需要调整运行时请改模板并
重新生成。它提供：

- 与 Rust `clevis-abi` 逐字段对齐的 `PluginDescriptor`（104 字节）、
  `PluginApi`（64 字节，7 个回调，`migrate_state` 在偏移 56）、
  `HostApi`（272 字节，33 个回调，首个 `invoke` 在偏移 8，末尾
  `bridge_call` 在偏移 264），并用 `static_assert(sizeof/offsetof)` 锁定布局；
  不使用 `#pragma pack`。
- 小端 Fixint 的 `Writer` / `Reader`，以及 `RpcRequest`、`RpcResponse`、
  `RpcError`、`RpcFailure`。
- `Plugin` 基类（`handle` / `invoke_request` / `health` / `deactivate` /
  `stream` / `migrate_state`，含异常边界）与按 `service + '\0' + method`
  分发的 `Router`。
- `HostContext`：对 `caller_id`、`caller_mount`、`vkernel_id`、
  `state_get/set/delete`、`kernel_data_call`、`kernel_service_call`、
  `bridge_call`、`invoke_raw` 等 HostApi v11 回调的两阶段缓冲封装。构造时**按值拷贝** `HostApi` 表（`HostContext(const HostApi& api, void* host_ctx)`），`host_.api()` 返回的指针指向该 `HostContext` 自身的 `api_` 成员，随持有它的 `HostContext` 对象（`Plugin` 基类的 `host_` 成员）存活、移动/销毁后失效，不依赖宿主 `create(host_api, ...)` 传入的表指针在调用返回后仍然有效。
- `CLEVIS_PLUGIN_ENTRY(CLASS, ID, VERSION, HASH, SCHEMA, CAPS)` 宏：导出
  `clevis_plugin_entry()`（按值返回 `PluginApi`，与 Rust
  `unsafe extern "C" fn() -> PluginApi` 一致）和
  `clevis_plugin_descriptor()`（返回 `const PluginDescriptor*`），并为 7 个
  ABI 回调加上 `try/catch` 异常边界，panic/异常会被转成错误响应而不是越过
  `extern "C"` 边界。

## 3. 实现业务逻辑

生成的 `src/plugin_main.cpp` 是一个字节到字节的回显脚手架：

```cpp
#include "clevis_plugin.hpp"
#include "cpp_echo.hpp"

namespace {

class GeneratedPlugin : public clevis::plugin::Router {
 public:
  GeneratedPlugin(clevis::plugin::HostContext host,
                   const ::std::vector<::std::uint8_t>& config)
      : clevis::plugin::Router(::std::move(host)) {
    (void)config;
    add(::clevis::sdk::cpp_echo::PROVIDE_DEMO_ECHO_PATH, "ping",
        [](const ::std::vector<::std::uint8_t>& payload)
            -> ::std::vector<::std::uint8_t> {
          // TODO: 替换为真实业务逻辑；payload 是方法的 bincode 入参。
          return payload;
        });
  }
};

}  // namespace

CLEVIS_PLUGIN_ENTRY(GeneratedPlugin, "cpp-echo", "0.1.0",
                    0x5bfc9e90f33d9585ULL, 1u,
                    clevis::plugin::CAP_SYNC)
```

- `add(service_path, method, handler)` 的 key 是 `service + '\0' + method`；
  未注册的方法由 `Router` 抛出 `RpcFailure::not_found`，宿主收到
  `ok=false` 且 `error.code = "NOT_FOUND"` 的 `RpcResponse`。
- handler 抛出 `clevis::plugin::RpcFailure` 会使用其 `code/message`；抛出
  其它 `std::exception` 会得到 `INTERNAL`，未知异常得到 `PANIC`。
- 需要访问宿主能力时，在构造函数里保存 `HostContext`（基类 `host_` 已保存，
  派生类可通过 `host_` 或自行持有），调用 `host_.state_get(...)`、
  `host_.bridge_call(...)` 等。
- 需要自定义 `invoke_request`（读取请求 `id/service/method` 元数据）、
  `stream`、`migrate_state`、`health`、`deactivate` 时，从 `Plugin` 派生并
  `override` 对应虚函数；`stream` / `migrate_state` 的默认实现返回
  `Result::Err(NOT_SUPPORTED)` 的 bincode 编码。
- 能力位 `CAP_SYNC / CAP_STREAM / CAP_STATE_MIGRATION / CAP_EVENTS /
  CAP_SHM / CAP_KERNEL_SERVICE` 按实际实现按位或后传给宏；只实现同步
  一元调用时传 `CAP_SYNC`。

> 生成的 `<package>.hpp` 同时提供类型化 `Client`（供其它插件/测试以类型安全
> 方式调用本插件）。服务端入口目前使用字节级 `Router`，方法的结构化编解码由
> 插件自行用 `Writer/Reader` 或与 manifest 对应的 struct 完成。

## 4. 编译为动态库

### Linux（GCC/Clang）

```bash
g++ -std=c++17 -O2 -Wall -Wextra -fPIC -shared \
    -I sdk/cpp/include \
    sdk/cpp/src/cpp_echo.cpp \
    sdk/cpp/src/plugin_main.cpp \
    -o libcpp_echo.so
```

`cpp_echo.cpp` 只在 `client`/`both` 模式存在；`server` 模式只编译
`src/plugin_main.cpp`。运行时头是 header-only，无需额外链接库；`dlopen`
本身在 glibc ≥ 2.34 位于 libc，旧系统需要 `-ldl`（仅测试 harness 需要，插件
自身不直接使用 `dlopen`）。

确认导出符号：

```bash
nm -D --defined-only libcpp_echo.so | grep clevis_plugin_
# T clevis_plugin_descriptor
# T clevis_plugin_entry
```

### Windows（MSVC）

运行时头使用 `__declspec(dllexport)` 导出两个入口符号，可用 Visual Studio
开发者命令行：

```bat
cl /std:c++17 /O2 /EHsc /LD /I sdk\cpp\include ^
   sdk\cpp\src\cpp_echo.cpp sdk\cpp\src\plugin_main.cpp ^
   /Fe:cpp_echo.dll
```

`/EHsc` 必须开启以保证 `catch (const std::exception&)` 异常边界生效。Windows
CI（`.github/workflows/windows.yml`）目前只对 Rust 工作区执行
`cargo check/test`；C++ 产物的编译/加载往返在 Linux 上由自动化测试覆盖。

## 5. 线格式与两阶段缓冲（实现自定义回调时必读）

`invoke` 的请求/响应分别是 `RpcRequest` / `RpcResponse`：

```text
RpcRequest  = u32 version(=1) | u64 id | String service | String method | Vec<u8> payload
RpcResponse = u32 version(=1) | u64 id | u8 ok | Vec<u8> payload | Option<RpcError> error
RpcError    = String code | String message
```

bincode 1.3.3 Fixint 的关键宽度：

- `String` / `Vec<u8>`：`u64` 小端长度前缀 + 原始字节；`bool` 为 1 字节。
- **`Option<T>` 标签是 1 字节 `u8`**：`None=0`、`Some=1`（`RpcResponse.error`
  用它）。
- **普通枚举与 `Result<T,E>` 的变体索引是 4 字节 `u32`**（Fixint 小端）：
  `Ok=0`、`Err=1`。`stream` 返回 `Result<Vec<Vec<u8>>, RpcError>`，
  `migrate_state` 返回 `Result<Vec<u8>, RpcError>`，二者的 `Err` 分支都是
  `u32 tag=1` + `RpcError` 两个 String。

`invoke` / `stream` / `migrate_state` 以及 HostApi 的所有缓冲型回调都遵循
**两阶段缓冲契约**：当 `response_cap < 所需长度` 时，回调把所需长度写入
`*response_len` 并返回 `STATUS_BUFFER_TOO_SMALL`（`1`），**不拷贝**内容；
调用方按 `*response_len` 扩容后以相同入参重试，直到返回 `STATUS_OK`（`0`）。
运行时的 `write_bytes` 与 `HostContext` 封装已实现该逻辑（最多重试 8 次）。
状态码：`OK=0 / BUFFER_TOO_SMALL=1 / ERROR=2 / PERMISSION_DENIED=3 /
NOT_FOUND=4 / UNAVAILABLE=5 / NOT_SUPPORTED=6 / CANCELLED=7 / TIMEOUT=8`。

## 6. 验证

### 自动化往返测试（Linux，需要 `g++`）

`clevis-codegen` 的
`cpp_runtime_plugin_entry_dlopen_roundtrip_with_real_rpc_decoder` 会：

1. 用真实生成器产出 `both` 模式 SDK 到临时目录；
2. 用 `g++ -std=c++17 -fPIC -shared` 编译 `cpp_echo.cpp + plugin_main.cpp`
   为 `.so`，再编译一个 `dlopen/dlsym` harness；
3. 经真实 ABI 调用 `clevis_plugin_descriptor` / `clevis_plugin_entry` /
   `create` / `invoke`（含 4 字节探测缓冲的 `BUFFER_TOO_SMALL` 两阶段）/
   `stream` / `migrate_state` / `health` / `deactivate` / `destroy`；
4. 用 `clevis_rpc::decode_response` 与 `decode_typed::<Result<...>>`
   （Rust 端权威 bincode 解码器）校验：二进制 payload 原样回显、未知方法得到
   `NOT_FOUND`、`stream`/`migrate` 默认 `NOT_SUPPORTED`，并比对描述符中的
   `abi=6`、`api=11-11`、插件 id/version 与 `interface_hash`。

```bash
RUSTUP_TOOLCHAIN=1.100.1 cargo test -p clevis-codegen --locked
```

无 `g++` 时该测试打印 `g++ unavailable; skipping` 并通过；非 Linux 平台编译
一个同名空测试，保证 Windows `cargo test --lib --bins` 可运行。

### 手动检查

```bash
clevis sdk generate plugins/example/plugin-a --lang cpp --mode both --out /tmp/sdk-cpp
g++ -std=c++17 -O2 -fPIC -shared -I/tmp/sdk-cpp/include \
    /tmp/sdk-cpp/src/*.cpp -o /tmp/libplugin.so
```

随后可让 clevis 宿主按普通插件加载（描述符 `artifact_hash` 为 0 时宿主只计算
并在非零时校验摘要；构建流水线嵌入摘要后会强制匹配）。
