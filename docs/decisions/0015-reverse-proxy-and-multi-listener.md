# 0015 · Reverse Proxy 模式与多监听共存

- **Status**: Accepted
- **Date**: 2026-12-29
- **Related**: [`../l7-first-engine-evolution-roadmap.md`](../l7-first-engine-evolution-roadmap.md)（§9 M1-4、§19 Phase B、§24.11）、
  [`../engine-capability-status.md`](../engine-capability-status.md)（§9）

## 背景

路线图 §9（M1-4）要求 Reverse Proxy 满足：

1. HTTP/HTTPS 固定 upstream；
2. preserve / rewrite `Host` 头；
3. 与常规正向代理监听共存（多 listener 配置）；
4. listener 级状态、错误、端口冲突和 shutdown 统一管理；
5. 不复制规则、脚本、协议处理链。

此前 `relay-core-runtime` 的主生命周期状态机只允许一个全局代理端口，任何第二个启动请求都被拒绝，
引擎本身也不区分正向代理与反向代理入口。

## 决策

### 1. 引擎层用 `ProxyMode` 复用同一条 L7 管道

在 `relay-core-lib` 新增 `ReverseProxyConfig { upstream: Url, preserve_host: bool }` 与
`ProxyMode { Forward, Reverse(ReverseProxyConfig) }`，并新增 `start_proxy_with_mode`
（既有 `start_proxy` 保持签名不变，直接委托给 `ProxyMode::Forward`）。

反向监听收到请求后：
- `CONNECT` 直接返回 `405 Method Not Allowed`（反向代理不是正向隧道入口）；
- HTTP 与 WebSocket 握手在 `parse_request_meta` 之后立即通过同一纯函数 `apply_reverse_target`
  改写目标 URL（支持 upstream base path prefix 拼接）与 `Host` 头（默认改写为 upstream authority，
  `preserve_host = true` 时保留客户端原 `Host`）；
- Flow 打上 `"reverse"` 标签；
- 之后的规则、脚本、拦截、压缩编解码、SSE/gRPC/WebSocket、出站 TLS 校验策略、流量记录全部原样复用，
  无第二份管道代码。

### 2. Runtime 层通过 `ListenerRegistry` 支持多监听共存

在不破坏现有单主代理 `LifecycleManager`（供 CLI/Tauri/MCP `proxy_start`/`proxy_stop` 兼容）的前提下，
`CoreState` 增加 `ListenerRegistry` 及：

- `start_listener(spec, ca_cert_path, ca_key_path) -> Result<ListenerStatus, String>`
- `stop_listener(id) -> Result<ListenerStatus, String>`
- `stop_all_listeners()`
- `list_listeners() -> Vec<ListenerStatus>`

关键不变量：
- **同步 bind 端口**：`start_listener` 在返回前完成 `TcpListener::bind`，端口冲突（与主代理、其他
  listener 或外部进程）立即返回确定错误，不出现“假装启动成功再后台死掉”；
- **共享同一 `CoreState` 管道**：每个额外 listener 共享同一套规则引擎、脚本引擎、策略、FlowStore 与事件流；
- **独立 shutdown**：停止某个 listener 只释放该端口，不影响主代理或其他 listener；`stop_proxy()` 同时
  清理额外监听。

## 后果

- **正面**：补齐 Phase B 最后一个主要 M1 缺失项（Reverse + 多监听），现有全部宿主契约零破坏。
- **控制面暴露**：通过 `ListenerService` 窄 trait 统一暴露到 HTTP API（`GET/POST /api/v1/listeners`、
  `DELETE /api/v1/listeners/{id}`）、MCP 工具（`list_listeners` / `start_listener` / `stop_listener`）
  与 CLI（`relay-core listeners list|start|stop`）。
- **边界**：当前反向监听面向明文 HTTP/WebSocket 入站 + HTTP/HTTPS 上游；入站自签 TLS 终结（HTTPS reverse
  listener）可作为下一步增量叠加，无需改动本核心模型。
