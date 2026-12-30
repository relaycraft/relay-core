# RelayCore 能力现状盘点（Engine Capability Status）

> **2026-10-28 增量（阅读本文前先看这一段）**：本快照之后又落了三批改动，下表相关行已就地更新，
> 但**本文其余段落仍是 2026-09-13 的结论**：
> - §8：按目标的 TLS `passthrough` / `drop` 策略与 SNI/ALPN/tls_version 记录已交付
>   （决策 [`0012`](./decisions/0012-tls-passthrough-and-handshake-metadata.md)，线路契约
>   `relay-core-lib/tests/tls_policy_test.rs`）；出站证书验证策略（native roots / custom CA /
>   explicit insecure）已交付（决策 [`0013`](./decisions/0013-upstream-certificate-verification-policy.md)，
>   线路契约 `relay-core-lib/tests/upstream_tls_policy_test.rs`）。
> - §16：脱敏默认已改为开启（header/query，body 仍 opt-in）；CA 私钥已改为 `0600` 并会修正旧文件；
>   `cargo-deny` + Dependabot 已接入 CI。
> - §11：逐规则评估（含**未匹配/跳过/失败**）已由 `FlowEvent::RuleEvaluated` 暴露给 SSE 与 Web UI；
>   未匹配的规则此前根本不进 trace（executor 新增 `RuleOutcome::NotMatched`）。
> - 验证体系：mitmproxy 差分已设 `REQUIRE_MITMPROXY=1`、覆盖率有 75% 门槛、soak 已每周跑、UDP E2E 在 Linux 上运行。
> - §8：出站握手 timing（connect/ssl）与原始证书链、`CloseReason::TlsError`、RST_STREAM→`Reset`、
>   GOAWAY→`GoAway` 已交付；证书链在 Web UI 可展开为 PEM。
> - §11/§18：逐规则评估除事件流外新增有界 store，HTTP `GET /flows/{id}/trace`、MCP 工具与
>   `flows://{id}/trace` 资源三面可查（仅进程内，不持久化）。
> - 性能：旧 `release_v0.15.0` 报告与 2026-11-01 实测差约 6 倍，已不可引用；新 baseline 见路线图 §24.10。

> **Web UI 验证**：见 [`webui-verification.md`](./webui-verification.md)。UI 此前验证很少，
> 已建立可复现的截图靶场，并记录 13 项已修缺陷与**尚未验证**的部分（亮色遮罩、键盘可达性、窄窗口、长列表性能）。

> **§4 关系字段进展**（本次）：`NetworkInfo.server_host` 已记录正代代理请求的**目标**
> （`host:port`，端口按 scheme 补全），UI 因此不再显示 `unknown`。**仍未做**：
> `connection_id` / `parent_flow_id` / `stream_id`，以及对端**已解析地址**（正向代理不建连，
> 无从得知；透明捕获路径才有）。

> **§24.3 gRPC/h2 body 捕获（本次更新）**：`TapBody` 的完成判定已从"只在 `Ready(None)`"扩展为
> "`size_hint()` 归零即上报"，**定长 body 已修复**；**未知长度的 h2 流仍不进捕获**（实测确认）。
> 同时更正早期诊断：该挂起**不是死锁**（栈显示运行时空闲在 `kevent`、无锁），而是**唤醒丢失**，
> **已修复**：定长走 `size_hint()`、其余（含 h2 流）走 `Drop`，端到端双向验证通过。
> 此前"`is_end_stream()` 不安全 / 丢唤醒"的结论**已作废**，真因是**测试夹具给出一个容量 10
> 且从不读取的通道**，而请求处理用阻塞发送（详见
> [`design-tap-body-completion.md`](./design-tap-body-completion.md) §6bis）。

- **Status**: Snapshot refreshed / 非路线图（2026-11-01 增量更新；正文仍以 2026-09-13 审计为底）
- **Date**: 2026-11-01
- **Commit**: `b41b030`
- **方法**: 6 个独立只读审计 + 1 次实测；每条结论均以 `file:line` 或可复现命令为依据
- **与路线图的关系**: [`l7-first-engine-evolution-roadmap.md`](./l7-first-engine-evolution-roadmap.md) 仍是**规划与验收的唯一权威**。
  本文只回答「**现状是什么**」，并为下一步排序提供证据。凡两者冲突，以代码与实测为准，并应修正路线图。

> **这份文档存在的理由**：路线图 §22 的 DoD 第 8 条是「文档没有超出真实实现进行宣传」。
> 本次盘点表明**这一条本身还未满足**——失真出现在两个方向：既有**夸大**（把已有结构性缺陷说成已具备），
> 也有**过期低估**（把已经修好的问题仍列为未修）。两者都会误导排期。

---

## 1. 总览

成熟度口径：**Stable**＝有线路级 E2E 且契约被测试锁定；**Working**＝功能真实可用但覆盖不全；
**Partial**＝部分生效或仅单宿主生效；**Skeleton**＝只有类型/字段/入口，线路上不成立；**Absent**＝没有。

