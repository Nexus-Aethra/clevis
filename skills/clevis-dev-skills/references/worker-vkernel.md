# plugin-bridge worker 与 v-kernel / kernel-public 插件层

> 基线：2026-12-29 `main`（plugin-bridge 自治 worker 进程 + kernel 级全局插件仓库）。源码：`plugins/sys/plugin-bridge/src/lib.rs`、`crates/foundation/clevis-bridge-protocol/src/lib.rs`、`crates/app/clevis-worker/src/{lib.rs,worker.rs}`（内嵌运行时库，无 main）、`crates/runtime/clevis-core/src/host_api/bridge.rs`、`crates/runtime/clevis-core/src/vkernel/*`、`doc/rpc-v1.md` §9、`scripts/verify-vkernel-bridge.sh`。

## 1. 定位

- `plugin-bridge` 是系统插件（mount `/system/plugin-bridge`，提供 `/system/plugin-bridge/control`；含 `ping/status/get_policy/set_policy/list_groups/restart_group/stop_group/shutdown`），每个宿主/v-kernel 各有一个实例。
- 它按 **服务路径规则** 把插件 generation 派到 worker 进程组执行：`path_rules` 把某个服务路径前缀映射到 `group:<id>`，其余为 `local`（宿主进程内）。没有规则时所有插件行为与普通进程内插件一致。
- **没有独立 `clevis-worker` 二进制**：`plugin-bridge` 内嵌 `clevis-worker` 运行时库并导出通用进程入口 `clevis_plugin_process_entry`；需要子进程时由 plugin-bridge 用当前宿主可执行文件执行 `clevis-host plugin-process <plugin-bridge-library> --socket <sock> --group <g> --token <token>`（`worker_path` 字段兼容保留，值为该完整展示命令）。
- 开发者代码（`Plugin` trait、`HostContext` API、清单）**无需修改**：同组插件共享同一 worker 进程；跨进程调用由 bridge 隧道转发回宿主做路由与授权。

## 2. 控制面：`/system/plugin-bridge/control`

方法均为 `rpc *(bytes) -> bytes`，请求/响应 UTF-8 JSON；只有 host/cli 内部身份有授权（`/system/**` 边界），普通插件即使被 grant 也无法调用。CLI 返回的外层信封 `payload` 是 JSON 字符串，需二次 `json.loads`。

| 方法 | 请求 JSON | 响应 JSON |
|---|---|---|
| `ping` | `{}` | `{"ok":true,"protocol":1,"epoch":N}` |
| `status` | `{}` | `{"protocol","epoch","policy":<policy_json>,"groups":[GroupInfo],"worker_path","socket_path","shutting_down"}`（`worker_path` 为展示用的 host `plugin-process` 启动命令） |
| `get_policy` | `{}` | `{"epoch":N,"default_target":"local","path_rules":{"/demo/probe":"group:g1"}}` |
| `set_policy` | `{"path":"/demo/probe","target":"group:g1"}`（增量加/改一条规则）或 `{"path_rules":{"/demo/probe":"group:g1",...},"default_target":"local"}`（**整组替换**全部规则） | 新的 policy JSON（epoch 自增） |
| `list_groups` | `{}` | `{"groups":[GroupInfo]}` |
| `restart_group` | `{"group_id":"g1"}`（别名 `group`） | `GroupInfo`；组不存在 `NOT_FOUND` |
| `stop_group` | `{"group_id":"g1"}` | `GroupInfo` |
| `shutdown` | `{}` | `{"ok":true}`（停止全部 worker 并退出 bridge；宿主关闭时也会自动调用） |

`GroupInfo` 字段：`group_id`、`state`、`pid`、`worker_generation`、`restarts`、`plugins`、`requests`、`failures`、`last_error`、`started_at_ms`。

### ExecutionPolicy 结构与语义

```json
{
  "epoch": 3,
  "default_target": "local",
  "path_rules": {
    "/demo/probe": "group:g1",
    "/demo/b": "group:g1"
  }
}
```

