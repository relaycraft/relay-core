# RelayCore L7-First Engine Evolution Roadmap

> RelayCore 七层优先、四层可演进的长期能力路线图（精简对齐版；2026 年已完成项、修复过程与更正记录已归档至 [`docs/history/roadmap-2026.md`](./history/roadmap-2026.md)）。

- **Status**: Active / 唯一规划权威
- **Created**: 2026-08-25
- **Updated**: 2026-12-31（`v0.19.x` 稳定化窗口）
- **Positioning**: L7-first, L4-ready；以 HTTP 生态为主，保留向通用传输代理扩展的架构空间
- **Related**:
  - [`engine-capability-status.md`](./engine-capability-status.md)：`v0.19.x` 能力现状单一快照（实测证据；与本文冲突时以代码与实测为准）
  - [`post-v0.19-stabilization-plan.md`](./post-v0.19-stabilization-plan.md)：`v0.19` 之后、契约冻结（`v0.20.0`）前的阶段性稳定化计划
  - [`decisions/README.md`](./decisions/README.md)：对外可见的关键架构与契约决策（0001–0016）
  - [`history/roadmap-2026.md`](./history/roadmap-2026.md)：2026 年完整历史路线图、已完成交付叙述与审计修复日志
  - `AGENTS.md`：工程纪律、TDD、Offline-First 与发布要求

> **English Summary (§0–§2)** — RelayCore is an embeddable, **L7-first, L4-ready** proxy engine
> focused on reliable HTTP/1.x, HTTPS MITM, HTTP/2, WebSocket, and SSE interception with composable
> rules, scripts, replay, and recording. Completion is governed strictly by measured code, wire E2E
> tests, and CI reality rather than historical trackers. Priorities are split into **M0**
> (architecture gates), **M1** (L7 baseline), **E** (extensible future work), and **X** (out of
> scope). Capabilities carry explicit maturity labels (`Stable`, `Experimental`, `Preview`,
> `Planned`) and MUST NOT be marked `Stable` while open wire-level gaps remain in §24.

---

## 0. 文档目的

本路线图回答三个问题：

1. **哪些能力必须立即收口**，避免错误的线路语义、失真的公开能力或兼容性债务（M0）？
2. **哪些能力构成可信 L7 代理引擎的必要基线**（M1）？
3. **哪些能力仅保留扩展点、不作为当前交付承诺**（E / X）？

核心原则：近期优先保证已公开 L7 能力在线路层真实、稳定、可组合；长期沿既有扩展点渐进演进到 L4 与更多捕获模式。

---

## 1. 定位与范围边界

```text
Primary / 主工作面（M0 / M1）
  HTTP/1.x → HTTPS MITM → HTTP/2 → WebSocket → SSE → gRPC framing
       ↓           ↓          ↓          ↓
  Rules / Scripts / Intercepts / Replay / HAR / Lazy Storage

Evolution / 可演进工作面（E）
  Generic TCP/TLS → UDP sessions → DNS → QUIC metadata
       ↓
  SOCKS5 / Local Capture / TUN / WireGuard
```

- **明确不做（X）**：完整 HTTP/3 应用层 MITM、完整 DTLS MITM、Wireshark 级通用内核抓包、`cargo-fuzz`（见决策 [0011](./decisions/0011-soak-and-fuzz-ci-promise.md)）、为单一 UI 形状污染 engine 核心模型。
- **RelayCraft 角色**：官方桌面宿主与回归验证面，而非底层数据面的唯一设计驱动力。建议长期投入：Core 数据面与 L7 协议 55%–65%，正确性/测试/性能/安全 20%–30%，Adapters 对齐 10%–20%。

---

## 2. 优先级与成熟度定义

