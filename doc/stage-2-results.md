# 第二阶段完成报告：Generation 热更新与安全退役

- 日期：2026-12-18
- 状态：实现完成，测试通过
- 对应计划：doc/stage-2-plan.md

## 1. 已实现

### ABI v2

- PluginApi 增加 health 和 deactivate。
- HostApi 增加 reload 和 status。
- SDK Plugin trait 增加默认 health/deactivate。
- 导出宏自动生成 health/deactivate shim。

### Generation 和路由

- GenerationId、GenerationState。
- 不可变 RegistrySnapshot。
- ArcSwap 原子路由切换。
- 调用 Lease 和 active_calls 计数。
- draining 后拒绝新 lease。

### 热更新生命周期

- prepare：新路径加载候选、ABI/manifest/service 校验、health check。
- commit：原子替换 RegistrySnapshot。
- drain：旧代停止新调用，等待 active_calls 归零。
- retire：deactivate、destroy、close Library。
- reaper：专用线程延迟退役。
- ResidentRetired：卸载失败或超时。
- rollback：观察窗口内切回旧代。
- status：当前和退役 generation 状态。

### CLI 控制面

- /system/cli/grant。
- /system/cli/reload。
- /system/cli/status。
- clevis plugin reload。
- clevis plugin status。
- 宿主 Unix domain socket 控制服务。

### 测试插件

- plugin-a 增加 v2 feature。
- plugin-a 增加 slow_ping，用于验证 in-flight 调用。
- 一键脚本构建 v1/v2 两个独立动态库。

## 2. 测试结果

运行：

    ./scripts/demo.sh
    cargo test --workspace

结果：

- 第一阶段双插件 RPC：通过。
- 未授权跨插件调用：返回 PERMISSION_DENIED。
- v1 → v2 热更新：新调用返回 pong A v2。
- in-flight 慢调用：旧调用在 v1 完成并返回 pong A slow。
- 损坏候选：当前 generation 保持不变。
- 回滚：恢复 v1，返回 pong A。
- 旧代退役：state=unloaded，active_calls=0。
- /proc/self/maps：旧库路径已移除。
- CLI status：返回当前和退役 generation。
- CLI reload：返回 old_generation/new_generation/status=committed。
- cargo test --workspace：全部通过。
- clevis rpc check：生成文件一致。

## 3. 关键证据

in-flight 状态：

    current[plugin-a].active_calls = 1

reload 后：

    new call -> pong A v2
    old call -> pong A slow

退役结果：

    generation=1 state=unloaded active_calls=0
    old library path removed from /proc/self/maps

CLI reload：

    {"plugin_id":"plugin-a","old_generation":2,"new_generation":4,"status":"committed"}

## 4. 主要文件

- crates/clevis-abi/src/lib.rs
- crates/clevis-rpc/src/lib.rs
- crates/clevis-plugin-sdk/src/lib.rs
- crates/clevis-core/src/lib.rs
- crates/clevis-host/src/main.rs
- crates/clevis-cli/src/main.rs
- plugins/cli-control/src/lib.rs
- plugins/cli-control/plugin.clevis
- plugins/plugin-a/src/lib.rs
- plugins/plugin-a/plugin.clevis
- scripts/demo.sh

## 5. 边界说明

- 当前 reload 是同步提交，candidate health check 在 commit 前完成。
- 回滚窗口由 retire_delay 控制，默认 5 秒，demo 为 10 秒。
- NativeBackend 卸载仍是 best-effort；失败进入 ResidentRetired。
- CLI socket 是本地 Unix domain socket，尚未加入认证和加密。
- 本阶段未实现 ProcessBackend、WasmBackend、async/stream/subscribe/mmap。
