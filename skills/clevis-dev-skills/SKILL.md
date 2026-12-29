---
name: clevis-dev-skills
description: Clevis 原生插件内核（插件 ABI v6 / HostApi v11）的开发与使用指南。覆盖 plugin.clevis 与 bundle.clevis 声明语法、mount 挂载路径与 effective/logical 路由原理、grant/scope/import 两层权限、插件接口声明与调用、生命周期 close/initial 同步交接、Rust/C++ 插件与 6 语言 SDK 代码生成、clevis CLI（rpc/idl/sdk/build/install/call/grant/apply/plugin/config/trust/vkernel）、内核全局插件仓库与 v-kernel、plugins-repo 可移植包、cicd 安装包构筑以及 plugin-bridge worker。当任务涉及 Clevis 仓库、clevis 插件或插件包、plugin.clevis、clevis rpc/sdk/idl、clevis call/grant/apply/reload、HostApi、plugin-bridge、cicd 打包、plugins-repo 或生命周期状态交接等内容时使用。
---

# Clevis 开发指南（插件 / 挂载路由 / 接口 / CLI / 代码生成）

适用基线：2026-12-29 `main`（含内核级全局插件仓库、`plugins-repo` 导出/导入、`cicd` 安装包构筑与生命周期 close/initial 同步交接）：**插件 ABI v6**、**HostApi v11**（当前 SDK 导出 `api_min=api_max=11`；host 接受 `api_min==11 && api_max>=11`，所有 `api_min<11` 的旧范围如 `9..=11`/`10..=11` 均被 loader 以 `AbiMismatch` 拒绝）、RPC v1、控制协议 v1。
命令行中 `$CLEVIS` = 已构建的 `clevis`，`$HOST` = `clevis-host`；插件 worker 无独立二进制（由 `plugin-bridge` 内嵌运行时并以 `clevis-host plugin-process` 模式启动）。仓库根以 `$REPO` 表示。

## 1. 一分钟模型

- Clevis = 宿主 `clevis-host`（UDS 控制 socket + 原生插件运行时）+ CLI `clevis` + 可选 `plugin-bridge` worker 进程组（插件内嵌运行时，通过 `clevis-host plugin-process` 启动，无独立 `clevis-worker` 二进制）。
- 一个插件 = 一个插件目录：`plugin.clevis`（声明式清单）+ 恰好 **1 个** `*.so`（根目录或 `lib/` 下；Rust `cdylib` 最常见）。
- 清单声明：插件 id/版本/描述、`layer`（`v-kernel`/`kernel-public`/`kernel-internal`）、`requires kernel ...`、`mount` 挂载点、`provide` 提供的接口、`import` 依赖的接口、`struct` 类型；`initial`/`close` 生成生命周期接口，其中标准 `rpc initial(bytes) -> bytes` 会由宿主自动调用。
- 宿主发现插件 → 建立路由（服务完整路径 → provider 插件）→ 调用时先过权限（grant/scope，失败 `PERMISSION_DENIED`），再对插件调用方做 manifest 校验（import/own provide，失败 `POLICY_DENIED`）。
- 所有接口调用都是 `RpcRequest { service, method, payload: bytes }`；`payload` 是不透明字节，结构化类型用生成代码的 bincode `encode_typed/decode_typed` 编解码；`clevis call` 只做**原始字节透传**。
- 多插件仓库/包用 `bundle.clevis` 显式列出成员目录；每个成员仍有自己的 `plugin.clevis`。
- 内核维护全局插件仓库/目录：`clevis plugin load <package-dir>` 发布、`clevis plugin catalog` 查看、`clevis vkernel install/uninstall` 把仓库插件 pin 到实例；`/common/plugins-repo` 管理库存/可移植 ZIP 包，`/common/cicd` 按 profile 构筑插件 bundle 与 DEB/RPM/NSIS/portable 安装包。

仓库地图：
- `crates/foundation/clevis-manifest`：`.clevis` 解析/校验、bundle、路径规范化、interface hash
- `crates/foundation/clevis-abi`：ABI v6 / HostApi v11；`crates/runtime/clevis-plugin-sdk`：Rust SDK
- `crates/foundation/clevis-codegen`：Rust 绑定 + C/C++/TypeScript/Python/Go SDK 生成器
- `crates/app/{clevis-cli,clevis-host,clevis-worker}`（`clevis-worker` 是库，由 `plugin-bridge` 内嵌，不生成独立 worker 二进制）；插件示例在 `plugins/example/`、`plugins/common/`、`plugins/sys/`
- 文档：`doc/rpc-v1.md`（协议/ABI/权限）、`doc/common-storage.md`、`doc/clevis-gateway.md`、`doc/cicd.md`、`doc/plugins-repo.md`

