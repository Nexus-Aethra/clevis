# 第二阶段及扩展实现报告：热更新、控制面与运行时

- 日期：2026-12-21
- 状态：实现完成，最终全量验证通过（见第 3 节）
- 对应计划：`doc/stage-2-plan.md`、`doc/clevis-design.md`

## 1. 第二阶段基线（已完成并演进至 ABI v6）

最初第二阶段完成 ABI v2 的 generation 热更新，当前已扩展为 ABI v6，但核心生命周期仍保持：

- Generation、不可变 `RegistrySnapshot`、`ArcSwap` 原子路由切换、调用租约与 active_calls 计数；
- prepare（候选加载、manifest/ABI/descriptor 校验、health check）→ commit（原子替换路由）→ drain → retire → reaper 延迟回收；
- 回滚窗口：旧 generation 保留在 retired 列表，支持 `plugin.rollback` 与快照恢复；
- 安全退役：活跃调用归零前不卸载；drain 超时/无法卸载时明确报告 `resident_retired`；reaper 持 `Weak<Runtime>` 避免延长存储插件生命周期；
- 服务集合变化热重载、挂载 remount、配置热更新与状态 schema 迁移；
- SDK `export_plugin!(Plugin, "id", "version")` 导出 entry 与静态 descriptor，`health/deactivate/stream/migrate_state` shim 自动生成。

## 2. 第二阶段之后的扩展（本轮补齐）

### 2.1 描述符、哈希与信任

- ABI v6 + static `PluginDescriptor`（descriptor_size、abi_version、interface_hash、api_min/max、capabilities、plugin_id/version、artifact_hash、state_schema_version）；loader 全字段校验；
- `clevis-trust`：SHA-256 artifact hash、interface hash、Ed25519 密钥生成/签名/验签、permissive/strict 策略；artifact hash 非零必须匹配实际库文件；
- `clevis-manifest`：`MethodKind::{Rpc,Async,Stream,Subscribe,Mmap}`、`priority/concurrency/backend/build/artifact`、optional import、路径规范化与 effective 服务计算、`interface_hash`（不含 state schema）。

### 2.2 运行时

- 挂载路由：effective 路由 = mount + 声明路径后缀；保留 logical 路由供 import 解析；段边界与 mount 冲突校验；调用插件时传 logical 服务名；高 priority 胜出，等 priority 冲突拒绝；
- generation 多实例并发池（`concurrency N`），共享 `Arc<SharedLibrary>`，最后引用释放；
- `reload_plugin` 允许 services 变化，候选 health + 状态迁移在 commit 前完成，失败保留旧代；
- `unload_plugin(force)`、`disable/enable`、状态迁移（按 `state\0{plugin}\0` 列举，调用候选 `migrate_state`，失败恢复旧 state，拒绝降级）；
- async TaskManager、流式响应分块、事件总线（有界队列、peek/pop、分段 topic 权限）、匿名 mmap 共享 region（`MAP_SHARED|MAP_ANONYMOUS`，owner release 延迟 munmap）；
- capability token authority（HMAC-SHA256 绑定 plugin/generation/backend/capabilities/expiry）与 backend 策略矩阵；Native 可执行，Process/Wasm 在隔离运行时接入前返回 `NotSupported`；
- 协议版本校验（`RPC_VERSION`）。

### 2.3 持久化与控制面

- 权限体系：`PermissionStore` 按段边界支持聚合节点子树授权；`scope_policies` 为挂载在作用域下的插件提供默认授权继承；`trust_class` 显式存储，`plugin.admit` 校验签名/hash 后准入系统插件；运行时对 `/system/**` 二次校验调用方身份；控制面 `scope.*`、`plugin.admit`、`grant/revoke` 规范化并写审计；
- NexusDB SQL schema v3：`plugins` 扩展 `trust_class`、`audit`、`applied_resources`、`scope_policies`；embedded SQL 不支持 `ALTER TABLE`，v1→v2→v3 采用重建回填，scope 写入使用显式事务；
- 快照按 seq 读取/列举、差异、dry-run replay 与 restore；审计记录；applied resources 按 namespace 存储；`host.list` 支持前缀列举；
- 控制 socket 认证：每次启动随机 token 写 `<socket>.token` 0600，socket 0600，peer UID 校验（SO_PEERCRED），ControlEnvelope 协议校验与常量时间 token 比较，失败审计；
- 宿主控制方法：snapshot/status、plugin reload/rollback/unload/disable/enable/install/update/admit、scope list/get/set/remove、snapshot history/restore、config get/set/reload、audit、call、migrate status、trust verify、grant/revoke、backend list；
- apply：多 namespace、JSON 信封或原始 YAML、dry-run、prune、Delete、真实挂载路由、授权替换、信任校验、插件删除前 import 校验。

### 2.4 构建、SDK 与界面

