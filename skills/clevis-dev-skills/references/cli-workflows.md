# CLI 使用与实测开发闭环（clevis / clevis-host）

> 基线：2026-12-29 `main`（HostApi v11-only / ABI v6，含生命周期同步交接、内核级全局仓库、plugin-bridge 自治 worker、cicd/plugins-repo）。内容来自源码阅读 + 历史沙箱实测；标注【实测】的为真实跑通（旧命令语义仍以当前源码为准）。
> 记 `$BIN` 为构建产物目录（如 `<repo>/target/release`），`$CLEVIS=$BIN/clevis`、`$HOST=$BIN/clevis-host`；无独立 `clevis-worker` 二进制（由 plugin-bridge 以 `clevis-host plugin-process` 启动 worker）。

## 目录
1. 环境与构建
2. 全局行为、socket/token
3. 两套 clevis.conf
4. 启动/确认/停止宿主
5. `clevis call` 与控制面语义
6. 开发闭环逐命令
7. 声明式 apply / 生命周期 / 快照 / 审计
8. 信任、vkernel、repo
9. 错误与排错表
10. 可复制脚本与清理规范

## 1. 环境与构建

要求：Linux（NativeBackend 用 dlopen + Unix socket）、Rust 工具链 **1.100.1**（官方 verify 脚本硬编码本机 `$HOME/.rustup/toolchains/1.100.1-x86_64-unknown-linux-gnu`；其他机器请用 `rustup toolchain list` 找到 1.100.1 的 sysroot 并替换 `$TC`）、NexusDB 由固定 git rev 构建。

```bash
TC="${TC:-$HOME/.rustup/toolchains/1.100.1-x86_64-unknown-linux-gnu}"   # 按本机 1.100.1 toolchain 实际路径替换
export PATH="$TC/bin:$PATH"            # 本机 rustup 默认 stable 损坏，必须前置
export RUSTC="$TC/bin/rustc"
export RUSTUP_TOOLCHAIN=1.100.1
cd <repo>                              # 你自己的 worktree/可写副本
cargo build --locked --release \
  -p clevis-cli -p clevis-host \
  -p clevis-system-nexusdb -p clevis-cli-control \
  -p clevis-plugin-a -p clevis-plugin-b -p clevis-plugin-storage-demo \
  -p clevis-plugin-bridge-probe -p clevis-bridge-plugin
```

- 产物：`target/release/{clevis,clevis-host}` + `libclevis_*.so`（如 `libclevis_plugin_a.so`、`libclevis_system_nexusdb.so`、`libclevis_cli_control.so`、`libclevis_bridge_plugin.so`、`libclevis_plugin_bridge_probe.so`、`libclevis_common_gateway.so`、`libclevis_common_cicd.so`、`libclevis_common_plugins_repo.so` 等）；无 `clevis-worker` 可执行文件。
- 多 agent/并行时使用独立 `CARGO_TARGET_DIR`，不要覆盖共享 target（可设 `CARGO_PROFILE_RELEASE_LTO=off CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16` 加速本地调试构建）。
- `clevis build --backend cargo` 内部 spawn 裸 `cargo`，新 shell 里同样要先修 PATH。

**暂存插件目录**（每个插件目录 `plugin.clevis` + 恰好 1 个 `.so`，可为符号链接）：

```bash
P=$BIN/plugins
mkdir -p $P/sys/nexusdb $P/sys/cli-control $P/example/plugin-a $P/example/plugin-b
cp plugins/sys/nexusdb/plugin.clevis $P/sys/nexusdb/
ln -sf $BIN/libclevis_system_nexusdb.so $P/sys/nexusdb/
cp plugins/sys/cli-control/plugin.clevis $P/sys/cli-control/
ln -sf $BIN/libclevis_cli_control.so $P/sys/cli-control/
cp plugins/example/plugin-a/plugin.clevis $P/example/plugin-a/
ln -sf $BIN/libclevis_plugin_a.so $P/example/plugin-a/
cp plugins/example/plugin-b/plugin.clevis $P/example/plugin-b/
ln -sf $BIN/libclevis_plugin_b.so $P/example/plugin-b/
# 可选：/common/* 公共插件（gateway/registry/storage）：放 $P/common/<id>/，目录作为 system 来源
```

扁平布局（`$P/plugin-a/`）也支持（vkernel 脚本用）。`sys/**`、`common/**` 下为 `trust_class=system`，其他目录为 `ordinary`。

## 2. 全局行为、socket/token