| 能力面 | 成熟度 | 一句话现状 | 最大缺口 |
|---|---|---|---|
| §3 数据面与 Mutation Pipeline | **Working**（2026-12-29 升） | 头/状态/body/编码/终端动作全部在线路层闭环；`BodyObservation::Off` 已真正零拷贝透传且 serde 默认对齐（不再静默变为 `Prefixed`） | 显式 `RequestMutation`/`ResponseMutation` 结构体尚未抽象（当前收敛在 Flow + `reframe_*`） |
| §4 Connection/Stream/Message 模型 | **Partial**（2026-10-11 由 Skeleton 升） | `connection_id` / `parent_flow_id` / `protocol_stack` 已交付并有线路契约；CONNECT 现在是一条带 `connect` 标签的 Flow（记录但默认不进列表） | **`stream_id` 仍缺，且已判定不该造**：没有任何应用层代理实现它，hyper 也不暴露（证据见路线图 §4-1）；Message 级已齐（WS frame 与被代理 SSE 事件均为增量），typed event 10 个变体全部有生产者（含 2026-10-28 的 `RuleEvaluated`） |
| §5 HTTP/1.x 与 Body 编解码 | **Working** | H1.0/H1.1、chunked、gzip/deflate/br/zstd 解压→规则→重编码闭环 | 请求方向 Content-Encoding 不解码（有意，已锁测试）；请求方向 trailers 已记录并有线路用例（2026-10-30），响应 trailers 由 `wire_matrix_h2c_upstream_is_reachable` 断言；half-close 无处理 |
| §6 HTTP/2 | **Working** | 明文 h2c **双向可用**（入站含 CONNECT 隧道内 + 出站含 h2c-only 上游）；TLS 后的 H2 亦有线路断言。两种 h2c 形态 mitmproxy 都不支持 | trailers 现已**记录进 Flow**；仍无 gRPC **消息级解析**；RST_STREAM 现记录为 `CloseReason::Reset`（线路用例）；GOAWAY 新增 `CloseReason::GoAway`，仅在 hyper 上报 h2 错误时可识别——连接被直接断开时仍是 `UpstreamClosed` |
| §7.1 WebSocket | **Working**（2026-12-30 扩） | 握手改写、帧替换/丢弃（2026-12-18 已补 socket 级断言）、会话结束/失败握手都可观测；`permessage-deflate` 现为**显式降级**（双向剥离 + `ws-extensions-stripped` 标签 + 指标），不再是静默破坏；读时语义检查器已支持 **Engine.IO / Socket.IO v4/v5**（含 namespace/ack/binary attachment/event name）与协商子协议下的 MessagePack/CBOR 帧解码并在 WebUI Messages 面板展示 | 帧级可编辑双视图与二进制 attachment 关联重建未做 |
| §7.2 SSE（作为被代理流量） | **Working**（2026-10-11 由 Absent 升） | 按 WHATWG 规则增量解析流经代理的 `text/event-stream`：`event`/`id`/`retry`/`data`、跨 chunk 的 UTF-8 与行边界、每事件 1 MiB 上限与丢弃计数、事件级实时推送（`event: sse-event`）、流结束状态 | 事件**记录进响应**（`HttpResponse.sse_events`，上限 500）并在详情页 Messages 面板展示；`GET /flows/{id}/events` 支持按序回放与 `Last-Event-ID` 续播（2026-11-01）；跨流的断点辅助分析未做 |
| §8 TLS / PKI | **Working**（2026-12-30 升） | CA 生成/加载/按主机签发、MITM 端到端可用；按目标的 passthrough/drop（0012）；SNI/ALPN/版本写入 Flow；**出站验证策略** native roots / custom CA / explicit insecure（0013，策略先验证后入库、运行中生效）；**按 host 选择出站 mTLS 客户端证书**（`UpstreamTlsPolicy.client_certs`，支持精确/通配符 host，入库前校验 PEM 与密钥配对，真实 `WebPkiClientVerifier` 线路 E2E 锁定） | 上游证书链与握手原因已可观察（2026-10-30，新建直连）；`connect_time_ms`/`ssl_time_ms` 已有值（复用/父代理保持 None）；按**客户端**的决策、JA3/JA4 与 key log 未做；passthrough 不解析握手（按设计）；HTTPS 父代理与目标共用同一策略 |
| §9 代理模式与捕获 | **Working**（2026-12-30 扩） | 正向代理默认稳定；**Reverse 模式（HTTP + HTTPS 入站 TLS 终结）与多监听共存已全栈落地**（`ProxyMode::Reverse` + `InboundTlsConfig` AutoCa/CustomPem + `ListenerService` + HTTP `/api/v1/listeners` + MCP `list/start/stop_listener` + CLI `listeners --tls/--tls-domain/--tls-cert/--tls-key` + **WebUI Settings Managed Listeners 面板**，支持 H1/H2 ALPN、SNI/ALPN 记录、preserve/rewrite `Host`、base path prefix 与启动期证书校验，决策 0015）；透明模式 Linux cmsg 有 5 个单测 | **内核级只做了手工验证**（2026-10-30，Linux 101）：iptables `REDIRECT` + `SO_ORIGINAL_DST`；TPROXY / PF natlook / WinDivert 仍无端到端用例 |
| §10 通用 TCP/UDP/DNS | **Skeleton** | `CaptureSource` 泛型正确；UDP 可转发并上报会话（含 `Started` 阶段声明）；**UDP E2E 已在 Linux 上运行**（普通转发不再要求特权） | 无协议探测；无通用 Message；UDP 绕过 `CaptureSource`；透明捕获仍 0 平台级测试 |
| §11 Rules/Scripts/Manual Intercept | **Partial** | 规则加载期拒绝非法模式、失败/跳过有原因、intercept 暂停有事件 | **加载期不校验「该动作是否真有线路实现」**；逐规则评估已由 `FlowEvent::RuleEvaluated` 暴露（2026-10-28），`RuleTrace` 聚合容器仍无生产者 |
| §12 Fault Injection | **Working**（2026-12-29 扩） | delay（支持可复现 `jitter_ms`/`seed`）/throttle/rate-limit/drop/mock/redirect/map-local/map-remote/forward-port/redirect-ip 以及 **`Action::FaultInject`**（可复现 `seed` + `probability` 的概率丢包/中止/HTTP 错误注入/响应体精确截断 `TruncateBody`，加载期校验概率与阶段）均有真实 socket 级线路断言（`wire_terminal_actions.rs`、`connect_override.rs`） | rate-limit 表现为断连而非 429；DNS/TLS 握手级故障与状态化故障模型属后续演进；SetTtl 为有意 no-op |
| §13 Recording / HAR / Replay | **Working**（2026-12-29 扩） | SQLite 迁移、LRU、HAR 1.2 信封与条目统一在 `relay-core-api::har`（HTTP/MCP 共享）、base64 响应体带 `content.encoding`；Client Replay 经运行中代理重放并信任代理 CA；**Server-side Response Replay 已全栈落地**（`POST /api/v1/flows/{id}/server-replay` + MCP `server_replay_flow` + WebUI `Mock` 按钮，支持临时 TTL 事务自动清理，线路 E2E `server_replay_wire_test.rs` 验证上游关闭后仍精确回放） | HAR 请求侧 `postData` 无 encoding 字段（HAR 1.2 未定义）；流式导入导出与远程存储属后续演进 |
| §14 Content Codec / Inspector | **Working**（2026-12-30 扩） | `ContentEncoding` 四编码 + `ContentCodec` 注册表 + 栈式编码（0014）；**读时语义内容检查器已全栈落地**（`relay-core-api::inspector` + `binary_codecs` + `socketio` + `GET /api/v1/flows/{id}/inspect` + MCP `inspect_flow_body` + **WebUI FlowDetail 语义面板 & Messages 视图**），支持 GraphQL（含批量/原始查询与响应）、JSON、**MessagePack、CBOR（RFC 8949，带深度/条目上限）**、XML、form-urlencoded、multipart/form-data、gRPC、**Socket.IO/Engine.IO WebSocket 帧**与有界 hex/base64 二进制，带预算保护且不触碰代理热路径 | MQTT、用户自定义 codec 与可编辑 content view 属后续演进 |
| §15 Observability / Reliability / Perf | **Partial** | harness 可信化、baseline 真实；coverage 有阈值门禁；**soak 已接 CI**（每周 20 分钟，判据为 panic/RSS 增长）；differential 已接 CI | ~~18 个指标恒为 0 或未导出~~ **已复核不成立**（2026-10-13）：导出面 27 个指标各自对应一个访问器，
而 `metrics.rs` 里每个 `inc_*`/`add_*`/`note_*` 都有生产调用点；审计点名的 `proxy_invalid_method_total`
与 `proxy_retry_total` 早已从导出面**移除**（`metrics.rs` 有注释说明理由）。fuzz **明确不承诺**（决策 0011）；soak 不阻塞 PR 且仅限 Linux |
| §16 Security / Privacy | **Partial**（2026-10-28 更新） | 落盘前脱敏（header/query **默认开启**，body opt-in）、MapLocal sandbox、env/fetch 白名单、API 默认 loopback、CA 私钥 `0600`、`cargo-deny` + Dependabot 已接 CI | `redact_bodies` 仍为 opt-in（改 body 会改变规则/脚本看到的载荷）；advisories 只报告、不阻塞发布（决策 0004） |
| §17 Adapters 对齐 | **Working**（2026-12-30 扩） | 窄 service trait 存在（含 `ListenerService`），Tauri 特有字段留在 adapter；旧 CLI 控制面已删除（决策 0007）；HTTP、MCP、CLI 与 WebUI 已全栈对齐（`flows inspect/explain/server-replay`、`rules transactions/commit/rollback`、`--upstream-client-cert` mTLS、多监听与 HAR 1.2）；**OpenAPI 3.1 规范端点已上线**（`GET /api/v1/openapi.json` 覆盖全量 `/api/v1/*` 路由与核心 schema，`/api/v1/version` 完整声明全部能力） | 自动 TS/Swift SDK codegen 属后续演进 |
| §18 MCP / AI-Native | **Working**（2026-12-30 扩） | 33 个工具 + 5 个资源，类型化输出；含多监听管理、`get_flow_rule_trace`、`inspect_flow_body`（含 MessagePack/CBOR/Socket.IO）、`diff_flow_rules`、`server_replay_flow`（默认 5 分钟临时事务回放录制响应）、**`analyze_traffic`（端点模板聚类、错误率、状态码分桶与 p50/p95/max 延迟诊断）**及临时规则事务 4 工具（`apply_temporary_rules` / `rollback_rule_transaction` / `commit_rule_transaction` / `list_rule_transactions`）；`resources.subscribe` 与写工具 `idempotency_key` 已实现 | `replay_flow` 有意产生新 flow（不是幂等操作）；跨 flow 因果链路分析属后续演进 |
| §19/§20 阶段计划 | **Partial** | Phase A 的数据面关口基本走完 | Phase A 的「关系字段/typed event 基础」未完成；§20「设计」桶里 DNS/SOCKS5/WireGuard/gRPC **无任何设计产物** |
| **发布 / 分发 / Web UI**（路线图未治理） | **Working** | crates.io + npm（`@relay-core/cli`、`@relay-core/mcp` + 7 平台二进制包）+ 内嵌 Web UI | **不在任何规划文档范围内**；webui 未消费 `flow-event` |