- `clevis-build`：Cargo/npm/Git/Local BuildBackend，provenance `artifact.json`、源树/lockfile hash、工具链、目标三元组、不可变发布目录与 `.sig` 伴随签名；
- install/update 包管理：校验后复制到 `.clevis-packages/<id>/<version>-<hash12>/`，重启保留并优先使用 DB 记录；
- 多语言 SDK：稳定 IDL IR JSON 与 Rust/C/C++/TypeScript/Python/Go 生成器、`sdk.json` 文件 hash、`sdk generate/check/list/pack`；
- CLI：`rpc`、`idl export`、`sdk`、`grant/revoke`、`scope`、`plugin`（含 `admit`）、`snapshot`、`apply`、`audit`、`config`、`call`、`migrate status`、`trust`、`backend list/info/capabilities`、`tui`；
- TUI：保持 k9s 风格深色分层配色；新增命令面板、reload/rollback/unload/disable/enable、聚合节点 trust/scope policy/子树授权展示、`grant/revoke [path]`、`scope`、`admit`、审计/历史/配置浮层与危险操作确认。

## 3. 验证结果

最终验证命令：

```bash
cargo test --workspace
cargo build --release --workspace
./scripts/demo.sh
./scripts/verify-extended.sh
./scripts/verify-permissions.sh
```

结果（2026-12-21 最终复验）：

- `cargo test --workspace`：49 passed、0 failed，doc-tests 全部通过，无编译警告；
- `cargo build --release --workspace`：通过，无警告；
- `./scripts/demo.sh`：Stage 1/2/3 全通过（含挂载路由 `/team/alpha/a`、重启持久）；
- `./scripts/verify-extended.sh`：扩展 1–9 全通过（认证/信任、apply/挂载、reload/rollback/restore、disable/prune/namespace、审计/迁移/构建/bench、构建安装/重启持久、插件 state schema 迁移、Delete 闭包与审计、npm/Git 与六语言 SDK，其中 C++ SDK 经 `g++ -std=c++17 -Wall -Wextra -Werror` 编译检查）；
- `./scripts/verify-permissions.sh`：权限 1–7 全通过（聚合子树授权/边界/revoke、scope 默认继承与移除、未签名准入拒绝、签名系统准入、普通调用方/授权系统路由拒绝、系统 scope 默认与控制面写路径保护、审计、重启持久、篡改制品 fail-closed）；
- 历史验证包含 `<plugin_dir>/plugin.clevis`、`clevis rpc check` 四插件全部一致、C/C++/Python/Go 生成代码语法与编译检查。

## 4. 关键文件

- `crates/foundation/clevis-abi/src/lib.rs`、`clevis-rpc/src/lib.rs`、`clevis-manifest/src/lib.rs`、`clevis-trust/src/lib.rs`；
- `crates/foundation/clevis-codegen/src/{lib.rs,ir.rs,generators.rs}`；
- `crates/runtime/clevis-core/src/{lib.rs,runtime.rs,loader.rs,host_api.rs,events.rs,regions.rs,tasks.rs,backend.rs}`；
- `crates/runtime/clevis-plugin-sdk/src/lib.rs`；
- `crates/runtime/clevis-build/src/lib.rs`；
- `crates/app/clevis-host/src/{main.rs,config.rs,adapter.rs,apply.rs,control.rs,system.rs}`、`control/{history,install}.rs`、`system/{discovery,snapshot}.rs`、`commands/{serve,demo,state_demo}.rs`；
- 权限模型：`crates/foundation/clevis-rpc/src/lib.rs`、`crates/runtime/clevis-core/src/runtime.rs`、`crates/app/clevis-host/src/{system.rs,system/snapshot.rs,control.rs,apply.rs}`、`doc/permission-model` 相关文档；
- `crates/app/clevis-cli/src/main.rs` 与 `tui/{model.rs,app.rs,ui.rs,ui/overlay.rs}`；
- `plugins/sys/nexusdb/src/{lib.rs,store.rs}` 与 `store/{control,kv,records,schema,audit,applied,tests}.rs`；
- `plugins/{plugin-a,plugin-b,cli-control}` 与生成的 `src/generated/rpc/mod.rs`；
- `scripts/demo.sh`、`scripts/verify-extended.sh`、`scripts/verify-permissions.sh`；
- 文档：`README.md`、`README.zh-CN.md`、`doc/*.md`。

## 5. 边界说明

- ABI 当前为 v6；`PluginDescriptor` 为静态导出，`artifact_hash` 全零表示由构建流程外部记录；
- NativeBackend 将原生插件视为可信代码，不内置逐操作沙箱；force unload 无法安全强杀活跃原生调用时返回 `resident_retired`；
- 事件总线为进程内有界队列 at-most-once；共享内存跨进程 fd passing 与零拷贝数据面留待 Stage 3；
- Process/Wasm backend 已有 capability token 与策略矩阵，但本宿主未实现隔离执行运行时，加载此类插件返回 `NotSupported`；
- 构建过程当前在本机执行 Cargo/npm（`npm install --ignore-scripts` + 显式 build script）/Git；不可信源码的构建隔离留待后续；
- 系统插件 `nexusdb`/`cli-control` 不参与在线 reload；快照历史保留最近 64 条；restore 依赖对应插件包仍存在。