- `clevis --help`（或 `-h`/无参数）打印完整 usage。**没有 `--version`**（`unknown command: --version`）。多数子命令**不接受 `--help`**（会被当成路径/未知选项报错），例外见下条。参数以 `crates/app/clevis-cli/src/cli_*.rs` 为准。
- 帮助入口：顶层 `clevis --help`；另外 `clevis repo help|--help|-h`、`clevis vkernel --help|help|-h`、`clevis data-dir --help|help|-h`、`clevis registry --help|-h` 也打印用法；其余子命令大多不支持 `--help`。
- 全局 token 选项（可出现在 argv 任意位置）：`--token TOKEN`、`--token-file FILE`；或环境变量 `CLEVIS_CONTROL_TOKEN`；否则自动读取 `<socket>.token`（同目录，文件名= socket 路径 + `.token`）。优先级：`--token/--token-file` > `CLEVIS_CONTROL_TOKEN` > `<socket>.token` > 空。
- 控制面帧：UDS 上 `u64` 大端长度前缀 + JSON 信封；读写超时 30s/5s；单帧上限 16 MiB；所有控制命令输出 JSON。
- **默认 socket**：
  - 普通控制命令（`plugin/call/grant/revoke/scope/apply/config/snapshot/audit/migrate/trust verify/registry/launch/autostart/install/update/backend`）未传 `--socket` 时用 **CWD 的 `.clevis-control.sock`** → 始终显式传 `--socket`。
  - `vkernel`：`--socket` > `CLEVIS_CONTROL_SOCKET` > profile `control_socket`（默认 `<data_dir>/run/clevis-host.sock`）> 兜底 `.clevis-control.sock`。
  - `serve --config`：host conf 的 `control_socket`，否则 `<confdir>/.clevis-control.sock`；`serve --headless`：`<data_dir>/run/clevis-host.sock`。
- host 启动时在 socket 旁生成 `<socket>.token`（0600，64 hex）；socket 权限 0600。
- **SUN_LEN 上限约 107 字节**：把运行目录放 `/tmp/<短名>`（如 `/tmp/cw`、`/tmp/vk`）；路径过长 host 日志报 `error: path must be shorter than SUN_LEN`。
- socket 不存在：客户端裸 IO 错 `error: No such file or directory (os error 2)`。token 错误：`error: AUTH_FAILED: control socket authentication failed`。

## 3. 两套 `clevis.conf`

不要把 host conf 与 profile conf 混用。

### 3.1 host conf（`clevis-host serve --config FILE`）

行式 `key value`；`#` 注释；值可加引号；支持 `${VAR}` / `$VAR`；相对路径相对**配置文件所在目录**（无 conf 时 Unix `base="."`，Windows `base=%LOCALAPPDATA%\Clevis`）。配置发现顺序：`--config` > `CLEVIS_CONFIG` > 平台默认文件（Windows `%APPDATA%\Clevis\clevis.conf`，若存在；Unix 当前目录 `clevis.conf`，若存在）> 默认值；优先级：flag > conf > env > 默认。

| key | 默认 | env |
|---|---|---|
| `plugin_dir` | `<base>/plugins` | `CLEVIS_PLUGIN_DIR` |
| `data_dir` | Unix `<base>/.clevis-data`；Windows `<base>/data` | `CLEVIS_DATA_DIR` |
| `autostart_dir` | Unix `<data_dir>/autostart`；Windows `%APPDATA%\Clevis\autostart` | `CLEVIS_AUTOSTART_DIR` |
| `control_socket` | Unix `<base>/.clevis-control.sock`；Windows `<base>/run/control.sock` | `CLEVIS_CONTROL_SOCKET` |
| `bridge_socket` | `<data_dir>/plugin-bridge.sock` | `CLEVIS_BRIDGE_SOCKET` |
| `db_shards` | `1` | `CLEVIS_DB_SHARDS` |
| `trust_policy` | `permissive`（`permissive`/`strict`） | `CLEVIS_TRUST_POLICY` |
| `trusted_keys` | 无（单个公钥文件或目录路径） | `CLEVIS_TRUSTED_KEYS` |
| `retire_delay_ms` | `10000` | `CLEVIS_RETIRE_DELAY_MS` |
| `drain_timeout_ms` | `5000` | `CLEVIS_DRAIN_TIMEOUT_MS` |
| `default_concurrency` | `1` | `CLEVIS_DEFAULT_CONCURRENCY` |

示例：

```conf
plugin_dir /tmp/cw/plugins
data_dir /tmp/cw/data
control_socket /tmp/cw/control.sock
db_shards 1
trust_policy permissive
retire_delay_ms 5000
drain_timeout_ms 2000
```