---

## 2. 五类横切问题（比任何单个功能更重要）

### 2.1 「声明了，但没有生产者」族

同一类缺陷在四个层面重复出现。它们的共同后果是：**外部无法区分「没有发生」与「没有实现」**。

| 层面 | 声明但无生产者的项 | 证据 |
|---|---|---|
| 事件 | ~~`FlowEvent::Started` / `HeadersReceived` / `BodyChunk` / `MessageReceived`~~ | **已修（2026-10-11/12）**：四者都有了真实生产者——SSE 事件给 `MessageReceived`，`FlowUpdate::Stage` 给 `Started`/`HeadersReceived`，`FlowUpdate::HttpBody` 给 `BodyChunk`（`truncated` 由观察者声明，不再靠猜） |
| 关闭原因 | `CloseReason::TlsError` | **已有生产者**（2026-10-30）：出站 TLS 校验失败写入 Flow；入站 MITM 握手失败仍无 Flow 可承载（§24.7） |
| Flow 字段 | `ResponseTiming.connect_time_ms` / `ssl_time_ms`、`NetworkInfo.sni`、`tls_version` | 生产代码只写 `None`（`proxy/server.rs:171-172` 为 TODO） |
| 指标 | `proxy_invalid_method_total`、`proxy_retry_total` | **已修**：两者都**无任何增量点** ⇒ **永远显示健康**。已从导出面移除（原因写在 `relay-core-lib/src/metrics.rs`），并计入「禁止宣传不存在的能力」类 |