- `default_target` 目前**只允许 `"local"`**（传 `group:*` 报 `BAD_REQUEST: default_target must be local`）。
- 规则 key 是**服务路径**（规范化路径，不能是 `/` 根），value 是 `"local"` 或 `"group:<id>"`；group id 1..=64 字符，仅 ASCII 字母数字与 `_ - .`。
- 匹配：**最长段边界前缀胜出**（`/demo/a` 覆盖 `/demo/a/x`，不覆盖 `/demo/ab`）。
- **插件 generation 粒度**：一个插件最终只解析到一个执行 target。算法在该插件所有服务路径中取全局最长匹配规则；仅当多个路径命中**相同长度但不同 target** 的规则时报告 `conflicting execution targets`。若希望同一插件的不同服务分别运行在不同 worker group，当前 generation 粒度不支持，应拆分为不同插件，或调整规则使最终 target 唯一且符合预期。
- `set_policy` 增量形式在现有 policy 上 `with_rule(path,target)`；`path_rules` 形式替换整表（`default_target` 省略即 `local`）。
- 应用后 plugin-bridge 对受影响插件 generation 的目标重新判定并下发 worker 加载/重启 worker 组（`clevis plugin reload` 也可触发）。重载远端 generation 时，旧代 `close` 在候选覆盖 worker 槽前执行；候选失败会恢复旧 worker 槽并调用旧代 `initial(reason=rollback)`。
- 官方验证脚本示例（vkernel alpha 内）：`vkernel call alpha /system/plugin-bridge/control set_policy --payload '{"path":"/demo/probe","target":"group:g1"}'` → `get_policy`/`status` 出现 `"/demo/probe":"group:g1"`，重启组后 probe 远程加载。

## 3. worker 进程

- 启动命令（源码）：当前宿主可执行文件以 `plugin-process` 模式运行：`clevis-host plugin-process <plugin-bridge 库路径> --socket <bridge_socket> --group <group_id> --token <随机 64 hex>`；PPID 为 `clevis-host`，stdio 为 null，stderr 不进宿主日志（排错看 worker 行为/GroupInfo.last_error）。
- `bridge_socket`：host conf `bridge_socket`（默认 `<data_dir>/plugin-bridge.sock`）；v-kernel 为 `<data_dir or run_dir>/bridge-<vk-id>.sock`（run 目录 0700，socket 0600）。
- 已移除独立 `clevis-worker` 二进制、`CLEVIS_WORKER` 环境变量、host conf `bridge_worker` 键与 `--bridge-worker` 参数；旧配置保留 `bridge_worker` 会按未知键报错，迁移时删除。宿主只提供通用、与具体插件无关的 `plugin-process` 加载入口，子进程启动/参数/重启/回收/token 全部由 plugin-bridge 负责。
- worker 组首条请求到来时按需启动（lazy）；崩溃/失败后按重启延迟（plugin-bridge 内部配置 `restart_delay_ms`，默认 100ms、最小 10ms；目前未通过 host conf 暴露，普通 CLI 不可热改 system 插件配置）重启并累加 `restarts`/`failures`；`deactivate`/`shutdown` 时停止全部 worker。
- 每个组一个独立 worker 进程；同组插件共享地址空间与事件循环。

## 4. worker 内插件的能力边界（重要）

经 `worker-proxy` 隧道可用的 HostContext 能力：
- 可用：`invoke`（同步）、`state_get/state_set/state_delete`、`event_*`、`invoke_async/task_*`、`invoke_stream/stream_*`、`caller_id/caller_mount`。
- 条件可用（需要控制读授权）：`status`、`permissions`、`plugin_mounts` 经 bridge 转发时，宿主按 worker 内插件身份调用 `authorize_control_read`（需要 `/system/cli/status` 或 `/system/cli/snapshot` 的控制读权限；普通业务插件受 `/system/**` 边界限制，通常被拒）；不要依赖。
- **不可用**：`reload`（host bridge 明确返回 `NOT_SUPPORTED: host.reload is disabled; use authenticated plugin.reload or plugin.admit`，请走 CLI/控制面）；`shm_create/shm_map/shm_unmap`（`NOT_SUPPORTED`）；`interfaces_list`/`gateway_invoke`/`gateway_audit`（gateway 回调返回 `NOT_SUPPORTED`）；`kernel_data_call`/`kernel_service_call`（`NOT_SUPPORTED`）；`grant`/`revoke` 与 `bridge_call`（`PERMISSION_DENIED`）。
- 因此：需要 SHM、gateway 回调、kernel data/service、`bridge_call` 的插件不要把其服务路径规则指向 `group:*`，保留 `local`。
- 崩溃隔离：插件 panic/abort/segfault 只杀 worker 进程，宿主侧该组调用得到 `HOST_ERROR`/worker unavailable；bridge 重启组后恢复。宿主进程内（`local`）插件 panic 会被 SDK 捕获为 `PANIC` RPC 错误，但 abort/段错误会杀死宿主。
- 探针示例：`plugins/example/plugin-bridge-probe` 提供 sync/async/stream/event/state/host_call/crash 方法，验证组内行为与崩溃恢复。
- 延迟：跨进程每次调用/状态操作多一次 UDS + bincode 隧道往返；热路径高频小调用应留在 `local`。同组插件之间的调用是否直连以 `plugin-bridge` 实现为准（仍经 bridge 代理时同样计算一次组内转发）。