配置发现顺序：`--config FILE` > 环境变量 `CLEVIS_CONFIG` > 平台默认文件（Windows `%APPDATA%\Clevis\clevis.conf`，若存在；Unix 当前目录 `clevis.conf`，若存在）> 默认值；显式 `--config`/`CLEVIS_CONFIG` 指向不存在文件直接 fatal。`clevis config reload` 热重读可变项并返回 JSON（`reloaded:true,retire_delay_ms,...`）。

### 3.2 profile conf（`clevis init/data-dir/repo/vkernel`）

配置根默认 `$HOME/.clevis`（`CLEVIS_HOME` 或 `--config-root DIR`；与 `--config FILE` 互斥）。仅 9 个键，未知键报错：`data_dir`（**必须绝对路径且在 config-root 之外**）、`control_socket`、`default_kernel_services`、`default_public_plugins`、`trust_policy`、`trusted_keys`、`retire_delay_ms`、`drain_timeout_ms`、`db_shards`。

```bash
$CLEVIS init --config-root /tmp/vk/cfg --data-dir /tmp/vk/u
# {"config_file":"/tmp/vk/cfg/clevis.conf","config_root":"/tmp/vk/cfg",
#  "control_socket":"/tmp/vk/u/run/clevis-host.sock","data_dir":"/tmp/vk/u","initialized":true}
```
（`clevis init` 必须显式给 `--data-dir`，无默认数据目录；写出的 `clevis.conf` 最小形式为一行 `data_dir <abs>`，权限 0600。）`clevis data-dir show|status|migrate <NEW_PATH>` 查看/迁移 profile 数据目录（不连 host）。

## 4. 启动/确认/停止宿主

```text
$HOST serve [--config FILE] [--plugin-dir DIR] [--data-dir DIR] [--autostart-dir DIR] [--control-socket PATH]
$HOST serve --headless [--config-root DIR | --config FILE] [--plugin-dir DIR] [--control-socket PATH]
$HOST headless  [--config-root DIR | --config FILE] [--plugin-dir DIR] [--control-socket PATH]
```

- **普通 serve**：加载全部插件；**强制要求 `<plugin_dir>/sys/nexusdb`**，缺了直接 fatal：`error: load .../sys/nexusdb/plugin.clevis: io error: No such file or directory`。常规再放 `sys/cli-control`。健康启动日志包含 `control socket: ...`、`control token file: ...`、`loaded services: /common/..., /demo/a, ..., /system/nexusdb/..., /system/cli/...`。
- **headless**（vkernel）：日志 `headless kernel ready (no UI/autostart)`；不要求 `sys/nexusdb`（只按需放 `sys/plugin-bridge`）。
- 发现阶段任何坏清单/缺 `.so` 都是 fatal（无 socket）。依赖不满足（缺 provider）则日志 `plugin plugin-a: pending dependency (no provider provides /demo/b v1); not activated`，host 继续运行但插件不激活。
- 等待：

```bash
for _ in $(seq 1 100); do
  [ -S "$S" ] && [ -f "$S.token" ] && break
  kill -0 $HPID 2>/dev/null || { cat host.log; exit 1; }
  sleep 0.1
done
```

- 确认：`$CLEVIS plugin status --socket "$S"`（返回 `current/retired/tasks/streams`）。
- 停止：`kill -TERM $HPID`，轮询 `kill -0` 等真正退出（最多约 8s），仍存活再 `kill -KILL`。有 worker 时先 `vkernel stop <id>` 或 `/system/plugin-bridge/control shutdown`；兜底清理用**本实例 socket 前缀**匹配 `ps -eo pid=,args= | grep -F "plugin-process" | grep -F "--socket $RUN/bridge-"`，**不要全局 `pkill clevis-host`**。

## 5. `clevis call` 与控制面语义

```bash
$CLEVIS call <service> <method> [--payload TEXT | --hex HEX] [--as CALLER] [--socket S]
```

- `--payload` 按**原始 UTF-8 字节**发送（不会解析 JSON）；`--hex` 发送解码后的字节（非法 hex：`CONTROL_ERROR: invalid payload hex: ...`）。
- `--as` 指定调用方身份，省略默认 `cli`。
- 成功返回统一信封（`payload` 是 UTF-8 lossy 字符串，二进制看 `payload_hex`）：
  ```json
  {"bytes":6,"ok":true,"payload":"pong A","payload_hex":"706f6e672041"}
  ```
- 类型化接口的 payload 是 bincode 字节；`clevis call` 不做编解码，需要用生成代码/SDK 或自己构造 bincode hex（调试字节接口最方便）。插件返回 JSON 字符串时信封 `payload` 里会再包一层字符串（需二次解析）。
- **授权先于路由**【实测】：未授权访问已存在服务 → `CONTROL_ERROR: PERMISSION_DENIED: permission denied: cli -> /demo/a`；给不存在服务授权成功（`effective:true`），调用才报 `CONTROL_ERROR: NOT_FOUND: service not found: /demo/missing`。排错时先 grant 再判断是否路由缺失。
- 任意插件 id 都可作为授权主体：`grant plugin-b /demo/a` 后 `call /demo/a ping --as plugin-b` 成功；插件调用自己 provide 的服务也需 grant（如 `plugin-b -> /demo/b` 默认被拒，需显式授权或 scope 继承）。