## 2. 按任务查表

| 要做的事 | 读哪个参考 |
|---|---|
| 写/改 `plugin.clevis`、`bundle.clevis`：全部语句、类型系统、方法 kind、生命周期、校验规则 | [references/manifest-dsl.md](references/manifest-dsl.md) |
| 挂载路径/命名空间原理、logical vs effective 路由、grant/scope/trust、YAML apply、发现与目录布局 | [references/mount-routing-permissions.md](references/mount-routing-permissions.md) |
| 用 Rust 写插件：`Plugin` trait、`export_plugin!`、`HostContext` 接口调用、state/stream/event/shm、迁移 | [references/plugin-sdk-rust.md](references/plugin-sdk-rust.md) |
| 代码生成与构建：`rpc generate/check`、`idl export`、`sdk generate/check/pack`、C/C++ SDK、`build`/`install`/`trust` | [references/codegen-and-sdk.md](references/codegen-and-sdk.md) |
| CLI 命令与参数、两套 `clevis.conf`、启动宿主、开发闭环、vkernel、报错排查、可复制脚本 | [references/cli-workflows.md](references/cli-workflows.md) |
| plugin-bridge worker 插件、执行策略、`/system/plugin-bridge/control`、`layer kernel-public` / v-kernel | [references/worker-vkernel.md](references/worker-vkernel.md) |
| 内核全局插件仓库、`/common/plugins-repo` 可移植包导出/导入、`/common/cicd` 制品选择与安装包构筑 | [references/repository-cicd-packaging.md](references/repository-cicd-packaging.md) |

## 3. 挂载路径与命名空间原理

1. **路径规范化**：必须以 `/` 开头；忽略空段与 `.`；拒绝 `..`（甚至含 `..` 的段）和空白/NUL。`/demo//a/` → `/demo/a`。
2. **`mount` 是命名空间/映射前缀，不是前缀路由**：
   - 普通插件的业务 `provide` 路径必须在自己的 `mount` 之下（例外：`initial`/`close` 自动生成的 `/common/initial/<id>`、`/common/close/<id>`）。
   - **logical path** = 清单 `provide` 写的稳定逻辑名；**effective path** = 运行时真正注册的路径。若配置了 mount override（`apply` 的 `spec.mount` 或持久化的 `plugins.mount`），则把 `provide` 路径中 declared mount 前缀替换为 override 前缀，后缀不变。
   - 例：`mount /demo` + `provide /demo/echo` → override `/team/alpha/a` 后 effective = `/team/alpha/a/echo`，logical 仍为 `/demo/echo`。
3. **路由是完整路径精确匹配**：先查 effective 路径表，再查 logical 路径表；命中后宿主把 `request.service` 改写成 logical path 再交给插件（插件代码里用 logical 常量分发）。
4. **冲突规则**：
   - 两个插件的 `mount` 互为段边界前缀 → 加载/apply 拒绝（`/demo` 与 `/demo2` 不冲突，`/demo` 与 `/demo/sub` 冲突）。
   - 同一服务路径多个 provider：`priority` 高者胜；相同 `priority` 报 provider conflict。
5. **受保护命名空间**：
   - `/system/**`：固定系统根；普通插件不能 mount/provide，也不能通过 grant 获得（运行时二次拦截）。只有 `host`/`cli` 内部身份和 `trust_class=system` 插件可用。
   - `/common/**`：共享系统服务命名空间（`/common/storage`、`/common/registry`、`/common/clevis-gateway`、`/common/plugins-repo`、`/common/cicd`）。普通插件只能 `import` + 被 grant 后调用，不能挂载或 provide（自己的 `initial`/`close` 例外）。
   - `/initial/**`、`/close/**` 为遗留保留前缀，不可用；`/ui` **不是**强制保留根（只是 UI 约定，普通插件可挂 `/ui/<owner>`）。