反向也有一例：**代理侧真实存在约 20 个丢弃计数点**（`websocket.rs` 等），但那个计数器**从未导出**
——真实信号反而看不见。**已修**：新增 `relay_core_proxy_flows_dropped_total`。

> **纠正审计结论（本文件第一版写错了）**：曾把 15 个 `relay_core_script_hook_*` 序列也列入「无生产者」。
> 复核后**不成立**：15 个序列在 `relay-core-script/src/lib.rs` 各有 4–5 个增量点，
> 导出在 `relay-core-runtime/src/lib.rs` 的 `get_metrics_prometheus_text`。这是本文件记录的第二处
> **审计自身出错**（第一处是 §5 的 §24.3 与 `mutated_fields`）。教训一致：审计结论必须逐条复核。

**同族的第二种形态：实现了，但没有任何宿主能调到。** 这比「没实现」更难发现，因为代码、测试、路线图 ✅ 全都齐全：

| API | 调用者 | 后果 |
|---|---|---|
| `CoreState::set_retention_policy` | **已接线**：`ProxyPolicy.retention` → `update_policy_from` | 默认 5000 条且 7 天，进程启动后会裁剪；显式无界才不裁。MCP `clear_flows` 可立即清空捕获，不动规则和审计 |
| `CoreState::redact_stored_history` | **已接线**：脱敏 `false → true` 时自动执行（后台） | 打开脱敏现在会重写既有历史；只重写历史、不再重复重写（已锁测试） |
| `ScriptEngine::set_fetch_config` | **已接线**：`--script-fetch-allow` → `CoreState::set_script_fetch_allow` → 引擎 | `relay.fetch` 首次可由宿主启用；**必须在 `load_script` 之前设置**（引擎在构造时快照配置），该顺序要求已写在 setter 文档上 |
| `QuicMode::ExperimentalMitm` | **零调用者**（cfg 门控变体） | 与 §20「暂不投入」边界一致，但它是「未接线的 API 枚举」，正是该条禁止的形态 |
| `get_flows_dropped()` | **零调用者** | 真实存在的代理侧丢弃计数没有出口 |

### 2.2 策略与实际行为不一致（`BodyObservation`）

`BodyObservation::Off` 的文档说「Retain nothing」，决策 [`0002`](./decisions/0002-body-observation-policy.md) 也说引擎默认 `Off` 是为了「无消费者时零拷贝」。但
`relay-core-lib/src/proxy/http.rs` 在**两个方向都无条件安装** `TapBody`，预算取 `policy.max_body_size`（默认 10 MiB），
并把保留下来的前缀发布为 `FlowUpdate::HttpBody`。