## 6. 开发闭环逐命令（均【实测】）

> 以下命令如涉及控制面均带 `--socket /tmp/cw2/control.sock`。

### 6.1 离线代码生成（不需要 host）

```bash
$CLEVIS rpc check    /tmp/cg/plugin-a        # 未生成：error: No such file or directory (os error 2)
$CLEVIS rpc generate /tmp/cg/plugin-a        # generated /tmp/cg/plugin-a/src/generated/rpc/mod.rs
$CLEVIS rpc check    /tmp/cg/plugin-a        # checked /tmp/cg/plugin-a/src/generated/rpc/mod.rs
# 修改生成文件后：error: .../mod.rs is stale; run clevis rpc generate

$CLEVIS idl export /tmp/cg/plugin-a --out /tmp/cg/plugin-a.idl.json   # wrote <path>；不带 --out 打到 stdout

$CLEVIS sdk list
# {"generator_version":"0.1.0","languages":["rust","c","cpp","typescript","python","go"],
#  "modes":["client","server","both","types","docs"],"transports":["in-process","ipc","remote"]}

$CLEVIS sdk generate /tmp/cg/plugin-a --lang cpp --mode both --out /tmp/cg/sdk-cpp
# JSON: files:[include/plugin_a.hpp, src/plugin_a.cpp], interface_hash, language, mode, out, packed:false, ...
$CLEVIS sdk check    /tmp/cg/plugin-a --lang cpp --mode both --out /tmp/cg/sdk-cpp
# {"files":2,"interface_hash":"...","language":"cpp","ok":true,"out":"/tmp/cg/sdk-cpp"}
$CLEVIS sdk pack     /tmp/cg/plugin-a --lang rust --out /tmp/cg/sdk-rust   # 同 generate，stdout packed:true
```

`rpc generate` 会写 `<plugin-dir>/src/generated/`，在只读目录/只读 worktree 里跑会失败：先复制到可写目录。

### 6.2 构建/安装

```bash
export PATH="$TC/bin:$PATH" RUSTUP_TOOLCHAIN=1.100.1
BUILD=$($CLEVIS build /tmp/cg/plugin-a --backend cargo --out /tmp/cg/build-pkg)
# JSON 含 artifactDir=/tmp/cg/build-pkg/plugin-a/0.1.0-<hash12>, artifactHash, interfaceHash,
# libraryPath, manifestPath, pluginId, version, provenance{toolchain,build_command,source_hash,lockfile_hash,interfaces,...}
ART=$(printf '%s' "$BUILD" | python3 -c 'import json,sys;print(json.load(sys.stdin)["artifactDir"])')
$CLEVIS install "$ART" --socket "$S"
# {"artifact_hash":"...","interface_hash":"...","plugin_id":"plugin-a",
#  "package_dir":"<plugin_dir>/.clevis-packages/plugin-a/0.1.0-<hash12>",
#  "reload":{"status":"committed","old_generation":4,"new_generation":5,"services":["/demo/a"],...},
#  "version":"0.1.0","enabled":true,"updated":false}   # 首次安装 false；更新已存在插件为 true
```

- 产物布局 `<out>/<id>/<version>-<hash12>/{plugin.clevis,lib*.so,artifact.json}` + `<out>/.build-cache/target`。
- `install` 参数必须是 artifactDir（传 `--out` 根会报 `load /tmp/cg/build-pkg/plugin.clevis: ... No such file or directory`）。`update`/`plugin install` 同逻辑。
- 重复安装同版本同 hash 时行为以源码为准（幂等或 updated）；不同内容会进新 hash 目录。

### 6.3 grant / revoke / scope

```bash
$CLEVIS grant cli /demo/a --socket "$S"
# {"effective":true,"ok":true,"plugin_id":"cli","service":"/demo/a"}
$CLEVIS revoke cli /demo/a --socket "$S"
# {"effective":false,"ok":true,"plugin_id":"cli","removed":true,"service":"/demo/a"}   # 幂等：再次 removed=false

$CLEVIS scope list --socket "$S"
# {"policies":[{"default_grants":[],"required_trust":"system","scope":"/system","updated_at":...}]}
# 前置：host 上必须已有插件挂载在 /team/alpha 之下（如 apply 把 plugin-a mount override 到 /team/alpha/a）；
# 干净 host 只有 /system scope，直接 scope set /team/alpha 会报
#   scope /team/alpha does not match any current aggregate node; mount a plugin under it first
$CLEVIS scope set /team/alpha --default-grant /demo/b --default-grant /demo/a --trust ordinary --socket "$S"
# {"ok":true,"policy":{"default_grants":["/demo/b","/demo/a"],"required_trust":"ordinary","scope":"/team/alpha",...}}
$CLEVIS scope get /team/alpha --socket "$S"; $CLEVIS scope remove /team/alpha --socket "$S"
```

