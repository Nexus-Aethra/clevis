# 原生动态库卸载实验结果

- 日期：2026-12-18
- 平台：Ubuntu 26.04 x86_64
- Rust：1.98.1
- 动态加载：libloading 0.8.9，RTLD_LOCAL | RTLD_NOW
- 插件：cdylib，release，LTO fat，codegen-units=1，strip symbols
- 数据：JSON 原始结果位于 results/

## 1. 实验方法

Host 在同一进程内重复执行：

1. 记录加载前 RSS、Private_Dirty 和 maps。
2. dlopen 插件。
3. 调用插件入口并创建实例。
4. 执行指定内存模式。
5. destroy 实例。
6. drop Library，触发 dlclose。
7. 可选调用 malloc_trim(0)。
8. 记录卸载后 RSS、Private_Dirty 和 maps。

maps 检查用于判断插件代码段是否仍驻留；RSS 和 Private_Dirty 用于判断进程内存是否回落。

## 2. 结果总览

| 模式 | 次数 | 每次操作 | RSS 变化 KiB | Private_Dirty 变化 KiB | 卸载后 maps 含插件 |
|---|---:|---|---:|---:|---|
| mode0 | 100 | 无分配 | +28 | +24 | 否 |
| mode0 + RTLD_NODELETE | 10 | 无分配 | +268 | +212 | 是 |
| mode1 | 100 | Vec 1 MiB，分配后释放 | +1080 | +1044 | 否 |
| mode1 + malloc_trim | 100 | Vec 1 MiB，分配后释放 | +72 | +20 | 否 |
| mode2 | 50 | Vec 1 MiB，泄漏 | +51228 | +51224 | 否 |
| mode3 | 100 | mmap 1 MiB，munmap | +76 | +24 | 否 |
| mode4 | 20 | 创建线程并 join | +412 | +220 | 是 |
| mode5 | 100 | malloc/free 1 MiB | +60 | +24 | 否 |
| mode6 | 50 | mmap 1 MiB，泄漏映射 | +51228 | +51224 | 否 |

## 3. 关键结论

### 3.1 普通模式下代码段可以卸载

mode0、mode1、mode3、mode5 在 dlclose 后，maps 中都不再包含插件路径。说明在 Linux/glibc 下，满足无活跃调用、无线程、无 TLS 残留时，原生 cdylib 的代码段可以真正卸载。

100 次无分配加载/卸载只增加约 28 KiB RSS，代码驻留成本接近噪声。

### 3.2 malloc_trim 对 allocator 缓存有效

mode1 不使用 malloc_trim 时，100 次 1 MiB Vec 分配/释放后 RSS 增加约 1080 KiB。加入 malloc_trim 后降到约 72 KiB。

说明代码已经卸载，剩余 RSS 主要来自 glibc allocator 缓存。对框架来说，malloc_trim 适合作为退役后的默认清理动作，但它不是安全卸载的替代品。

### 3.3 插件泄漏无法由宿主回收

mode2 和 mode6 在 50 次 1 MiB 泄漏后均增加约 50 MiB RSS。

注意：两者的 maps_after 都是 false。也就是说：

- 插件代码段已经卸载。
- 插件泄漏的堆内存或匿名 mmap 仍然存在。

宿主无法区分并安全回收插件遗漏的原生分配。要确定回收，需要进程隔离或插件配合。

### 3.4 线程 join 后仍可能驻留

mode4 每次都创建线程并 join，但卸载后 maps 仍包含插件路径。这说明 Rust 线程运行时、TLS 或其他线程相关资源可能让动态库保持驻留。

该实验没有进一步定位是 TLS、thread-local destructor 还是 runtime 状态。但已经足以说明：NativeBackend 不能承诺“线程结束就一定能卸载”。

### 3.5 RTLD_NODELETE 明确阻止卸载

mode0 + RTLD_NODELETE 的 maps_after 为 true，符合预期。框架默认加载绝不能使用 RTLD_NODELETE。

## 4. 对框架设计的建议

### 4.1 默认使用宿主缓冲区

默认插件 API 应由宿主提供输入和输出 buffer，插件只借用。这样：

- 插件不需要分配输出内存。
- 宿主不需要释放插件指针。
- 热重载时不存在跨 generation 的输出 buffer。
- 开发者不需要理解 allocator 和 dlclose。