| 等级 | 定义 | 成熟度标签 | 含义 |
|---|---|---|---|
| **M0 架构必做** | 延后会扩大错误语义或造成破坏性返工 | `Stable` | 有真实线路测试，受兼容性约束 |
| **M1 L7 基线** | 可信 L7 引擎核心能力，分批交付 | `Experimental` | 可用，行为/模型可能微调 |
| **E 可演进** | 预留扩展点，按需求触发 | `Preview` | 早期验证，不保证完整语义 |
| **X 暂不投入** | 成本/收益不匹配当前定位 | `Planned` | 仅设计或占位，不得对外宣传 |

---

## 3–18. 各能力面现状、未完成项与验收标准

> 2026 年已交付细节（A1–A6、Phase A/B、Wave 1–3）见 [`docs/history/roadmap-2026.md`](./history/roadmap-2026.md)。下表只保留**当前判断、未完成项与验收口径**。

| 章节 | 能力面 | 当前判断（v0.19.x） | 仍开放项 | 验收口径 |
|---|---|---|---|---|
| **§3** | 数据面与 Mutation Pipeline | `BodyPlan`（`PassThrough`/`Capture`/`Buffer`）、`BodyObservation` 策略（[0002](./decisions/0002-body-observation-policy.md)）与 Flow 单一事实来源已就位 | `Flow.meta` 显式 body 替换标记（免去未改写时的重复物化，E） | 修改/未修改路径均有线路字节断言，超预算不破坏转发 |
| **§4** | Connection / Stream / Message 模型 | `Flow`、`CloseReason`、9 变体 `FlowEvent`（[0003](./decisions/0003-typed-events-alongside-flow-snapshots.md)）、CONNECT 隧道记录（[0010](./decisions/0010-connect-tunnels-recorded-not-listed.md)）已交付 | 独立 `ConnectionId` 跨连接关联与更细阶段事件（E） | `close_reason` 与终局事件覆盖 HTTP/WS/UDP 全出口 |
| **§5** | HTTP/1.x 与 Body 编解码 | 双向 `Content-Encoding`（gzip/deflate/br/zstd）注册表与解压重编码（[0014](./decisions/0014-content-codec-registry.md)）已交付 | —（M0/M1 已闭环） | 双向压缩改写与未知编码降级均有线路用例 |
| **§6** | HTTP/2 | h2c 双向、CONNECT 内 h2c、HTTPS MITM H2、trailer、`RST_STREAM` 已覆盖 | `GOAWAY` 稳定线路复现与取消语义断言（M1） | 并发 stream、trailer 与异常关闭均在线路层可观测 |
| **§7** | WebSocket 与 SSE | WS 握手/帧修改/mock、SSE 帧契约统一（`relay-core-api/src/sse.rs`）与 `Last-Event-ID` 回放已交付 | WS permessage-deflate（E） | WS 会话起止/失败与 SSE 帧编解码均有 round-trip 与线路断言 |
| **§8** | TLS / PKI 策略层 | passthrough/drop、上游证书校验策略（[0013](./decisions/0013-upstream-certificate-verification-policy.md)）、按 host mTLS、wildcard/IDN、opt-in `SSLKEYLOGFILE` 已交付 | 按**客户端**的 TLS 决策与 JA3/JA4 指纹（E） | 证书校验矩阵、mTLS 与 key log 均有真实握手 E2E |
| **§9** | 代理模式与 Capture Sources | 正向代理 + Reverse HTTP/HTTPS 与多监听（[0015](./decisions/0015-reverse-proxy-and-multi-listener.md)）已交付；Linux `REDIRECT`/`TPROXY` TCP 已接入 `transparent-linux` CI | macOS PF / WinDivert 内核级 E2E（E）；UDP TPROXY CI（E） | 平台级能力须有真实内核/netns 端到端用例，不得以 mock 替代 |
| **§10** | 通用 TCP/UDP/DNS 与 L4 扩展 | 仅保留 `CaptureSource` 与 `UdpProxy` 基础结构 | SOCKS5 / DNS / TUN / WireGuard（Phase D，全部延后） | 不得复制 L7 处理链 |
| **§11** | Rules / Scripts / Manual Intercepts | 统一规则引擎、`RuleTraceStore`、临时规则事务与 TTL 自动回滚、脚本故障隔离（`ScriptInterceptor::unavailable`）已交付 | `RuleTraceStore` 持久化（E）；101/Ubuntu 26.04 V8 SIGSEGV 根因定位（§24.11） | 规则/脚本/拦截在所有宿主语义一致；脚本不可用时 daemon 不崩溃 |
| **§12** | Fault Injection 与流量模拟 | 限速、延迟、超时、连接重置、mock 响应已支持 | 复杂网络抖动模板（E） | 故障动作在 Flow 中留下明确 `close_reason` 与 trace |
| **§13** | Recording / Body Storage / Replay / HAR | SQLite `SCHEMA_VERSION = 3` Lazy Body 存储、有界保留（[0008](./decisions/0008-bounded-flow-retention.md)）、HAR 1.2 双向导入导出、`server_replay` 已交付 | 大文件外部 blob 存储（E） | 迁移、prune/clear 级联无孤儿行、脱敏穿透外置 body |
| **§14** | Content Codec / Semantic Inspector | JSON/Protobuf/gRPC/GraphQL/JWT 语义视图与 `.proto` 缓存已支持 | MsgPack / CBOR 等扩展（E） | 仅在读取/详情阶段解析，不阻塞转发热路径 |
| **§15** | Observability / Reliability / Performance | Prometheus 指标、熔断策略化（[0005](./decisions/0005-circuit-breaker-defaults.md)）、明文 + TLS H1/H2 协议标注基线、120m 明文/TLS soak workflow 已就位 | OpenTelemetry 导出与分布式压测（E） | 基线须标注两端协议；soak 0 panic 且 RSS 增长 < 20% |
| **§16** | Security / Privacy | 默认脱敏（[0006](./decisions/0006-redaction-on-by-default.md)）、历史回溯脱敏、脚本 env/fetch 沙箱、Dependabot 漏洞治理（[0004](./decisions/0004-dependency-advisories-owned-by-dependabot.md)）已交付 | 持续跟进 Dependabot 告警 | 敏感信息默认不落盘、不回传未授权客户端 |
| **§17** | Adapters 与 RelayCraft 对齐 | `CoreState` 按能力域拆分（`state/*.rs` + Domain structs）、`relay-core-tauri` 命令全对齐、OpenAPI 3.1 TS 代码生成已交付 | `v0.19.x` 处于 **Contract RC**（[0016](./decisions/0016-contract-freeze-gate.md)），待通过冻结闸门后发 `v0.20.0` | 适配器共享 runtime service，公开 API 零破坏 |
| **§18** | MCP / AI-Native 能力 | 守护进程控制面（[0007](./decisions/0007-daemon-control-plane.md)）、34+ MCP 工具、资源订阅、body 前缀观察（[0009](./decisions/0009-daemon-observes-body-prefix.md)）、共享流量聚类分析已交付 | 按代理/Agent 场景增量扩展工具（E） | 工具结果可被机器稳定消费，与 HTTP/CLI 口径一致 |