- `--trust` 只能是 `ordinary`/`system`（传 `permissive` 报 `required_trust must be ordinary, got permissive`）。
- 对普通插件 grant `/system/**` 会被拒（system boundary）。

### 6.4 plugin 生命周期

```bash
$CLEVIS plugin status --socket "$S"
# {"current":[{id,plugin_id,version,artifact_hash,state:"accepting",active_calls,services,logical_services,mount,state_schema,priority,trust_class}],"retired":[],"tasks":[],"streams":[]}

$CLEVIS plugin disable plugin-b --socket "$S"   # {"active_calls":0,"enabled":false,"plugin_id":"plugin-b","status":"unloaded"}
$CLEVIS plugin enable  plugin-b --socket "$S"   # {"enabled":true,"plugin_id":"plugin-b","status":"enabled"}
$CLEVIS plugin unload  plugin-a --socket "$S"   # 支持 --force

$CLEVIS plugin reload plugin-a --library /tmp/cw2/rel/v2.so \
  --manifest "$PLUGIN_DIR/example/plugin-a/plugin.clevis" --socket "$S"
# {"plugin_id":"plugin-a","old_generation":6,"new_generation":7,"status":"committed","services":["/team/alpha/a"],"version":"0.1.0"}
$CLEVIS plugin rollback plugin-a --socket "$S"  # 回上一 generation，返回 generation 记录
$CLEVIS plugin reload --all --socket "$S"       # 全部重载
$CLEVIS plugin load <package-dir> --socket "$S" # 发布到内核级全局插件仓库
$CLEVIS plugin catalog --socket "$S"            # 列出仓库中可供 vkernel 选择的插件
$CLEVIS plugin admit <id> --mount /system/<path> [--library PATH] [--manifest FILE] --socket S   # 系统准入（需签名）
```

- 热替换：重载阻断新租约并排空旧代活跃调用 → 同步执行旧代 `close` → 可选状态迁移 → 候选自动 `initial` → 切换路由；失败回滚旧代并调用其 `initial(rollback)`。`--library/--manifest` 省略时用当前路径。
- 信任坑：permissive 下未签名库可替换；但若新库旁带 `.sig` 且签名者不在 `trusted_keys`，报 `CONTROL_ERROR: trust check plugin-a: untrusted signer for plugin plugin-a`。strict 下必须先 `trust sign` 并在 host conf 配 `trusted_keys`。
- 不存在插件：`CONTROL_ERROR: plugin not found: <id>`。
- 内存状态交接：插件需声明标准 `initial { rpc initial(bytes) -> bytes }` 与 `close { rpc close(bytes) -> bytes }`；重载同步执行旧代 close → 新代自动 initial。若 `initial` 调用 `/common/storage` 等 import，必须有对应 grant（首次启动/新 data_dir 要先授权，否则加载/重载失败）。

### 6.5 插件配置

```bash
$CLEVIS config get plugin-a --socket "$S"
# {"config":"{\"feature\":\"on\",\"n\":3}","found":true,"hex":"...","plugin_id":"plugin-a"}
$CLEVIS config set plugin-a --json '{"feature":"on"}' --socket "$S"   # --json 的值是配置字符串本身（同时传 --file 时 --file 优先）
# {"applied":true,"plugin_id":"plugin-a","reload":{"new_generation":9,"old_generation":5,"status":"committed",...},"saved":true}
$CLEVIS config set plugin-a --file /tmp/cw/cfg.json --no-reload --socket "$S"   # 按 UTF-8 文本读入并原样作为配置字符串保存（非 UTF-8 文件会报 stream did not contain valid UTF-8；普通 config set 不支持任意二进制配置）
$CLEVIS config reload --socket "$S"   # 重读 host clevis.conf
```

### 6.6 snapshot 与 audit