6. **目录与信任**：`<plugin_dir>/sys/**`、`<plugin_dir>/common/**` 下的插件是 `trust_class=system`（strict 模式免签名）；其他目录是 `ordinary`（strict 模式必须签名且公钥在 `trusted_keys`）。
7. **插件发现**：从 `plugin_dir` 递归扫描；遇到 `bundle.clevis` 按清单展开并停止向下递归；遇到 `plugin.clevis` 作为单插件并停止向下递归。每个插件目录必须恰好 1 个 `.so`。

### 3.1 一次调用要同时满足什么（权限两层闸门）

调用方 `caller` 调用 `service`：

1. 协议版本受支持（RPC v1）。
2. **grant 层**：`caller` 有覆盖 `service` 的直接或 scope 继承 grant（路径按段边界覆盖子树，支持尾部 `/**`；不支持 `/` 根授权）；`/system/**` 还要求 caller 是 `host`/`cli` 或 system 插件。失败 → `PERMISSION_DENIED`。
3. **manifest 层（仅插件 caller）**：目标是自己的 provide，或位于自己某个 `import` 路径的段边界子树内；否则 `POLICY_DENIED`。非插件身份（`cli`、`host`）跳过这一层。
4. **路由层**：effective 或 logical 完整路径存在且 provider generation 处于 accepting；否则 `NOT_FOUND`。

要点：授权**先于**路由（给不存在的服务 grant 也会成功；未授权访问不存在的服务先报 `PERMISSION_DENIED`）。`clevis call` 默认 caller 是 `cli`，用 `--as <caller>` 切换。

## 4. 接口声明与调用（最小示例）

`plugins/example/plugin-a/plugin.clevis`（真实文件裁剪）：

```clevis
plugin plugin-a 0.1.0
description Demo native plugin A with typed state, RPC, async and streaming operations
mount /demo/a
state 1
concurrency 4

struct RememberRequest {
  key: string
  value: string
}

struct RememberResponse {
  key: string
  value: string
}

import /demo/b 1 {
  description Ping dependency provided by plugin-b
  ping
}

provide /demo/a 1 {
  description Demo business service A exposed by plugin-a
  rpc ping(bytes) -> bytes
  rpc remember(RememberRequest) -> RememberResponse
  stream chunks(bytes) -> stream bytes
}
```

- 顶层 `description` 与每个 `import`/`provide` 块的 `description` **必填**。
- 类型：`bytes`、`string`、`bool`、`i8..i64`、`u8..u64`、`f32/f64`、已定义 struct、`list<T>`、`option<T>`；**没有** `stream<T>` 类型、`unit`、`map`、`enum`。
- 方法 kind：`rpc`（一元）、`rpc_async`（异步 task）、`stream`（响应流，写 `stream chunks(bytes) -> bytes` 或 `-> stream bytes`）、`subscribe events(EventType)`（无 `->`）、`mmap`。import 块内可只写裸方法名（等价 `rpc name(bytes) -> bytes`），provide 必须写完整签名。
- `initial { description ... rpc bootstrap(bytes) -> bytes }` → 自动生成 `/common/initial/<id>`（至少一个方法；自定义方法仍只由外部调用）。
- **标准自动恢复钩子**：`initial { description ... rpc initial(bytes) -> bytes }`（方法名和签名必须精确）由宿主在插件加载/重载（以及失败回滚恢复旧 generation）时自动调用，payload JSON `{plugin_id,reason,version,previous_version,timeout_ms}`；`reason` 为 `load`/`reload`/`rollback`；权限按插件自身调用普通 import，使用前需已有 grant。回调在候选路由提交前执行且占用实例池，不要通过 RPC 调回自身 provide 路由（可能 NOT_FOUND/死锁），直接调用内部函数或依赖服务。其他 `initial` 方法不会自动调用。
- `close { description ... rpc close(bytes) -> bytes }` → `/common/close/<id>`（必须恰好是 `rpc close(bytes) -> bytes`；重载同步交接/卸载/回滚退役前宿主发送优雅关闭信号，payload `{plugin_id,reason,timeout_ms}`，`reason` 为 `unload`/`reload`/`rollback`）。
- 接口版本是路径后的整数（≥1）；插件版本是字符串。`state N` 是状态 schema 版本（≥1，默认 1，不是字段定义）。`priority` 默认 0，`concurrency` 默认 1（1..=256），`backend` 默认 `native`。