---

## 19. 分阶段路线

- **Phase A（已完成）**：收敛 Flow 单一事实来源、`BodyPlan`、类型化事件、脱敏与保留策略、可信压测与差分门禁。
- **Phase B（已完成）**：双向 `Content-Encoding`、H2/SSE/gRPC、Reverse HTTP/HTTPS 与多监听、HAR 1.2 导入、Lazy Body 存储、Tauri 与 OpenAPI 3.1 对齐。
- **Post-v0.19 Stabilization（当前进行中）**：契约 RC 观察窗、120m 明文/TLS soak、RelayCraft ≥ 10 工作日 dogfooding、`CoreState` 拆分、透明捕获与脚本故障隔离、文档瘦身；闸门通过后发布 `v0.20.0`（Contract Frozen）。
- **Phase C（v0.20+）**：按客户端 TLS 决策、H2 `GOAWAY`/取消语义完善、WebSocket 扩展、OpenTelemetry。
- **Phase D（按需求触发）**：SOCKS5 / DNS / TUN / WireGuard 与通用 L4 捕获。

---

## 20. 近期明确范围

- **当前必须完成**：[`post-v0.19-stabilization-plan.md`](./post-v0.19-stabilization-plan.md) §8 契约冻结闸门的全部退出条件。
- **只留扩展点、不承诺交付**：SOCKS5、DNS、TUN、WireGuard、JA3/JA4、OpenTelemetry。
- **暂不投入**：HTTP/3 应用层 MITM、DTLS MITM、`cargo-fuzz`、无安全公告驱动的大版本依赖升级（`solid-js 2.0`、`rcgen 0.14`、`etherparse 0.21`）。