实验中的 mode0 表明这条路径的卸载成本最低。

### 4.2 提供可选 PluginArena

对于插件内部临时大对象，提供框架 arena：

- arena 由宿主通过 mmap 创建。
- 插件在 arena 内分配。
- 卸载时宿主直接 munmap。
- 即使插件忘记释放小对象，也能整块回收。

限制是只能覆盖通过框架 arena 分配的内存，不能接管插件自行调用的 malloc/Vec。

### 4.3 宿主统一执行清理

退役流程建议：

    deactivate
      -> drain calls/callbacks/tasks
      -> destroy instance
      -> drop Library
      -> malloc_trim(0)
      -> record UnloadReport

开发者不需要手动调用 malloc_trim 或 dlclose。

### 4.4 明确 UnloadReport

每次卸载返回：

    Unmapped
    ResidentRetired { reason }
    Failed { error }

并附带：

- maps 中是否还有插件路径
- RSS 和 Private_Dirty 变化
- active call/callback/task 数量
- 是否调用 deactivate/destroy
- dlclose 结果
- 是否执行 malloc_trim

### 4.5 线程和 TLS 作为高风险信号

插件如果自行创建线程或使用复杂 TLS，应被标记为 unload_risk=high。框架可以：

- 提示开发者。
- 在退役时进入 ResidentRetired。
- 统计驻留内存。
- 超过预算时建议重启宿主或改用 ProcessBackend。

### 4.6 确定回收使用 ProcessBackend

NativeBackend 的合理承诺是安全退役和高概率卸载。需要确定回收时，由 ProcessBackend 杀进程，OS 回收全部内存。

## 5. 开发者体验建议

性能优化应该默认发生，而不是要求开发者写一堆底层代码。

推荐 SDK 形态：

- 插件作者只实现业务 trait。
- 导出宏自动生成 C ABI、panic guard、create/destroy。
- 宿主 buffer 通过 SDK 自动传入。
- 大对象使用 host.alloc() 或 host.arena()。
- 后台任务使用 host.spawn()，自动纳入 task scope。
- 普通插件不需要调用 unsafe、dlclose、malloc_trim。
- 只有明确需要原生线程/TLS 的插件才标记为高卸载风险。

这样开发者面对的是高级 API，框架负责底层内存和生命周期。

## 6. 复现命令

    cd experiments/native-unload
    cargo build --release --all
    HOST=target/release/clevis-unload-host
    PLUGIN=target/release/libclevis_unload_plugin.so
    $HOST --plugin "$PLUGIN" --mode 0 --iterations 100 --out results/mode0-noalloc.json
    $HOST --plugin "$PLUGIN" --mode 1 --size 1048576 --iterations 100 --out results/mode1-vec-free.json
    $HOST --plugin "$PLUGIN" --mode 1 --size 1048576 --iterations 100 --trim --out results/mode1-vec-free-trim.json
    $HOST --plugin "$PLUGIN" --mode 2 --size 1048576 --iterations 50 --out results/mode2-vec-leak.json
    $HOST --plugin "$PLUGIN" --mode 4 --iterations 20 --out results/mode4-thread-join.json
    $HOST --plugin "$PLUGIN" --mode 0 --iterations 10 --nodelete --out results/mode0-nodelete.json

## 7. 后续实验

1. TLS 专门测试：thread_local! 带 Drop 析构函数。
2. dlmopen 新 namespace 是否能让 mode4 卸载。
3. memfd + /proc/self/fd 加载是否改善热重载正确性。
4. PluginArena 的 munmap 回收是否稳定。
5. 1000 次 reload soak，观察 RSS 曲线。
6. Windows/macOS 下的卸载差异。

## 8. 最终判断

原生动态库的内存清理可以优化，且普通无分配/及时释放场景效果很好。但有两个不可消除的限制：

1. 插件泄漏的内存无法由宿主安全回收。
2. 线程、TLS 和 runtime 状态可能让代码段永久驻留。

因此框架应把 NativeBackend 定位为“安全退役 + best-effort 卸载”，把 ProcessBackend 作为确定回收方案。开发者体验通过宿主 buffer、PluginArena、task scope 和自动清理来保证，不要求开发者直接处理底层细节。