- 影响：不是字节错误，而是**成本与承诺不符**——`Off` 并不「零拷贝」，`Full` 对**规则**生效仍需存在 body 阶段规则。
- 同一字段的两份文档互相矛盾：`relay-core-api/src/policy.rs:183-184` 承认 tap 存在，`body_plan.rs` 里 `Off` 却写「Retain nothing」。
- 附带不一致：`body_observation` 字段是 `#[serde(default)]`，会取枚举的 `#[default] = Prefixed`，而 `ProxyPolicy::default()` 显式给 `Off` ⇒ **省略该字段的 JSON 会静默把策略从 Off 变成 Prefixed**。

### 2.2b 安全面：三处「默认不设防」

均已在代码与文件系统上核实：

1. **CA 私钥以 `0644` 落盘。** `relay-core-lib/src/tls/ca.rs:247-251` 用普通 `fs::write`，工作区内**没有任何** `set_permissions`；本机实测 `ca_key.pem` 为 `-rw-r--r--`（仓库根与 `relay-core-cli/` 各一份）。
   好消息：这两个文件**未被 git 跟踪**且被 `.gitignore:80` 覆盖，因此没有泄漏进版本库；坏消息是同一台机器上的任何用户都能读走签发任意站点的能力。
2. **脱敏默认开启（header/query），body 仍为 opt-in。** `RedactionPolicy::default()` 现为 `enabled:true` + `redact_bodies:false`（`relay-core-api/src/policy.rs:128-144`）⇒ `Authorization` / `Cookie` / 敏感 query 默认在落盘前与输出前被清除；`redact_bodies` 关闭时 body 仍原样存储（改 body 会改变规则/脚本看到的载荷，因此留给操作者显式开启）。
3. **依赖漏洞门禁（本次新增后暴露出一批真实漏洞）。** 此前无 `deny.toml`、无 `cargo-deny`/`cargo-audit` 步骤、无 dependabot。
   现在 CI 有 `audit` job：**licences 与 bans 为阻塞门禁**（已实测通过），advisories 先作为**追踪项**（见下）。

   实测 `cargo deny check advisories` 的存量清单（2026-09-13，`Cargo.lock`）：

   | 依赖 | 问题 | 与本项目的关系 |
   |---|---|---|
   | `rustls-webpki 0.101.7` | **3 条证书校验漏洞**：URI name constraints 被错误接受、wildcard name constraints 被接受、CRL 解析可 panic | 直击威胁模型：本引擎做上游证书校验 |
   | `h2 0.4.15` | 空 DATA 帧无界（DoS） | MITM 后的 H2 路径正在用 |
   | `quick-xml 0.39.4` | 属性名重复检查为二次复杂度；`NsReader` 命名空间分配无界 | 间接依赖 |
   | `rustls-pemfile 2.2.0` | 已停止维护 | 与证书 PEM 解析相关 |
   | `lru 0.16.4` | `LruCache::pop()` 缺 panic 安全，潜在 UAF（unsound） | 间接依赖 |
   | `atomic` | `fmt::Pointer` 实现中无效指针解引用 | 间接依赖 |
   | `spin 0.9.8` | 版本被 yank | 经 `sqlx-sqlite` → `flume` |

   **未做任何 ignore**：把其中任何一条写进 `ignore` 等于替团队做了一次安全决策，因此这些条目只报告、不被接受。
   收敛方式已决策：**由 Dependabot 接管**（[`decisions/0004`](./decisions/0004-dependency-advisories-owned-by-dependabot.md)），
   不逐条人工分类。因此 **CI 全绿不等于没有已知漏洞**——在 Dependabot 接入前，
   本表是唯一权威清单，且这些漏洞**不会阻塞发布**（有意接受）。

另有一处能力缺口值得单列：**没有「按 host 决定 MITM / passthrough / drop」的策略**。每个 CONNECT 都无条件 MITM（`proxy/http.rs:46-96` → `tunnel.rs:41`），因此使用证书 pinning 的客户端只能失败——而 §8 的验收标准正是「可按策略 passthrough 而非只能失败」。

### 2.3 文档失真（两个方向，且已修好的一项仍被列为未修）

**已修正（本次）**：
- 路线图 §24.3 仍把 `mock_to_response` 描述为 framing 不安全、base64 以文本发出；**代码已修**（现委托 `build_response_from_flow_response`，丢弃 `content-length`/`transfer-encoding`、按 `encoding` 解码）。已改写为「✅ 已修复」，并注明此前属反向失真。
- `relay-core-lib/src/proxy/mod.rs` 声称「引擎内不存在任何 gzip/deflate/brotli/zstd 处理」，而 `content_encoding.rs` 四个都实现了——已修正。
- `benchmarks/bench_minimal.sh` 把 100 连接不可用归因于「RelayCore answers with `Connection: close`」——**该归因不成立**（见 §2.5），已改写。

**仍未修（需要在路线图里改口径）**：
- `relay-core-lib/tests/wire_matrix.rs` 的 **Action 覆盖表** 是被 §3/§22 当作唯一追踪点引用的表，但它把**已有通过用例**的动作标为 `gap — §24.1`（如 `SetRequestBody`、`SetResponseBody`、响应头），并声称 `Inspect` 是「no wire effect by design」——后者是错的：`Inspect` 会真的暂停交换至多 60s。
- 同一文件头部声称「暴露已知缺口的用例标了 `#[ignore]`」——文件里**没有任何** `#[ignore]`。
- 路线图 §24.1 声称 `SetResponseStatus` 有线路断言，实际只有未被 case 选中的脚手架。
- 路线图 §24.8 把「历史数据可追溯脱敏」标为 ✅，但该入口只有测试调用（见 §2.1）——能力存在、**不可达**。
- 路线图 §24.10 的「493 tests / 22 E2E」已过期（当前 workspace 计数为 836 个测试属性，`wire_matrix` 26 个用例）；同段「不存在断言上游/客户端实际收到字节的测试」**已不成立**。