---

## 21. 决策准则

新增能力进入排期前依次回答：

1. 是否修复已宣称能力的错误线路语义？（最高优先）
2. 是否避免未来破坏性数据模型/拦截器返工？（进入 M0）
3. 是否属于主流 L7 调试场景？（进入 M1 候选）
4. 是否仅对单一宿主有价值？（留在 adapter）
5. 是否引入新 L4 捕获/协议栈？（默认进入 E）
6. 是否有真实场景、fixture 与验收方式？（否则不得标 Stable）
7. 是否复用既有 `CaptureSource` / `Interceptor` / `Service` 而不复制处理链？

---

## 22. Definition of Done

> **English Summary (§22)** — A capability may be marked `Stable` only when all ten criteria hold:
> explicit data-plane semantics, real wire E2E tests, failure-path tests, size/time/concurrency
> budgets, structured errors and metrics, Flow-to-wire fidelity, shared runtime service exposure
> across HTTP/Tauri/MCP, accurate docs without over-claiming, green `./scripts/ci-check.sh`, and no
> unexplained performance or resource regressions.

一项 engine 能力只有同时满足以下 10 条，才能标记 `Stable`：

1. 有明确的数据面语义
2. 有真实线路 E2E
3. 有失败路径测试
4. 有大小/时间/并发预算
5. 有结构化错误和可观测指标
6. Flow 记录与线路事实一致
7. HTTP / Tauri / MCP 至少能通过共享 service 获取结果
8. 文档没有超出真实实现进行宣传
9. `./scripts/ci-check.sh` 通过
10. 性能和资源消耗没有无法解释的显著回退

---

## 23. 最终方向

RelayCore 首先要成为一个**数据面语义可靠、流式处理正确、HTTP/HTTPS/HTTP2/WebSocket/SSE 能力完整、规则和脚本真正在线路上生效、可嵌入且可持续演进的现代 L7 代理引擎**；在此基础上沿稳定的 `CaptureSource`、`ProtocolLayer` 与 `Interceptor` 扩展点渐进演进到通用 L4。

---

## 24. 已知失真项与验证边界（仅保留开放项）

> **English Summary (§24 Open Items)** — Only currently **open** gaps and verification boundaries
> remain here. All closed 2026 audit items (§24.1–§24.9 fixes) are preserved in
> [`docs/history/roadmap-2026.md`](./history/roadmap-2026.md). Capabilities listed below MUST NOT be
> advertised as `Stable` until closed.

### 24.1 仍开放的规则动作（历史其余项已全部修复）

- `SetTtl`：有意不实现（需 raw socket，超出当前连接模型）；不得宣传为可用。

### 24.6–24.9 仍开放的局部边界

- **H2 `GOAWAY` / 取消语义**：`RST_STREAM` 已有线路用例，`GOAWAY` 仍有独立变体但缺稳定线路复现与取消语义断言。
- **TLS 按客户端决策与 JA3/JA4**：未实现（入站/出站按目标 host 策略、mTLS 与 `SSLKEYLOGFILE` 均已实测）。