调用接口（插件内部）：

```rust
use rpc::imports::demo_b::Client as BClient;
let reply = BClient::new(&self.host).ping(b"hello".to_vec())?; // 同步；走 HostContext::invoke
// 异步/流/事件/state 直接用 HostContext：invoke_async/invoke_stream/event_publish/state_get...
```

外部/Agent 调用已有插件：

```bash
$CLEVIS plugin status --socket "$SOCK"            # 看已加载插件、services（effective 路径）、generation 状态
$CLEVIS call /demo/a ping --payload hello --as cli --socket "$SOCK"
# => {"bytes":6,"ok":true,"payload":"pong A","payload_hex":"706f6e672041"}
$CLEVIS call /demo/a remember --hex <bincode hex> --socket "$SOCK"   # 类型化接口需自行按 bincode 编码
```

- 发现/描述接口可经受控网关 `/common/clevis-gateway`（`discover`/`describe`/`invoke`，JSON 负载，只支持一元 `rpc`）：

```bash
$CLEVIS grant cli /common/clevis-gateway --socket "$SOCK"
$CLEVIS call /common/clevis-gateway discover --payload '{"query":"demo"}' --socket "$SOCK"
$CLEVIS call /common/clevis-gateway invoke --payload '{"service":"/demo/a","method":"ping","payload":"hi"}' --socket "$SOCK"
```

（网关返回的是嵌套 JSON 字符串，需二次解析；`payload` 按目标方法的 `TypeExpr` 从 JSON 转换：`bytes` 参数传 JSON 字符串（UTF-8 原始字节）或整数数组（原始字节）、其他 JSON 值按紧凑 JSON 字节；入参不支持 `{"bytes_hex":...}`（该形态只用于输出）。详见 `doc/clevis-gateway.md`。）

## 5. CLI 速查（先看这 10 条）

| 目的 | 命令 |
|---|---|
| 顶层帮助（**没有** `--version`；大多数子命令无 `--help`，例外 `repo help|--help|-h`、`vkernel --help/help|-h`、`data-dir --help/help|-h`、`registry --help/-h`） | `$CLEVIS --help`；`$CLEVIS repo help` |
| 生成/校验 Rust 绑定 | `$CLEVIS rpc generate <plugin-dir\|bundle-dir>`；`$CLEVIS rpc check <dir>` |
| 导出 IDL IR | `$CLEVIS idl export <plugin-dir> [--out FILE]` |
| 生成多语言 SDK | `$CLEVIS sdk generate <dir> --lang rust\|c\|cpp\|typescript\|python\|go --mode client\|server\|both\|types\|docs --out DIR [--package P] [--transport T]`；`sdk check` 同参数；`sdk pack` 只落盘并标 `packed:true` |
| 构建/安装插件 | `$CLEVIS build <src> --backend cargo --out DIR` → `<out>/<id>/<version>-<sha12>/`；`$CLEVIS install <artifactDir> --socket S`（或 `update` / `plugin install`） |
| 启动宿主 | 普通：`$HOST serve --config clevis.conf`（**必须**有 `sys/nexusdb`）；vkernel：`$HOST serve --headless --config-root CFG --plugin-dir DIR` |
| 授权 | `$CLEVIS grant <id> <path> --socket S`；`revoke`；`scope list\|get\|set\|remove` |
| 声明式部署 | `$CLEVIS apply -f res.yaml [--dry-run] [--prune] [--namespace NS] --socket S` |
| 调接口 | `$CLEVIS call <service> <method> [--payload TEXT\|--hex HEX] [--as CALLER] --socket S` |
| 生命周期/排错 | `plugin status\|reload\|rollback\|enable\|disable\|unload`；`config get\|set\|reload`；`snapshot [list\|show\|diff\|replay\|restore]`；`audit` |
| 内核仓库与 CI/CD | `plugin load <package-dir>` / `plugin catalog`；`vkernel install\|uninstall <id> <plugin_id>`；`call /common/plugins-repo list\|export_bundle\|import_archive ...`；`call /common/cicd profiles\|plan\|build ...`（见 [references/repository-cicd-packaging.md](references/repository-cicd-packaging.md)） |

