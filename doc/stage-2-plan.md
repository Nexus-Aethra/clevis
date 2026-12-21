# 第二阶段实施计划：Generation 热更新与安全退役

- 日期：2026-12-18
- 前置阶段：第一阶段最小 RPC 闭环已完成
- 本阶段目标：实现插件代码热更新、无中断路由、旧代排空、安全退役和 CLI 控制

## 1. 阶段目标

第二阶段只解决一个核心问题：如何在插件更新时保持服务连续，并尽量安全地回收旧代码和资源。

完成标志：

1. 宿主运行插件 v1。
2. 新版本 v2 被编译为新的动态库。
3. 宿主预加载 v2，健康检查通过后原子切换路由。
4. 新调用进入 v2，旧调用在 v1 上自然完成。
5. v1 停止接收新调用，进入 draining。
6. v1 活跃调用归零后退役并 best-effort 卸载。
7. 候选版本失败时当前服务不受影响。
8. CLI 可以触发 reload 并查询 generation 状态。

## 2. 当前实现缺口

第一阶段已经具备：

- C ABI 和统一 RPC。
- 原生动态库加载。
- 服务注册和同步调用。
- CLI 授权。
- 两个插件双向调用。
- plugin.clevis 和 RPC codegen。

当前还没有：

- GenerationId 和 GenerationState。
- 不可变 RegistrySnapshot。
- 原子路由切换。
- 调用 lease 和 active call 计数。
- 旧代 draining。
- deactivate 生命周期回调。
- reaper 和延迟卸载。
- 回滚窗口。
- CLI reload/status。
- ResidentRetired 状态。

当前 Runtime 使用可变 HashMap，PluginInstance 只在 Runtime drop 时销毁，无法表达运行中替换。

## 3. 本阶段范围

### 纳入范围

- ABI v2：增加 deactivate。
- Generation 数据模型。
- RegistrySnapshot 和 Router。
- 调用 lease。
- prepare、commit、drain、retire、reaper。
- 候选版本健康检查。
- 回滚窗口。
- CLI reload/status。
- 热更新集成测试。

### 不纳入范围

- ProcessBackend、WasmBackend。
- async、stream、subscribe、mmap。
- BuildBackend 插件化。
- 多语言 SDK。
- 沙箱和权限隔离。
- 自动文件监听。
- 完整插件市场。

## 4. 核心设计

### 4.1 Generation

    Generation {
        id: u64,
        plugin_id: String,
        artifact_path: PathBuf,
        state: GenerationState,
        active_calls: AtomicUsize,
        instance: Mutex<PluginInstance>,
    }

状态：

    Preparing
    Accepting
    Draining
    Retired
    Unloaded
    ResidentRetired

### 4.2 RegistrySnapshot

    RegistrySnapshot {
        version: u64,
        routes: HashMap<String, Arc<Generation>>,
    }

Router 持有当前快照。更新时构建新快照并原子替换，不修改旧快照。

### 4.3 调用 Lease

每次调用：

1. 读取当前 snapshot。
2. 找到目标 generation。
3. 检查状态为 Accepting。
4. 增加 active_calls。
5. 再次检查状态，避免 draining 竞态。
6. 执行调用。
7. 释放 lease，减少 active_calls。

draining 后不再产生新 lease。

### 4.4 Reload 流程

    Prepare(g+1)
      -> Load New Artifact
      -> Validate ABI / Manifest / Services
      -> Create Instance
      -> Health Check
      -> Build Candidate Snapshot
      -> Atomic Commit
      -> New Calls -> g+1
      -> g -> Draining
      -> Wait active_calls == 0
      -> deactivate(g)
      -> destroy(g)
      -> close Library
      -> Unloaded or ResidentRetired

### 4.5 回滚窗口

commit 后不立即销毁旧代：

1. 新代进入观察窗口。
2. 旧代保持可恢复状态。
3. 新代健康检查失败时切回旧代。
4. 观察窗口结束后才 drain 和销毁旧代。

### 4.6 Reaper

- 专用线程等待旧代 active_calls 归零。
- 调用 deactivate 和 destroy。
- 显式 close Library。
- 失败进入 ResidentRetired。
- 不强制重试，不假设 dlclose 成功等于代码页回收。

### 4.7 ABI v2

PluginApi 增加：

    deactivate(instance)