```bash
$CLEVIS snapshot --socket "$S"                     # 当前完整快照（含 plugins 的 manifest/grants/inherited_grants/effective_grants/generation/...）
$CLEVIS snapshot list --limit 20 --socket "$S"     # {"snapshots":[{reason,seq,timestamp_ms},...]}（新→旧）
$CLEVIS snapshot show --seq 3 --socket "$S"
$CLEVIS snapshot diff 1 3 --socket "$S"            # {"from":1,"to":3,"added":[],"changed":[],"removed":[]}（只改 grant 时插件 diff 为空）
$CLEVIS snapshot replay 5 --socket "$S"            # 只打印计划（dry-run 语义）
$CLEVIS snapshot restore 8 [--dry-run] --socket "$S"
# {"dry_run":false,"executed":true,"replay":false,"snapshot_reason":"restore:8","plan":{"actions":[...],"grants":[...],"seq":8}}

$CLEVIS audit --limit 20 [--plugin-id plugin-a] [--action grant] --socket "$S"
# {"events":[{seq,action,actor,target,detail,outcome,timestamp_ms},...]}
$CLEVIS migrate status --socket "$S"               # {"sql":{"current_version":3,"latest_version":3,"pending":[]},"plugins":[...]}
```

### 6.7 其他命令

- `clevis backend list`（探测当前 PATH 的 cargo/npm/git/local）；`backend info <name>`（本地探测，不接受/忽略 `--socket`）；`backend capabilities --socket S`（host 侧 native/process/wasm 矩阵）。
- `clevis trust keygen|sign|verify|verify-file`（见 `codegen-and-sdk.md` §8）。
- `clevis registry list|show|register|package|desktop`、`clevis launch <entry-id> --socket S`、`clevis autostart list|enable|disable <id> --socket S`：桌面入口/启动引导；`registry list` 空时 `{"entries":[]}`；`launch` 缺失 `CONTROL_ERROR: launch entry not found: <id>`。
- `clevis repo init | config show | import-legacy <plugin_dir> | list | show <id> | status | diff <revA> [revB] | publish | import-path | rollback | gc | resolve`（`$CLEVIS repo help` 查看完整用法）：profile 级内容寻址插件仓库，位于 `<data_dir>/kernel/repo`；`import-legacy` 需要目录中有 `.so`（或清单 artifact）；`repo list` 输出 `{"format_version":1,"revision":N,"revision_sha256":"...","entries":[...]}`；`repo show` 额外给 `package_path`；`repo diff` 给 `added/removed/changed`；`repo status` 给 `head_revision/packages_on_disk/missing_head_packages`。

## 7. vkernel 速览（实测）

headless 宿主 + 每 v-kernel 独立运行时；`instance` 是 `vkernel` 的别名。

```bash
$CLEVIS init --config-root /tmp/vk/cfg --data-dir /tmp/vk/u
$HOST serve --headless --config-root /tmp/vk/cfg --plugin-dir /tmp/vk/plugins &
SOCK=/tmp/vk/u/run/clevis-host.sock   # 等待 $SOCK 与 $SOCK.token
VK=("$CLEVIS" vkernel --config-root /tmp/vk/cfg)
"${VK[@]}" create alpha --display-name Alpha --kernel-services nexusdb,storage-data \
   --plugins plugin-a,plugin-b,plugin-bridge-probe      # 创建后 phase=stopped，pins 记录 artifact/interface hash
"${VK[@]}" list; "${VK[@]}" status alpha
"${VK[@]}" start alpha                                   # phase=running
"${VK[@]}" call alpha /demo/a ping --payload hello-vk --as cli
# {"bytes":6,"ok":true,"payload":"pong A","payload_hex":"706f6e672041"}
"${VK[@]}" grant alpha plugin-a /demo/a
"${VK[@]}" call alpha /system/plugin-bridge/control ping
# payload 内层 JSON：{"epoch":1,"ok":true,"protocol":1}
"${VK[@]}" data alpha --request '{"version":1,"request_id":1,"op":{"TablePut":{"namespace":null,"table":"t","key":[107],"schema_version":1,"value":[118]}}}'
"${VK[@]}" stop alpha                                    # phase=stopped，清理 bridge-alpha.sock 与 worker
```

完整子命令：`list | status <id> | create | start | stop | enable | disable | delete [--purge-data] | switch <id> | current | config get|set|delete | grant|revoke <id> <plugin> <service> | install <id> <plugin_id> | uninstall <id> <plugin_id> | backup | restore | upgrade | rollback | services | gc | call <id> <service> <method> ... | data <id> --request ...`。vkernel 的 bridge socket 在 `<data_dir>/run/bridge-<vk-id>.sock`（0600，run 目录 0700），worker 是 host 以 `plugin-process` 模式启动的子进程；内核全局仓库用 `plugin load/catalog` 发布/查看，`vkernel install/uninstall` 选装到实例；详见 `worker-vkernel.md` 和 `repository-cicd-packaging.md`。

