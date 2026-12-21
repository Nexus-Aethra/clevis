# Clevis RPC v1

第一阶段使用统一的二进制 RPC 格式。宿主和插件都只传递序列化字节，不跨动态库边界传递 Rust 类型。

## 插件自描述文件

每个插件根目录包含 plugin.clevis，使用关键字 + 参数的行式 DSL：

    plugin plugin-a 0.1.0
    mount /demo/a

    import /demo/b 1 {
      ping
    }

    provide /demo/a 1 {
      rpc ping(bytes) -> bytes
      rpc call_b(bytes) -> bytes
    }

含义：

- plugin：插件 ID 和版本。
- mount：插件在 TUI 路径树中的挂载路径；可选，缺省时使用服务路径公共前缀。
- import：插件需要调用的接口、接口版本和方法列表。
- provide：插件提供的接口、接口版本和方法。
- rpc：方法名、输入类型和输出类型。

当前第一阶段只支持 bytes 输入输出。

## 生成 RPC 绑定

    clevis rpc generate plugins/plugin-a
    clevis rpc check plugins/plugin-a

生成文件位于：

    plugins/plugin-a/src/generated/rpc/mod.rs

插件实现直接引用生成模块：

    #[path = "generated/rpc/mod.rs"]
    mod rpc;

    use rpc::imports::demo_b::Client as BClient;
    use rpc::provides::demo_a;

生成代码包含接口路径、版本、方法名常量，以及 import 接口的 typed client。

## 请求

    RpcRequest {
        version: u32,
        id: u64,
        service: String,
        method: String,
        payload: Vec<u8>,
    }

## 响应

    RpcResponse {
        version: u32,
        id: u64,
        ok: bool,
        payload: Vec<u8>,
        error: Option<RpcError>,
    }

    RpcError {
        code: String,
        message: String,
    }

## 编码

- 第一阶段使用 bincode 1.3。
- version 当前为 1。
- service 使用路径格式，例如 /demo/a。
- method 使用字符串，例如 ping、call_b。
- payload 是插件自定义的二进制或 JSON 字节。

## 调用流程

1. 调用方构造 RpcRequest。
2. 宿主根据 service 查找 provider generation。
3. 宿主检查调用方是否具有该 service 的权限。
4. 宿主把请求字节传给插件 vtable。
5. 插件反序列化请求并执行方法。
6. 插件返回 RpcResponse 字节。
7. 宿主把响应返回调用方。

## 权限

权限由 NexusDB 系统插件的 SQL `grants` 表保存（`plugin_id, service`），Runtime 使用 `ArcSwap<PermissionStore>` 保存当前生效快照。

- 宿主内部身份 `host`、`cli`、`cli-control` 的 bootstrap 权限只在内存中维护；
- 插件授权通过 ABI v5 的宿主回调 `grant` / `revoke` / `permissions` 原子更新 Runtime，再由宿主同步写入 SQL `grants`；
- `/system/**` 是系统命名空间，不能通过 grant 或 apply 授予普通插件；
- `plugin_mounts` 回调返回 apply 设置的挂载覆盖，供控制插件生成快照；
- CLI 通过控制 socket 调用 `/system/cli/grant`、`/system/cli/revoke`，无需重启宿主；
- `/system/cli/snapshot` 通过宿主 `permissions` 回调读取当前权限，供 TUI 使用。