## 5. v-kernel（headless）与 kernel-public 层

- headless 宿主（`clevis-host serve --headless --config-root ... --plugin-dir ...`）把每个 v-kernel 实例化为独立 runtime：独立插件集、grants、data 目录、bridge socket 与 worker 组、kernel services；插件 artifact 由内核级全局插件仓库统一管理，`LibraryCache` 在 v-kernel 间共享。
- 创建/管理：`clevis plugin load <package-dir>` 把插件发布到内核全局仓库，`clevis plugin catalog` 查看可选插件；`clevis vkernel create <id> --display-name ... --kernel-services nexusdb,storage-data --plugins plugin-a,plugin-b,plugin-bridge-probe` 或 `clevis vkernel install <id> <plugin_id>` 选择插件。实例的 kernel services 与插件 pin 住 artifact/interface hash；运行中实例安装/升级失败回滚；`start` 后 `phase: running`；`stop` 停止插件（同步 close）并清理 bridge socket 与 worker。
- **kernel-public 层插件**（清单 `layer kernel-public`）：
  - 必须位于受管系统来源（`trust_class=system`，典型 `plugins/common/storage-data`）且声明 `CAP_KERNEL_SERVICE` 能力位；
  - loader 要求 effective HostApi == 11 且 system trust，否则 `AbiMismatch`/权限拒绝；
  - 作为 v-kernel 的 kernel service 由宿主在 `/system/...` 内核路径上承载，插件通过 `HostContext::kernel_service_call` / `kernel_data_call`（或 v-kernel 的 `vkernel data` 控制面）访问；`kernel_data_call` 请求不得携带物理 store/路径/SQL，身份来自宿主上下文。
- 普通 `serve` 不创建 v-kernel 上下文：`vkernel_id()` 返回 `None`，`kernel_*` 返回 `NOT_SUPPORTED`。
- v-kernel 插件重载/重启时，旧 `close` 先于新插件 `initial` 执行；`build_runtime` 在加载插件前先把该 v-kernel 已持久化 grants 放入运行时权限表，以便自动 `initial` 调用已授权的 `/common/storage` 等依赖（首次创建尚未 grant 的依赖需先授权或由插件按 `PERMISSION_DENIED` 处理）。
- vkernel CLI 完整子命令与实测示例见 `cli-workflows.md` §7；验证脚本 `scripts/verify-vkernel-bridge.sh` 覆盖 headless → create/start → `vkernel call` → `set_policy` 到 `group:g1` → probe 远程/崩溃/重启 → 作用域 worker 清理；`scripts/verify-storage.sh` 覆盖 `/common/storage` + `storage-demo`；`scripts/verify-p4.sh` 覆盖 `storage-data` 的 kernel-public facade。

## 6. 何时使用 / 不使用 worker

| 场景 | 建议 |
|---|---|
| 第三方/低信任插件、可能 panic 或内存泄漏 | 把其服务路径规则指到独立 `group:<id>`（故障隔离） |
| 需要隔离依赖库版本或独立重启 | `group:<id>` |
| 需要 `shm_*`、gateway 回调、kernel data/service、`bridge_call` | 保持 `local` |
| 每 token 高频调用、延迟敏感（推理热路径） | 保持 `local`（避免每次调用隧道往返） |
| 系统插件（`sys/**`、`common/**` 受管）、kernel-public | 不参与普通 worker 分组 |

排错：
- worker 组启动失败：检查宿主可执行文件 (`clevis-host plugin-process`) 与 plugin-bridge 库路径是否可执行/存在、`bridge_socket` 所在目录权限、`data_dir` 可写，并 `call /system/plugin-bridge/control status` 查看 `groups[].last_error` 与 `worker_path`。
- `vkernel stop` 后仍有 worker 残留：按 socket 前缀回收（`ps -eo pid=,args= | grep -F "plugin-process" | grep -F "--socket <bridge_socket>"` 且带 `--group <gid>` 精确过滤），不要全局 pkill。
- 插件在 worker 内报 `NOT_SUPPORTED`：对照 §4，把对应服务路径规则移除（回 `local`）或改架构。