## 8. 错误与排错表（真实样例）

| 现象 | 触发 | 原因/解决 |
|---|---|---|
| `error: AUTH_FAILED: control socket authentication failed` | token 错/缺失 | 用同一实例的 `<socket>.token`；检查 `--socket`、`--token`、`CLEVIS_CONTROL_TOKEN` |
| `CONTROL_ERROR: PERMISSION_DENIED: permission denied: cli -> /demo/a` | 未授权 | `clevis grant cli /demo/a` 或 apply Grant / scope；授权先于路由 |
| `CONTROL_ERROR: NOT_FOUND: service not found: /demo/missing` | 已授权无路由 | 查 `plugin status` 的 services、mount override、是否 disabled/pending |
| `CONTROL_ERROR: POLICY_DENIED: ...` | 插件调用未 import 的路径 | 在该插件 `plugin.clevis` 加 `import <path> ...` 并重载 |
| `CONTROL_ERROR: plugin not found: no-such-plugin` | reload/config set 错 id | `plugin status` 核对；可能处于 pending（未激活） |
| `APPLY_ERROR: unsupported apiVersion: clevis/v99 (expected clevis/v1)` | YAML 版本错 | 改 `clevis/v1` |
| `APPLY_ERROR: parse resource document: missing field \`spec\`` | 缺 spec | Plugin 需 `spec.mount`，Grant 需 `spec.services` |
| `APPLY_ERROR: mount conflict between plugin-b (...) and plugin-a (...)` | 两插件同 mount | mount 全局唯一，改 mount（namespace 不解决） |
| `APPLY_ERROR: plugin X: service /common/... is outside mount /demo/...` | provide 路径不在 mount 下 | 修 provide 或 mount（生命周期路径应保留或由块生成） |
| `CONTROL_ERROR: invalid payload hex: invalid key: odd hex length` | `--hex` 非法 | 用偶数位合法 hex 或 `--payload` |
| `error: No such file or directory (os error 2)`（客户端） | socket 不存在 | host 未起/路径不一致/被清理 |
| `error: load <dir>/plugin.clevis: invalid manifest at line N: ...` | 坏清单 | host 发现阶段 fatal；用 `clevis rpc generate <dir>` 离线定位 |
| `error: plugin <dir>: expected exactly one .so in <dir>, found N` | 缺/多 `.so` | 每个插件目录恰好 1 个 `.so` |
| `error: trust check plugin X: signature required for plugin X` | strict 下普通插件未签名 | `trust keygen`+`trust sign`，host conf 配 `trusted_keys`；`sys/`/`common/` 免签 |
| `CONTROL_ERROR: trust check X: untrusted signer for plugin X` | permissive 但带不受信 `.sig` | 删 `.sig` 或把公钥加入 `trusted_keys` |
| `error: load .../sys/nexusdb/plugin.clevis: io error: ...` | 普通 serve 缺强制系统插件 | 暂存 `sys/nexusdb`（headless 不需要） |
| `error: path must be shorter than SUN_LEN` | socket 路径过长 | 运行目录用 `/tmp/<短名>` |
| `cargo binary ... not applicable to 'stable' toolchain` | rustup 默认 stable 损坏 | 前置 1.100.1 PATH/RUSTC/RUSTUP_TOOLCHAIN |
| `CONTROL_ERROR: scope /team/alpha: required_trust must be ordinary, got permissive` | scope `--trust` 填错 | 用 `ordinary`/`system` |
| `plugin X: pending dependency (no provider provides /demo/b v1); not activated`（host.log） | 依赖插件没暂存 | 补齐依赖插件；pending 时 status 不显示该插件 |
| `error: unknown command: --version` / `unknown option: --help` | 探查帮助方式不对 | 用 `clevis --help` / `clevis repo help` / 读源码 |
| `incompatible HostApi range: host supports 11..=11, plugin supports X..=Y` | 旧 HostApi 范围（如 v9/v10 或 `9..=11`） | 当前仅支持 HostApi v11，用当前 SDK 重编插件 |
| `standard initial hook requires rpc initial(bytes) -> bytes` | 标准 initial 方法签名写错 | 改为严格 `rpc initial(bytes) -> bytes`，或换用自定义方法名（仅外部调用） |

## 9. 可复制脚本与清理规范

### 9.1 普通宿主闭环