### 2.4 验证体系：绿灯，但有一部分是空转

| 项 | 现状 | 证据 |
|---|---|---|
| mitmproxy 差分（3 个 fixture） | **在 CI 里静默跳过** | 代码在 `mitmdump` 缺失时打印 skip 后**返回成功**（`mitmproxy_differential.rs:87-92`）；`.github/workflows/` 从不设置 `REQUIRE_MITMPROXY`，也从不安装 mitmproxy ⇒ ubuntu 上 3 个测试记为 **ok**。本机装了 mitmdump，因此本地 3/3 真实通过 |
| soak（`stability_test.sh`，默认 2h） | 未接任何 workflow，且仍指向已饱和的 Python 上游 | grep `.github/workflows` 无命中 |
| fuzz | 无 `fuzz/` 目录、无 `cargo-fuzz`/`arbitrary`；只有 6+5 个确定性对抗用例 | `content_encoding.rs`、`rule/engine/loader.rs` |
| HTTP/2 | **已有两处线路断言** | `wire_matrix_h2c_ingress_is_captured_and_forwarded`（明文 h2c）；`test_https_mitm_h2`（TLS 后两并发 stream + 规则改写 + 版本）。**已补**：出站 RST_STREAM 的 `CloseReason::Reset` 线路用例（`h2_reset_test.rs`）；**仍缺**：GOAWAY/取消的独立语义 |
| 透明捕获 | **零平台级覆盖** | `linux_tproxy.rs` / `macos_pf.rs` / `windows.rs` 各 0 个测试；测试全用 mock |
| UDP E2E | 唯一两个用例是 `#[cfg(not(target_os = "linux"))]` ⇒ **在唯一阻塞门禁平台上被跳过**。**根因已查清**：`UdpProxy::run` 在 Linux 上**无条件**启用 TPROXY（`capture/udp.rs`），因此连「带显式 `remote_addr` 的普通 UDP 转发」也需要 `CAP_NET_ADMIN` + iptables 规则。把该调用限定到透明路径即可让两个用例在 Linux 跑起来 | `udp_integration_test.rs:45,101` |
| 覆盖率门禁 | 仍**无阈值**，但数值已可见 | `ci.yml` 现在把 `cargo llvm-cov --summary-only` 的输出发到 job summary（此前数字既不可见也不阻断）。**未擅自填阈值**：阈值必须来自一次真实测量，而本机未装 `cargo-llvm-cov`；填一个猜的数字要么当场失败要么毫无意义。下一步明确：跑一次拿到基线 → 加 `--fail-under-lines` |
| 依赖审计 | 无 `cargo-audit`/`cargo-deny` 步骤 | grep workflows 无命中 |
| 性能门禁 | `benchmark-gate.yml` 只报告、不阻断 | 同文件 |
| CLI / HTTP 断言密度 | 明显低于 lib/runtime | 测试属性数：`relay-core-http` 17、`relay-core-cli` 88（其中多数是参数解析） |

> 结论：**「CI 绿」目前不能被读作「这些能力都被验证过」**。差分、soak、H2、透明捕获、UDP 五项在 CI 上没有任何有效信号。

### 2.5 性能基线的根因被误判（实测证据）

**可复现命令**（本机，release 二进制）：
```bash
CARGO_TARGET_DIR="$PWD/target-dsh" cargo build --release -p relay-core-cli
CARGO_TARGET_DIR="$PWD/target-dsh" RELAY_CORE_BIN="$PWD/target-dsh/release/relay-core-cli" \
  CONNECTIONS=100 ./benchmarks/bench_minimal.sh quick --duration 10
```

实测结果：**34,532 req/s / P99 21.68ms / 成功率 62.6%**，同时代理日志里
**439 次上游 connect 失败**与 **383 次 `Circuit breaker OPEN`**。

两件事因此可以确定：

1. **「RelayCore 用 `Connection: close` 回应」是错的。** 新增线路用例
   `wire_matrix_client_connection_is_reused_for_a_second_request` 在同一客户端连接上连续发两个请求并都成功（上游未声明 close 时）。
   代理是**忠实转发上游的关闭语义**；当年的症状来自当时默认的 Python 上游（`echo_server.py` 未设
   `protocol_version`，即 HTTP/1.0，每次响应后就关闭）。
2. **100 连接下真正压垮成功率的是熔断器放大**：439 次 connect 失败（≈0.08% 请求）触发 383 次熔断，
   每次对**该 host** 拒绝 30s（`proxy/circuit_breaker.rs:90`，`3 次失败 → 30s`，**不可配置**），
   于是 0.08% 的上游瞬时抖动变成 37% 的失败率。harness 的 INVALID 检测只识别 `os error 49`，
   因此**这种情况会被判为 FAIL 并记在代理账上**。