SDK Plugin trait 增加默认实现：

    fn deactivate(&mut self) {}

导出宏生成 deactivate shim。ABI_VERSION 升为 2，旧插件需要重新编译。

## 5. CLI 控制面

CLI Control Plugin 新增接口：

    /system/cli/reload
    /system/cli/status

CLI 命令：

    clevis plugin reload <plugin-id> --library <path> --manifest <plugin.clevis>
    clevis plugin status

在线模式下 CLI 连接宿主本地控制 socket，由 socket 服务把请求转发给 CLI Control Plugin 的 RPC 接口。

第一阶段可以先实现进程内 reload demo，第二阶段再实现在线 socket，避免一次改动过大。

## 6. 实施步骤

### 步骤 1：ABI v2 和 deactivate

- 修改 clevis-abi。
- 修改 clevis-plugin-sdk。
- 修改三个插件重新编译。
- 增加 ABI 不兼容测试。

### 步骤 2：Generation 和 RegistrySnapshot

- 新增 clevis-hotreload crate，或先放在 clevis-core。
- 定义 GenerationId、GenerationState、Generation。
- Runtime 改为持有 RegistrySnapshot。
- 保持现有 load_plugin 行为兼容。

### 步骤 3：Lease 和调用计数

- Router 增加 acquire/release。
- Runtime::invoke 内部获取 lease。
- 增加并发调用测试。
- 确保 draining 后无新 lease。

### 步骤 4：Reload prepare/commit

- 实现 Runtime::reload。
- 新 artifact 必须使用新路径。
- 构建 candidate snapshot。
- 原子 commit。
- 增加候选失败测试。

### 步骤 5：Drain 和 Reaper

- 实现旧代 draining。
- 实现 deactivate/destroy/close。
- 增加 ResidentRetired。
- 增加超时和卸载失败测试。

### 步骤 6：回滚窗口

- commit 后保留旧代。
- 支持 rollback。
- 增加健康检查失败回滚测试。

### 步骤 7：CLI reload/status

- 扩展 cli-control manifest。
- 实现 reload/status RPC。
- 扩展 clevis-cli。
- 实现宿主本地控制 socket。

### 步骤 8：端到端验收

- 构建 plugin-a v1/v2。
- v2 返回不同响应。
- 运行 reload demo。
- 验证新旧调用路由。
- 验证权限不回退。
- 验证旧代退役。

## 7. 验收测试

### 测试 1：基本热更新

1. 加载 plugin-a v1 和 plugin-b。
2. 调用 A→B，记录 v1 响应。
3. 加载 plugin-a v2。
4. 调用 A→B，记录 v2 响应。
5. 新响应必须来自 v2。

### 测试 2：旧调用不中断

1. 让 plugin-a v1 执行一个阻塞调用。
2. 调用期间触发 reload。
3. 新调用进入 v2。
4. 旧调用在 v1 上完成。
5. 旧代随后进入 draining。

### 测试 3：候选失败

1. 当前 v1 正常服务。
2. 提供损坏或 ABI 不兼容的候选。
3. reload 失败。
4. v1 继续服务，路由不变。

### 测试 4：回滚

1. v2 提交后健康检查失败。
2. 路由切回 v1。
3. 新调用继续由 v1 服务。

### 测试 5：安全退役

1. 旧代 active_calls 归零。
2. deactivate/destroy 被调用。
3. Library 被关闭或进入 ResidentRetired。
4. 不出现悬空 callback。

### 测试 6：CLI

1. CLI 触发 reload。
2. CLI 查询 status。
3. status 显示当前和旧 generation。
4. 未授权 reload 被拒绝。

## 8. 主要风险

- 旧线程、TLS、callback 未退出导致无法卸载。
- 重入 callback 造成死锁。
- draining 与 acquire 的竞态。
- 新代加载成功但运行时崩溃。
- 旧代输出 buffer 跨 generation 使用。
- 同路径 dlopen 命中旧映像。
- 旧代驻留造成内存持续增长。
- CLI 控制 socket 权限不足。
- ABI v2 与旧插件不兼容。

## 9. 建议交付顺序

1. 先做进程内 reload demo，不接 CLI socket。
2. 验证 generation、snapshot、lease、drain、reaper。
3. 再加入回滚窗口。
4. 最后接 CLI reload/status 和在线控制 socket。

这样可以先验证最危险的运行时生命周期，再扩展控制面。