全局规则：
- 控制命令默认 socket 是 **CWD 下的 `.clevis-control.sock`**；始终显式传 `--socket <绝对短路径>`。token 默认自动读 `<socket>.token`（也可 `--token`/`--token-file`/`CLEVIS_CONTROL_TOKEN`）。
- socket 路径受 `SUN_LEN` 限制（≤ ~107 字节）：运行目录用 `/tmp/<短名>`。
- 两套配置不要混：`clevis-host serve --config` 用 **host conf（11 键**：`plugin_dir/data_dir/autostart_dir/control_socket/bridge_socket/db_shards/trust_policy/trusted_keys/retire_delay_ms/drain_timeout_ms/default_concurrency`，支持 `${ENV}`，相对路径相对 conf 目录；已无 `bridge_worker`）；`clevis init/repo/vkernel` 用 **profile conf（9 键**，`data_dir` 必须是绝对路径且在 config-root 之外，默认 socket `<data_dir>/run/clevis-host.sock`）。
- 普通开发宿主需要暂存 `<plugin_dir>/sys/nexusdb`（强制）和 `sys/cli-control`；其余按需。等待启动：轮询 `[ -S "$SOCK" ] && [ -f "$SOCK.token" ]`，并检查 pid 未早退。清理用 pidfile + 按本实例 socket 前缀作用域 `ps | grep -F`，不要全局 `pkill clevis-host/worker`。

## 6. 制作一个新插件的标准流程

1. **定身份与挂载**：选普通命名空间（如 `mount /team/x/demo`），写 `plugin.clevis`（顶层与每个接口都有 `description`；provide 在 mount 下；需要依赖就写 `import`）。
2. **建 Rust crate**：`[lib] crate-type = ["cdylib"]`，依赖仓库内 `clevis-plugin-sdk`（`crates/runtime/clevis-plugin-sdk`）和 `clevis-rpc`（`crates/foundation/clevis-rpc`），包名如 `clevis-plugin-demo` → 产物 `libclevis_plugin_demo.so`。
3. **生成绑定**：`$CLEVIS rpc generate <plugin-dir>` 写出 `src/generated/rpc/mod.rs`（`rpc check` 做整文件字节比较，CI 必跑）。
4. **写实现**：`#[path = "generated/rpc/mod.rs"] mod rpc;`；实现 `clevis_plugin_sdk::Plugin`（`INTERFACE_HASH = rpc::INTERFACE_HASH`、`STATE_SCHEMA`、`new`、`invoke` 按 `provides::<svc>::PATH/METHOD` 分发，未知返回 `RpcError::new("NOT_FOUND", ...)`；按需 `stream`/`migrate_state`/`health`/`deactivate` 与 `CAPABILITIES`）；`export_plugin!(MyPlugin, "id", "0.1.0")`。业务 payload 用 `decode_typed/encode_typed`。
5. **编译**：`cargo build --release -p <crate>` 或 `$CLEVIS build <plugin-dir> --backend cargo --out DIR`。
6. **暂存/安装**：把 `plugin.clevis` + 唯一 `.so` 放进 `<plugin_dir>/<...>/`（或 `$CLEVIS install <artifactDir> --socket S` 安装到 `<plugin_dir>/.clevis-packages/...` 并热加载）。
7. **启动/重载并验证**：`$HOST serve --config ...` → `$CLEVIS plugin status` → `$CLEVIS grant cli <service>` → `$CLEVIS call <service> <method> ...`；更新库用 `$CLEVIS plugin reload <id> --library <new.so> --manifest <plugin.clevis> --socket S`。若插件在内存保存状态并声明了标准 `initial` 与 `close`，重载会同步执行旧 `close` → 新 `initial` 完成交接；否则内存状态会丢失。
8. **（多插件仓库）Bundle**：仓库根写 `bundle.clevis`（`bundle <id> <version>` + `description` + `plugins { 相对目录... }`）；`clevis rpc generate <bundle-dir>` 会处理全部成员。

签名（strict 模式）：`clevis trust keygen --out key`（生成 `key` 与 `key.pub`）→ `clevis trust sign <lib.so> --key key`（写 `<lib.so>.sig`）→ host conf `trusted_keys <key.pub>` + `trust_policy strict`。permissive 模式下未签名可加载，但库里带有**不受信** `.sig` 反而会被拒。

## 7. 常见坑（高频）