需要决策的三件事（本文不代为决定）：
- 熔断器默认（3 次 / 30s / 按 host / 不可配置）是否应改为更保守的放大倍率，或改为可配置/默认关闭；
- `CONNECTIONS` 默认值是否重新评估（结论「25」可能依然正确，但**理由必须更换**）；
- baseline 是否在更高并发下重采（当前 `connections: 25`）。

---

## 3. 分布层面：路线图未治理的部分

以下实体存在且已发布，但**不属于 §3–§18 任何一条**：

- `npm/cli`、`npm/mcp`（`@relay-core/cli`、`@relay-core/mcp`）与 `npm/packages/binaries-{darwin,linux,win32}-*` 共 7 个平台二进制包；
- 内嵌 Web UI（`webui/`，随 `relay-core-http` 的 `webui` feature 打包）；
- `publish.yml` / `publish-npm.yml` / `release.yml` / `RELEASE.md` / `scripts/release-preflight.sh` / `scripts/sync-npm-version.py`。

具体缺口：
- ✅ **Web UI 已消费 `flow-event`**（2026-10-11 修复；此前它监听 8 个 SSE 事件却不含 `flow-event`，
  ⇒ 暂停与改动归因在界面上完全不可见）。现在：`lib/flowEvents.ts` 把线上 payload 归约为可读句子
  （`MutationApplied` 会说出**是谁改了哪些字段**，这正是该变体存在的理由）；
  `store.applyFlowEvent` 折叠为「哪些 flow 正在等 Breakpoint」+ 每 flow 有界的事件列表；
  列表行对等待中的 flow 显示 `PAUSED` 徽标，详情页 Trace 标签新增 Lifecycle 段落。
  **未知变体一律忽略**（返回 `null`）而不是猜一个含义或抛错——后者正是 Trace 页卡死那一类缺陷。
  契约：`webui/src/lib/flowEvents.test.ts`（10 个）。
- **CLI 有两套控制面**：`src/server.rs` 的旧 WebSocket/`/api/intercept/*`（自带 `AtomicBool` 状态）与共享 HTTP adapter 并存。
  `rules list` 默认打到无人启动的 18082（控制 API 默认 8082），且**不带任何凭证** ⇒ 面对一个正常运行的 daemon 也失败，两处独立原因。
  `metrics` 的缺陷方向相反：它**能跑，但读的是默认端口上恰好存在的那个引擎**（§5 第 3 条有实测证据），
  因此本段原先「二者必然失败」的说法对 `metrics` 不成立。
  **已修**：两个命令都改走共享的 `ControlClient` + daemon 发现（`commands/daemon_client.rs`）；`metrics --proxy-url` 保留原能力。
- `relay-core-api` 的 crate 文档让用户「依赖 `relay-core`」，但**工作区不存在该 crate**；真正的门面是 `relay-core-runtime`，而它只再导出 `flow` 与 `policy` ⇒ 外部消费者拿不到 `event` / `sse` / `body_plan`。

---

## 4. 建议的推进顺序（跨领域，按「修复已宣称能力的错误语义」优先）

依据 §21 的决策准则排序，**不按模块**：

> **2026-10-28 状态**：本节是 2026-09-13 的排序建议，不是当前待办。此后第 1、2b、3、4、5、7（Web UI `flow-event`）与
> 第 8（typed event 补齐，现含 `RuleEvaluated`）已完成；**仍未完成**的项以路线图 §24 为准。

1. **止血三类「声明但无效」**（§21-1，最高优先）：
   `BodyObservation` 真正成为保留的开关（或改口径、删承诺）；从 Prometheus 面移除或补上那 18 个恒零指标；
   `CloseReason::TlsError` 已有出站生产者（2026-10-30）；`connect_time_ms`/`ssl_time_ms` 仍未赋值，仍需补或删。
2. **修文档失真**（§22-8，成本极低、收益即时）：重写 `wire_matrix` 的 Action 覆盖表与顶部说明；
   修正 §24.1 的 `SetResponseStatus` 声明；把 §24.10 的计数与「无字节断言」更新为实测值。
2b. **安全面三件事（成本极低，风险最高）**：CA 私钥改 `0600` 并加断言测试；
   决定脱敏默认值（打开 headers/query，body 仍可选）或**明确写清默认关闭**；
   接入 `cargo-audit`/`cargo-deny` + dependabot。
   同时把三个「只有测试能调到」的入口接上宿主（retention / 历史脱敏 / script fetch 白名单），或从路线图降级为「未接线」。
3. **让验证体系真的会失败**（§22-2）：CI 安装 mitmproxy 并设 `REQUIRE_MITMPROXY=1`；
   至少 1 个 H2 线路用例；把 UDP E2E 的 `cfg(not(linux))` 移除或说明为何只在 macOS 跑；
   给覆盖率设阈值；接 `cargo-audit`；决定 soak/fuzz 是接 CI 还是从路线图降级为「不承诺」。
4. **关系字段**（§4-1/§19-A）：加 `connection_id`/`parent_flow_id`/`stream_id`（serde 可加，已有兼容性测试证明安全）。
   这是 H2 stream 归组、CONNECT 父子关联、连接级统计（`ConnectionStats.flows_count` 目前硬编码 `0`）的共同前提。