```bash
set -euo pipefail
BIN=${BIN:?请设置 BIN 为 target/release 目录}; REPO=${REPO:?请设置 REPO 为 clevis 仓库根目录}
D=/tmp/cw-demo; rm -rf "$D"; mkdir -p "$D/plugins"/{sys/nexusdb,sys/cli-control,example/plugin-a,example/plugin-b} "$D/data"
R=$BIN                                  # 构建产物目录
for p in sys/nexusdb:system_nexusdb sys/cli-control:cli_control example/plugin-a:plugin_a example/plugin-b:plugin_b; do
  d=${p%%:*}; lib=${p##*:}
  cp "$REPO/plugins/$d/plugin.clevis" "$D/plugins/$d/"
  ln -sf "$R/libclevis_$lib.so" "$D/plugins/$d/"
done
cat > "$D/clevis.conf" <<EOF
plugin_dir $D/plugins
data_dir $D/data
control_socket $D/control.sock
db_shards 1
trust_policy permissive
retire_delay_ms 5000
drain_timeout_ms 2000
EOF
setsid "$R/clevis-host" serve --config "$D/clevis.conf" >"$D/host.log" 2>&1 </dev/null &
HPID=$!
S=$D/control.sock
for _ in $(seq 1 100); do
  [ -S "$S" ] && [ -f "$S.token" ] && break
  kill -0 $HPID 2>/dev/null || { cat "$D/host.log"; exit 1; }
  sleep 0.1
done
"$R/clevis" grant cli /demo/a --socket "$S"
"$R/clevis" call /demo/a ping --payload hello --as cli --socket "$S"
cat > "$D/apply.yaml" <<'YAML'
apiVersion: clevis/v1
kind: Plugin
metadata: {name: plugin-a, namespace: team-alpha}
spec: {mount: /team/alpha/a}
---
apiVersion: clevis/v1
kind: Grant
metadata: {name: plugin-a, namespace: team-alpha}
spec: {services: [/demo/b]}
YAML
"$R/clevis" apply -f "$D/apply.yaml" --socket "$S"
kill -TERM $HPID 2>/dev/null || true
for _ in $(seq 1 50); do kill -0 $HPID 2>/dev/null || break; sleep 0.1; done
kill -KILL $HPID 2>/dev/null || true
```

### 9.2 开发闭环：codegen → build → install → 热重载

```bash
# 前置：§9.1 的 host 仍在运行（执行 §9.1 时先不要跑它末尾的 kill；或自行重新启动 host）
# 本块不依赖 §9.1 的 shell 变量，以下路径/变量按需在块内补齐：
BIN=${BIN:?请设置 BIN 为 target/release 目录}; CLEVIS="$BIN/clevis"
REPO=${REPO:?请设置 REPO 为 clevis 仓库根目录}
TC="${TC:-$HOME/.rustup/toolchains/1.100.1-x86_64-unknown-linux-gnu}"
S="${S:-/tmp/cw-demo/control.sock}"          # 必须指向仍在运行的 host 实例 socket
P=/tmp/cg/plugin-a; rm -rf /tmp/cg; mkdir -p /tmp/cg
cp -a "$REPO/plugins/example/plugin-a" "$P"
"$CLEVIS" rpc generate "$P"
"$CLEVIS" rpc check "$P"
"$CLEVIS" idl export "$P" --out "$P.idl.json"
for L in rust c cpp python go; do               # typescript 的 both 产物当前有已知语法缺陷，未列入
  "$CLEVIS" sdk generate "$P" --lang "$L" --mode both --out "/tmp/cg/sdk-$L"
  "$CLEVIS" sdk check    "$P" --lang "$L" --mode both --out "/tmp/cg/sdk-$L"
done
export PATH="$TC/bin:$PATH" RUSTUP_TOOLCHAIN=1.100.1
BUILD=$("$CLEVIS" build "$P" --backend cargo --out /tmp/cg/build-pkg)
ART=$(printf '%s' "$BUILD" | python3 -c 'import json,sys;print(json.load(sys.stdin)["artifactDir"])')
"$CLEVIS" plugin install "$ART" --socket "$S"
```

### 9.3 清理规范

- host 用 pidfile/setsid pid 管理：`kill -TERM` → 轮询退出 → 必要时 `kill -KILL`。
- worker 按实例隔离前缀回收：`ps -eo pid=,args= | grep -F "plugin-process" | grep -F "--socket $D/run/bridge-" | grep -v grep | awk '{print $1}' | xargs -r kill -TERM`。
- 禁止 `pkill -x clevis-host`（同机可能有其他实例/其他 agent 的进程）；无独立 `clevis-worker` 进程名。
- 官方 verify 脚本（`scripts/verify-extended.sh`、`verify-vkernel-bridge.sh`、`verify-storage.sh`）会硬编码短 socket 名并在仓库根创建 `.clevis-*` 运行目录：不要在只读 worktree 或深层路径直接跑；复制到 `/tmp/<短名>` 可写副本并 `CLEVIS_SKIP_BUILD=1`/复用构建产物。