- `ABI_VERSION = 6` 不等于 HostApi 版本 `11`；`HostApi.abi_version` 字段填 6。当前 SDK 导出 `api_min=api_max=11`；host 接受 `api_min==11 && api_max>=11` 并解析为 v11，所有 `api_min<11` 的旧范围（`1..=9`、`9..=11`、`10..=11`、`10..=10` 等）都按 `AbiMismatch` 拒绝，必须用当前 SDK 重编。
- 顶层/接口 `description` 缺失、`close` 签名不是 `rpc close(bytes) -> bytes`、provide 路径不在 mount 下、普通插件挂 `/system` 或 `/common`：manifest 校验或运行时加载阶段直接失败（host 启动遇坏清单是 fatal 退出）。先用 `clevis rpc generate <dir>` 或 `clevis idl export <dir>` 离线验证清单。
- 每个插件目录**恰好 1 个 `.so`**（根目录或 `lib/` 下），否则发现阶段报 `expected exactly one .so ... found N`。
- `clevis build --backend cargo` 会 spawn 裸 `cargo`/`rustc`：本机若默认 `stable` 工具链损坏，先 `export PATH=<1.100.1 toolchain>/bin:$PATH RUSTC=... RUSTUP_TOOLCHAIN=1.100.1`。
- `clevis install` 的参数是 **artifactDir**（含 `plugin.clevis` 的目录，即 `<out>/<id>/<version>-<sha12>/`），不是 `--out` 根；保留 id（`host`、`cli`、`cli-control`、`nexusdb`、`plugin-bridge`）与系统清单不能由普通 CLI 安装。
- `sdk pack` 不生成归档；C/C++ SDK 只给原始 bytes 的 `Transport`/`Client`/`ServerHandler` 骨架，没有 bincode codec、没有 CMake；Rust 生成的 import client 只有同步方法，async/stream 直接用 `HostContext`。
- `clevis config set <id> --json '<文本>'` 中 `--json` 的值就是配置**字符串本身**（原样保存），也可 `--file`；`--no-reload` 可跳过热应用。
- apply 用 `apiVersion: clevis/v1`，kind 仅 `Plugin`/`Grant`/`Delete`；`Plugin.spec.manifest` 是**路径**不是内联 DSL；`Grant` 以 `metadata.name` 为被授权插件并**整组替换**其直接 grant；`Delete.spec.targetKind` 为 `Plugin|Grant`；`--dry-run`/`--prune` 是 CLI 参数。
- 报错速查：`AUTH_FAILED` → token/socket 不匹配；`PERMISSION_DENIED` → 缺 grant/scope 或 `/system` 边界；`POLICY_DENIED` → 插件 `import` 未声明目标路径；`NOT_FOUND` → 无路由/mount 改了/未启用；`mount conflict` / `provider conflict` → 路径冲突；`service ... is outside mount` → provide 不在 mount 下。完整表见 [references/cli-workflows.md](references/cli-workflows.md)。
- worker（plugin-bridge）进程内插件可用普通 RPC/state/event/async/stream/caller，但 `shm_*`、gateway、kernel data/service 返回 `NOT_SUPPORTED`，`grant/revoke` 与 `bridge_call` 被拒；不要把这些插件放进 worker。没有独立 `clevis-worker` 二进制，也没有 `CLEVIS_WORKER`/`bridge_worker` 配置；worker 由 `plugin-bridge` 内嵌运行时以 `clevis-host plugin-process` 启动。
- `/common/cicd` 是 `kernel-internal` 插件，只由 legacy `clevis-host serve --config` 加载，不出现在 `serve --headless` v-kernel 控制面；构建 installers 需按平台运行（Linux 出 deb/rpm，Windows 出 exe，需要 `dpkg-deb`/`makensis`）。
- 文档可能滞后（`PluginApi` 没有 `status` 函数；旧资料称 `initial` 不会自动执行已过时，现标准 `initial` 会自动调用）。**以源码与实测为准**，参考文件已按当前源码校正。
- 代码生成器已知缺陷：`clevis sdk generate --lang typescript --mode both` 当前会把 Rust 调试结构拼进 `PROVIDES` 导致生成的 TS 文件不可编译（`sdk check` 只比对内容 hash，不做编译检查）；使用 TypeScript SDK 前必须实编译/审阅产物，或优先用 C/C++/Python/Rust。