5. **WebSocket `permessage-deflate`**：当前是**静默破坏**（握手头透传但隧道不协商扩展）。
   最小正确解是显式降级：剥离并记录，而不是继续假装支持。
6. **熔断器放大倍率**（§2.5 的决策项）：它同时影响可靠性语义与性能 DoD 的可解释性。
7. **分发与适配器一致性**（§17/§18）：Web UI 接 `flow-event`；MCP 资源改为可订阅或停止推送；
   写工具加幂等键；CLI 的两套控制面收敛为一套，并修掉两个必然失败的命令。
8. ~~**typed event 补齐**：`Started`/`HeadersReceived`/`BodyChunk`/`MessageReceived` 的生产者。~~
   已于 2026-10-12 完成；2026-10-28 又补上 `RuleEvaluated`，现 10 个变体均有生产者。

**明确不投入（建议在路线图里保持）**：DNS / SOCKS5 / TUN / WireGuard / DTLS / HTTP-3 MITM / gRPC-Protobuf 可编辑视图 / OpenTelemetry 全链路 / 分布式压测。
其中 reverse 与多监听建议**从 M1 移到 1.x**——它们不是「未实现」，而是被 `lifecycle.rs` **主动拒绝**，需要生命周期重设计。

---

## 5. 方法与已知不确定项

**方法**：6 个互不重叠的只读审计（全部已返回）（§3/§9/§10/§22；§4/§5/§6/§7/§14；§8/§16；§11/§12/§24.5/§24.6；§13/§15/§24.7/§24.10；§17/§18/§1.3/§19/§20），
每条结论要求给出 `file:line`；加上本文作者对若干高价值结论的独立复核与 1 次实测（§2.5）。
审计**未运行 cargo**，因此「由测试锁定」的说法来自阅读测试源码；测试总数与绿/红状态来自本文作者实跑。

**本文作者独立复核并纠正了审计结论 2 处**：
- 「`mutated_fields` 响应头映射疑似错位」——**不成立**，映射正确（`relay-core-lib/src/rule/engine/actions/mod.rs`）。
- 「§24.3 mock framing 仍不安全」——**不成立**，代码已修（见 §2.3）。

**后续复核又纠正 1 处（2026-10-11）**：审计称「`metrics` 调用**无人提供**的 `/_relay/metrics` ⇒ 必然失败」——**不成立**。
`/_relay/metrics` 与 `/_relay/metrics/prometheus` 由 `relay-core-runtime/src/interceptors/metrics.rs` 的
`MetricsInterceptor`（注册于 `runtime/src/lib.rs:1809`）在**代理监听端口**上直接作答，返回的就是
`CoreMetrics` JSON；而该命令 `--proxy-url` 的默认值恰好是代理的默认监听端口 8080。
实测（代理监听 18899）：`curl http://127.0.0.1:18899/_relay/metrics` → `HTTP 200` + 完整 `CoreMetrics`。

**但 `metrics` 确实有缺陷，只是机制与审计所说的相反——它不会失败，而是会给出错误答案。**
在一次使用隔离数据目录的集成测试里，为该测试**自己的** daemon 执行 `metrics`，它报出的是本机**另一个引擎**的数字
（`flows_total: 95073`、`proxy_http_request_total: 52193`，即那台已运行 472 小时的开发者代理），
因为默认端口 8080 上恰好有别人。对一条监控命令而言，**静默读错引擎比读不到更危险**。

**两个命令都已修**：`commands/daemon_client.rs` 提供唯一的 daemon 发现与凭证来源，
两个命令都改走共享的 `ControlClient`。契约由 `live_state_commands_reach_the_running_daemon` 锁定，
已双向验证——旧代码下该测试以两种独立方式失败：
`http://127.0.0.1:18082/api/v1/rules: Connection refused`，以及 `left: 95073, right: 0`。
教训与 §2.1 同源：**审计结论同样必须逐条复核**；这次错的是审计，
而且错误方向是把「能跑但答错」说成「跑不了」，恰好掩盖了真正的问题。

**已知不确定项（不应被当作结论）**：
1. 透明捕获（Linux TPROXY / macOS PF / WinDivert）是否**真的工作**无从判断——0 测试且需要 root；本文只能确认「无覆盖」。
2. `Layer::Tcp`/`Udp` 的 Flow 能否原样通过 SQLite 往返，无测试；只能确认不 panic。
3. `scripts/ci-check.sh` 的 webui 步骤在本沙箱内因 `~/.npm` 不可写而失败（环境限制，非代码问题）；Rust 三段（fmt/clippy/test）为本文实跑通过。
4. §20「只做设计」桶在仓库内**没有任何设计产物**，因此「已设计」与「未开始」无法从代码区分。

**可复现命令**：
```bash
CARGO_TARGET_DIR="$PWD/target-dsh" cargo test --workspace        # 661 passed / 0 failed
CARGO_TARGET_DIR="$PWD/target-dsh" cargo clippy --workspace --tests -- -D warnings
CARGO_TARGET_DIR="$PWD/target-dsh" cargo test -p relay-core-lib --test wire_matrix   # 26/26
REQUIRE_MITMPROXY=1 CARGO_TARGET_DIR="$PWD/target-dsh" \
  cargo test -p relay-core-lib --test mitmproxy_differential      # 3/3（本机有 mitmdump）
```