### 24.10 性能与验证基线记录

- **v0.19 明文 P99 复核已闭环（2026-12-31）**：同机交替背靠背重测 `v0.18.0` 与 `v0.19.0`（各 2 轮，3 warmup + 5×30s，25 conn，1KB）：`v0.18.0` 均值 **39,418 req/s / P99 0.85 ms**，`v0.19.0` 均值 **39,418 req/s / P99 0.85 ms**（RSS 均为 6.0 MB）。原 `baseline_v0.19.0.md` 的 1.16 ms（±0.52，max 2.08 ms）确认为单轮离群噪声，**无性能回归**。
- **TLS 同协议对照组已补齐（2026-12-31）**：`bench_minimal.sh` 现强制在报告中写明 Client→Proxy 与 Proxy→Upstream 两段协议及 ALPN；`v0.19.0` 实测 **TLS H1** 42,065.2 req/s / P99 0.92 ms（[`baseline_tls_v0.19.0.md`](../benchmarks/results/baseline_tls_v0.19.0.md)）、**TLS H2** 41,269.2 req/s / P99 0.93 ms（[`baseline_tls_h2_v0.19.0.md`](../benchmarks/results/baseline_tls_h2_v0.19.0.md)）。
- **已归档作废基线**：`baseline_tls_v0.18.0.{md,json}` 实际测于 `7ec815e`（v0.18.0 之后）且未标注协议，已移入 `benchmarks/results/archived/` 仅作历史参考；历史 `release_v0.15.0` 报告因与实测差 6 倍已作废。
- **0 个 `#[ignore]` 口径**：所有特权或外部依赖用例均以环境变量门控（`REQUIRE_MITMPROXY=1`、`RELAY_PRIVILEGED_E2E=1`）并在专用 CI job 中强制执行。

### 24.11 验证边界（2026-12-31 更新）

| 能力 | 已实测 | 未验证 / 开放边界 |
|---|---|---|
| HTTP/1.x、H2（含 h2c 双向）、WS、SSE、gRPC framing、Reverse HTTP/HTTPS、双向 Content-Encoding、`relay-core-tauri` 全命令与 OpenAPI 3.1 TS 契约 | macOS 本机 + Linux CI 全量套件 + Windows CI 无特权单测（`relay-core-api` / `relay-core-runtime`） | Windows 全量集成测试与特权捕获未跑；H2 `GOAWAY` 稳定复现缺失 |
| TLS 策略（passthrough/drop、校验模式、按 host mTLS、SNI/ALPN、wildcard/IDN、opt-in `SSLKEYLOGFILE`） | 线路用例 + trust matrix + HTTPS 父代理 + mTLS E2E + key log E2E | 按**客户端**的 TLS 决策与 JA3/JA4 未做 |
| 透明捕获 | Linux `REDIRECT`（`SO_ORIGINAL_DST`）与 `TPROXY` TCP（`IP_TRANSPARENT`）已接入 `transparent-linux` CI job（双 netns + 双向负例） | macOS PF 与 WinDivert 本窗口不做（保持未验证）；UDP TPROXY 尚未进 CI |
| 规则 trace & 临时规则事务 | 全栈单测与 TTL 自动回滚用例 | `RuleTraceStore` 仅内存存储，daemon 重启清空 |
| Script / Deno（V8） | macOS 与标准 Linux CI 通过；已具备初始化故障隔离（`ScriptInterceptor::unavailable` + 契约测试），初始化失败时 daemon 不崩溃 | 特定内核环境（101 / Ubuntu 26.04）上 V8 isolate 初始化 SIGSEGV 待在目标机采集 core dump 定位根因 |
| 长稳（Soak）与性能 | 120m 明文与 120m TLS soak 已接入 `soak.yml` 并触发执行；明文与 TLS H1/H2 协议对齐基线已实测 | 120m soak 结果与 RelayCraft ≥ 10 工作日 dogfooding 待窗口内收口 |
