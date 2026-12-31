# RelayCore L7-First Engine Evolution Roadmap

> RelayCore 七层优先、四层可演进的长期能力路线图

- **Status**: Active / 长期对齐文档
- **Created**: 2026-08-25
- **Updated**: 2026-11-01
- **Scope**: RelayCore engine / runtime / API 的底层能力与长期演进
- **Positioning**: L7-first, L4-ready；以 HTTP 生态为主，保留向通用传输代理扩展的架构空间
- **Related**:
  - [`proxelar-rama-learning-directions.md`](./proxelar-rama-learning-directions.md)：外部参考项目审计与借鉴优先级
  - `.ai/archived/relaycraft-integration/056-relaycraft-mitmproxy-migration-checklist.md`：RelayCraft 接入与契约迁移清单（已归档，仅作背景）
  - `.ai/archived/2026-h2-roadmap/`：历史里程碑与 1.0 规划（已归档，仅作背景）
  - [`engine-capability-status.md`](./engine-capability-status.md)：**能力现状盘点**（实测 + file:line 证据）。
    本文档是**规划**权威；该文档回答「现状是什么」。两者冲突时以代码与实测为准，并应回来修正本文档。
  - [`post-v0.19-stabilization-plan.md`](./post-v0.19-stabilization-plan.md)：v0.19 之后、契约冻结前的阶段性稳定化计划
  - `AGENTS.md`：工程纪律、TDD、Offline-First 与发布要求

---

> ## 阅读须知 / Reading Notice
>
> **本文档是 RelayCore engine 数据面与协议能力演进的对齐文档。**
> 自本文档生效起，`.ai/archived/**` 下的全部历史路线图（含 `full-roadmap-2026.md`、`BACKLOG.md`、
> `known-bugs.md`、`competitive-positioning.md` 及各期计划文档）**不再作为推进目标**，仅作历史背景保留。
> 凡历史文档与本文档冲突的，以本文档为准。
>
> 历史文档中「M6/M7 已完成」等完成度口径与代码现状不一致（例如 `benchmarks/results/` 仅有 v0.8.2 / v0.8.3
> 基线，当前版本为 0.15.0），**完成度一律以代码、测试与 CI 的实测结果为准**，不以历史文档的进度表为准。
>
> **已知失真项 / Known gaps** — 下列能力当前在代码中存在但与公开描述不符，在修复前**不得标记 Stable**：
> 见 §24。
>
> This document is the alignment source for RelayCore's engine data plane and protocol evolution.
> All historical roadmaps under `.ai/archived/**` are background only; where they disagree, this
> document wins. Completion status is determined by measured code/test/CI reality, not by the
> historical progress trackers.
>
> **Language**: 本文档当前为中文单语正文（与 `AGENTS.md` 的双语要求存在差距），英文版待补。

---

## 0. 文档目的

RelayCore 的近期目标不是在数月内复刻 mitmproxy 的全部协议、模式和生态，也不是立刻演化为覆盖完整网络链路的通用抓包平台。

本路线图用于回答三个问题：

1. **哪些能力现在必须处理**，否则会形成错误的数据面语义、失真的公开能力或未来难以兼容的架构债务？
2. **哪些能力属于 L7 代理引擎的必要基线**，应在未来数月分阶段补齐？
3. **哪些能力应保留架构入口但长期演进**，不能转化成当前版本的交付承诺？

核心原则：

> 近期优先保证已公开 L7 能力在线路层真实、稳定、可组合；长期逐步拓展协议理解、捕获模式和 L4 数据面，而不是一次性追平所有竞品功能。

---

## 1. 定位与范围边界

### 1.1 当前定位

RelayCore 是一个以七层 HTTP 生态为主要工作面、兼顾未来四层扩展能力的可嵌入代理引擎：

```text
Primary / 主工作面
  HTTP/1.x → HTTPS MITM → HTTP/2 → WebSocket → SSE
       ↓           ↓          ↓          ↓
  Rules / Scripts / Intercepts / Replay / Recording

Evolution / 可演进工作面
  TLS sniffing → Generic TCP/TLS → UDP sessions → DNS → QUIC metadata
       ↓
  Reverse / SOCKS / Local Capture / TUN / WireGuard 等捕获入口
```

### 1.2 近期不追求的范围

未来几个月不以以下目标作为交付承诺：

- 完整 HTTP/3 应用层 MITM
- 完整 DTLS MITM
- 通用内核级抓包或 Wireshark 替代
- 覆盖任意 L4/L7 协议的自动解析
- mitmproxy 全部 addon hooks、commands、content views 的逐项复刻
- 同时交付 SOCKS、TUN、WireGuard、Local Capture、DNS 等所有模式
- 因 RelayCraft 当前 UI/API 形状而污染 engine 内部模型

### 1.3 RelayCraft 的角色

RelayCraft 是 RelayCore 的重要官方宿主，但不是底层路线图的唯一目标函数：

- 作为真实需求来源，验证能力是否有产品价值
- 作为回归宿主，验证 adapter 和契约稳定性
- 作为架构约束，确保 core 不依赖具体 UI
- 不以短期迁移需求替代 engine 自身的数据面设计

建议长期投入比例：

| 投入方向 | 建议比例 |
|---|---:|
| Core 数据面、L7 协议与可编程处理 | 55%–65% |
| 正确性、测试、性能、稳定性、安全 | 20%–30% |
| RelayCraft 与其他 adapters 持续对齐 | 10%–20% |

---

## 2. 优先级定义

本文不把所有“必做”都解释为下一版本完成，而是进一步拆分：

| 等级 | 定义 | 时间含义 |
|---|---|---|
| **M0 架构必做** | 延后会扩大错误语义、破坏兼容性或导致未来大规模返工 | 立即开始，未来 1–2 个阶段完成 |
| **M1 L7 基线必做** | 成为可信 L7 代理引擎所需，但可按协议和场景分批交付 | 未来数月持续推进 |
| **E 可演进** | 有长期价值，应预留扩展点，但不是当前承诺 | 6–18 个月或按需求触发 |
| **X 暂不投入** | 成本/收益不匹配当前定位 | 不进入近期排期 |

所有公开能力还应标记成熟度：

```text
Stable        已有真实线路测试，行为受兼容性约束
Experimental  可使用，但行为和模型可能调整
Preview       面向早期验证，不保证完整语义
Planned       仅设计或占位，不应宣传为已支持
```

---

## 3. 数据面处理与 Mutation Pipeline

### 当前判断

RelayCore 已有 header/body 分阶段 interceptor、TapBody、规则和脚本链，但 `Flow` 观察状态与真正在线路上传输的 `Request/Response/Body` 尚未形成稳定的单一事实来源。

风险集中在：

- Body 尚未消费时执行 Body-stage 规则
- 修改 Flow 不一定修改真实线路对象
- Response header/status 修改与原始 `res_parts` 可能脱节
- Body 替换后 Content-Length/Content-Encoding 未必同步
- Rule、Script、Manual Intercept 的修改返回语义不完全一致

### 必做（M0）

1. **建立真实线路 Action Matrix**
   - 每个公开 Action 必须通过真实客户端 → RelayCore → 上游 E2E 验证
   - 断言上游或客户端实际收到的字节，而不是只断言 Flow 对象被修改
   - 覆盖 RequestHeaders、RequestBody、ResponseHeaders、ResponseBody、WebSocketMessage

2. **引入显式 Mutation 类型**
   - `RequestMutation`
   - `ResponseMutation`
   - `HeaderPatch`
   - `BodyMutation`
   - mutation 作为线路控制结果，Flow 作为观察/记录结果

3. **引入 BodyPlan**
   - `PassThrough`
   - `Tap`
   - `Buffer`
   - `Replace`
   - `TransformStream`
   - `Reject`
   - 根据已编译规则、脚本 hook、inspect 需求选择最低成本策略

4. **定义 interceptor 合并规则**
   - 顺序、优先级和短路语义固定
   - terminal action 与 non-terminal mutation 分离
   - 明确多个 header/body mutation 的覆盖和冲突规则

5. **维护 HTTP framing 正确性**
   - Body 替换后重算或删除 `Content-Length`
   - 正确处理 `Transfer-Encoding`
   - 保留 trailers
   - 不允许旧压缩头描述新未压缩 Body

6. **公开能力真实性治理**
   - 无真实线路测试的 Action 标记 Experimental/Preview
   - 完全未接线的能力不得在 README/API schema 中宣称 Stable

### 可演进（E）

- 真正的 chunk-by-chunk 流式文本/正则变换
- 增量 JSON/SSE/Protobuf 转换
- 零拷贝 splice/sendfile 路径
- 多脚本并行只读 observer
- 可撤销 mutation transaction
- 分布式或远程 interceptor
- 有意构造畸形 HTTP framing 的协议测试模式

### 验收标准

- 每个 Stable Action 至少有一个真实线路 E2E
- Flow 最终状态与线路实际状态一致
- 大 Body 在无 Body 规则时保持流式
- 超预算时结构化记录 skipped/degraded 原因

---

## 4. Connection / Stream / Message 数据模型

### 当前判断

现有 `Flow` 对单个 HTTP exchange 友好，但对 HTTP/2 多路复用、WebSocket 长会话、CONNECT 父子流、QUIC stream、TCP/UDP message 的表达能力不足。

### 必做（M0）

1. **增加兼容性的关系字段**
   - `connection_id` —— ✅ **已交付**（每次 accept 一个 id；同一连接上的所有 exchange 共享）
   - `parent_flow_id` —— ✅ **已交付**（隧道内的 Flow 指向它所在的那条 CONNECT Flow，
     决策见 [`decisions/0010`](./decisions/0010-connect-tunnels-recorded-not-listed.md)）
   - `protocol_stack` —— ✅ **已交付**（例如 `["tcp","tls","h2"]`、`["tcp","h2c"]`、`["udp"]`；
     由**观察到的**事实推导：传输层、是否终止了 TLS、hyper 实际解析出的 HTTP 版本。
     它**不是 ALPN**：ALPN 是「被提议与协商」的另一件事）
   - `stream_id` —— ⬜ **不交付，降级为 E（见下）**
   - 四项均以 optional/backward-compatible 方式加入（`serde(default, skip_serializing_if)`）

   > **`stream_id` 为什么不做（已调研，勿重复调研）**：没有任何应用层代理暴露线路 stream id，
   > 因为它只在数据包层可得。mitmproxy 的 `Flow` 没有它（只有 `client_conn`/`server_conn`，
   > 各自带一个 UUID `id`）；HAR 1.2 只有 `entry.connection`（父 TCP/IP 连接 id）；
   > Envoy access log 只有 `%CONNECTION_ID%`；`http2.streamid` 属于 tshark 这类抓包器
   > （其手册说明第三套编号用于 HTTP/2 与 QUIC「因为它们多路复用」）。
   > 本引擎也无法拿到：**hyper 1.10.1 不提供**（`src/ext/` 仅有 `h1_reason_phrase` 与
   > `informational`；h2 server 只往 request extensions 写入 `Protocol`）。
   > 结论：「同一 H2 连接的 streams 可归组」由 `connection_id` 满足（§4 验收标准已达成）；
   > `stream_id` 的**线路保真价值**（与 Wireshark 帧对齐）保留为 E——
   > 只有将来由我们自己驱动 h2 连接时才可能提供真实值，届时不得用「连接内序号」冒充。
   > **不得**在目前状态下以任何形式宣称已记录 stream id。

2. **区分生命周期层级**
   - Connection：传输连接生命周期 —— 已有 id（`connection_id`），且
     `ConnectionStats.flows_count` 不再是硬编码的 0，而是**在构造 Flow 处计数**
     （一条连接的所有路径：普通 exchange、WebSocket 握手、隧道内部），
     因为只有一个地方的计数才是真的。契约：`disconnect_reports_how_many_flows_the_connection_produced`
   - Stream/Flow：HTTP exchange 或逻辑 stream
   - Message：WebSocket frame、SSE event、未来 TCP/UDP message

3. **统一错误和关闭原因**
   - client close
   - upstream close
   - timeout
   - reset
   - policy drop
   - parser error
   - TLS error

4. **类型化事件模型** —— ✅ **全部 10 个变体都有生产者**（2026-10-12，2026-10-28 增补 `RuleEvaluated`）
   - `FlowStarted` ✅（`FlowUpdate::Stage{Started}`，在请求头解析处声明）
   - `HeadersReceived` ✅（`Stage{RequestHeaders}` / `Stage{ResponseHeaders}`，按方向）
   - `BodyAvailable/BodyChunk` ✅（`FlowUpdate::HttpBody`，`observed_bytes` 与 `truncated` 都由观察者声明）
   - `MessageReceived` ✅（被代理 SSE 事件，见 §7.2）
   - `MutationApplied` ✅
   - `RuleEvaluated` ✅（逐规则评估，含未匹配/跳过/失败，见 §24.6）
   - `InterceptPaused/Resolved` ✅
   - `FlowCompleted/Errored` ✅（由 Flow 记录的关闭原因发出）

5. **保持 adapter 稳定**
   - 现有 Flow JSON 在兼容窗口内只做加法
   - HTTP/Tauri/MCP 可消费同一事件模型

### 可演进（E）

- QUIC connection migration 地址历史
- HTTP/2/3 priority/dependency 信息
- TLS session resumption 与 0-RTT
- 跨连接因果关系
- 请求 fan-out/fan-in 图
- 分布式 trace 与代理 Flow 的关联图

### 验收标准

- ✅ **CONNECT 外层与内层 Flow 可关联**（2026-10-11）：CONNECT 现在产生一条带 `connect` 标签的
  Flow，隧道内的每条 Flow 用 `parent_flow_id` 指向它，且两者共享 `connection_id`。
  契约：`flow_relationships.rs` 的 `a_tunnel_records_its_connect_flow_and_links_the_exchanges_inside_it`。
  呈现上默认不进请求列表（决策见 [`decisions/0010`](./decisions/0010-connect-tunnels-recorded-not-listed.md)）。
- ✅ **同一 HTTP/2 连接的 streams 可归组**（2026-10-11）：同一连接上的所有 exchange 共享
  `connection_id`。契约：`exchanges_on_one_connection_share_a_connection_id`、
  `separate_connections_get_separate_ids`。
- ⬜ WebSocket/SSE messages 不再依赖覆盖整个大 Flow 才能增量传输（WS 已有
  `FlowUpdate::WebSocketMessage` 增量路径；**被代理的 SSE 事件级解析仍未做**，见 §7.2）

---

## 5. HTTP/1.x 与 Body 编解码

### 必做（M1）

1. HTTP/1.0 与 HTTP/1.1 基础兼容
2. keep-alive、half-close、upgrade、CONNECT 生命周期
3. hop-by-hop header 清理和保留规则
4. chunked、trailers、Content-Length mismatch
5. 慢速 headers/body、取消、客户端提前断开
6. 内容编码：
   - gzip
   - deflate
   - brotli
   - zstd（依实际生态需求）
7. 解压 → 规则/脚本处理 → 重编码的完整路径
8. 压缩炸弹和解压后大小预算
9. charset 与二进制 Body 的稳定表示
10. malformed/边界输入 fuzz targets

### 可演进（E）

- 宽松语法透传模式
- 原始 header 字节级保留
- 非标准 HTTP 方法/状态行的高级兼容
- 可配置 parser strictness profile
- intentional malformed HTTP 生成
- request smuggling 防御/研究模式

### 验收标准

- 常见压缩 JSON 可查看、匹配、修改并正确返回
- 无修改场景不无谓解压/缓冲
- trailer 和 chunked 不因 Tap/Throttle 丢失

---

## 6. HTTP/2

### 必做（M1）

1. 明确并测试三段能力：
   - client → RelayCore
   - RelayCore → upstream
   - H2 ↔ H1 协议转换
2. stream 级 Flow ID 和 connection 归属
3. 并发 streams、reset、GOAWAY、取消（🟡 reset 有线路用例；GOAWAY 有独立变体，缺稳定线路复现）
4. flow control 与背压
5. header pseudo-fields 正确映射
6. gRPC 所需的 framing 基础不被破坏
7. H2 线路上的规则、脚本和 intercept 与 H1 语义一致
8. 覆盖真实浏览器/curl/hyper 客户端兼容测试

### 可演进（E）

- h2c
- Extended CONNECT / RFC 8441 WebSocket over H2
- priority 信息
- server push 观察
- 更精细的 stream queue timing
- H2 特定故障注入

### 验收标准

- HTTP/2 不只是“能成功请求”，而是多 stream、reset、规则修改均有 E2E
- H2 upstream 降级 H1 时 Flow 语义稳定

---

## 7. WebSocket 与 SSE

### 7.1 WebSocket

#### 必做（M1）

- 握手 request/response 修改真实生效
- text/binary/ping/pong/close 方向与生命周期正确
- message 修改、drop、inspect 有真实线路 E2E
- 活跃连接帧注入
- idle timeout、half-close、异常关闭
- 背压和 bounded message history
- ✅ **`permessage-deflate` 等常见扩展策略已明确：显式降级**（2026-10-11）。此前是**静默破坏**：
  客户端在握手里提议 `permessage-deflate`，该头被原样转发给上游，于是上游会接受它、
  客户端也会在 101 里看到它——**两端都以为扩展端到端协商成功，而隧道只是逐帧搬运字节**。
  这对本引擎尤其致命：帧会带 RSV1 且载荷是压缩的，而帧级检查正是这个代理存在的意义；
  又因为 `permessage-deflate` 默认**跨消息保留 LZ77 窗口**，把两个各自协商的上下文逐字节对接，
  可以产出两端都解不开的帧。
  现在 `Sec-WebSocket-Extensions` 在**两个方向**都被剥离（转发请求里 + 返回给客户端的 101 里），
  因此两端都不会被告知该扩展可用，双方都讲未压缩——这就是降级本身。
  **降级不静默**：Flow 打上 `ws-extensions-stripped` 标签，并计入
  `relay_core_proxy_ws_extensions_stripped_total`（与 §24.9 的 `body-encoding-dropped` 同一思路：
  一个悄悄不再压缩的客户端，应当能从捕获里查出来，而不是只能靠抓包）。
  **`Sec-WebSocket-Protocol` 不剥离**：子协议不改变分帧，原样转发才能让应用自己的协议继续工作。
  契约：`ws_extensions_test.rs` 三个用例（两个方向都剥离 / 未提议则不标签 /
  子协议照常透传），**已双向验证**：让剥离谓词恒为 false，第一个用例即以
  「the offer must not reach the upstream」失败。

#### 可演进（E）

- Socket.IO 语义解码
- subprotocol codec
- 帧级与消息级双视图
- 客户端/服务端 replay
- WebSocket 故障注入

### 7.2 SSE（**已从 Absent 落地为 Working**，2026-10-11）

> 此前引擎只把 SSE 当作**自己 API 的传输**，完全不识别被代理的 `text/event-stream`。
> 现在按 WHATWG event-stream 规则解析**流经代理的**事件流。解析器与被代理流量共用一份实现：
> `relay-core-api/src/sse_stream.rs`。**这与 `relay-core-api/src/sse.rs` 是两件事**——
> 后者是本引擎对客户端的 `/api/v1/events` 契约，前者是别人的事件流路过这里。

#### 必做（M1）—— 全部交付

- ✅ **识别 `text/event-stream`**：`TapBody::tap_event_stream()` 只在**响应方向**且对端声明的
  media type 恰好是 `text/event-stream`（允许带参数如 `; charset=utf-8`）时装配解析器；
  其他 content type 完全不走这条路径（契约：
  `a_body_that_is_not_an_event_stream_produces_no_events`）。
- ✅ **增量解析 `event` / `id` / `retry` / `data`**：`event`、`data`（多行以 `\n` 连接、派发时去掉末尾换行）、
  `id`（含 NUL 则整个忽略，不截断）、`retry`（必须全为数字）；`id`/`retry` 是**流状态**，
  会带在此后派发的每个事件上；未知字段忽略（这正是格式可演进的依据）。
- ✅ **跨 chunk 的 UTF-8 与行边界**：行分隔按**字节**做，只在整行完整后才解码，因此跨 chunk 的多字节字符
  不会被破坏；`\r\n` 算一个终止符，孤立 `\r` 也算一个；**结尾的 `\r` 必须等下一个字节或流结束才能定性**
  ——提前猜会多派发一个空事件或吞掉本该派发事件的那个空行（契约：
  `a_multi_byte_character_split_across_chunks_survives`、`a_crlf_split_across_chunks_is_one_terminator`、
  `a_trailing_cr_is_resolved_by_the_end_of_the_stream`）。
- ✅ **bounded buffer 与 dropped count**：单事件 payload 上限 1 MiB（**每事件**，不是每流，
  所以长流不受影响）；超限的事件**整条丢弃并计数**，绝不截断后当完整事件派发——
  截断的 payload 与短事件在消费侧无法区分。永不结束的行同样有上限并计入
  `unterminated_line`。指标：`relay_core_proxy_sse_streams_total` / `..._events_total` /
  `..._events_dropped_total` / `..._truncated_total`（四者有各自不同的含义，故分开计数）。
- ✅ **event-level 实时推送**：`FlowUpdate::SseEvent` → SSE 帧 `event: sse-event`
  （经 `sse.rs` 的同一编解码与 round-trip 锁定）+ Tauri `flow-sse-update` + MCP 资源更新 +
  CLI `[SSE]` 行。**关键契约是「流还在跑就推送」**：测试让上游在两条事件之间**阻塞**，
  只有第一条事件已上报后才放行，因此这不是靠 sleep 猜的时序断言
  （`a_proxied_event_stream_is_parsed_as_it_runs`，已双向验证：关掉 `.tap_event_stream()` 该测试必失败）。
- ✅ **流结束/断开的正确状态**：`finish()` 按规范**丢弃**没有收尾空行的末尾事件（客户端也没收到，
  报成事件就是编造），但记入 `truncated_at_end`：一条在事件中间被截断的流，正是排查断连时要看到的话。
  同时该事件为 `FlowEvent::MessageReceived` 提供了**第一个真实生产者**（§24.8）。

#### 可演进（E）

- ✅ **事件并入捕获**（2026-10-11）：解析出的 `SseEvent` 记录进 `HttpResponse.sse_events`
  （上限 500 条，超限打 `sse-events-capped` 标签），因此**事后打开一条已结束的事件流也能读到事件**；
  此前只有实时推送，事后是一张空面板，而空面板分不清「没发」与「没记录」。
  两条路的职责：实时推 `FlowUpdate::SseEvent`（流可能永不结束，等 body 就等于什么都看不到），
  记录供回看（由 `report_once` 送出的**累计前缀**在 runtime 侧用同一个解析器解析，只有一份实现）
- ✅ SSE event **按序回放**（2026-11-01）：`GET /api/v1/flows/{id}/events` 按记录顺序重放，支持 `Last-Event-ID` 续播；持久化即 `HttpResponse.sse_events`（上限 500）
- ✅ Web UI 详情面板展示事件（Messages 面板优先展示已记录事件，流打开时叠加实时推送）
- event 级规则和脚本
- 重连/Last-Event-ID 辅助分析
- SSE mock/replay server

---

## 8. TLS / PKI 策略层

### 必做（M0/M1）

1. ✅ **ClientHello/SNI 提取**（2026-10-28）：MITM 路径在 `TlsAcceptor::accept` 之后读
   `ServerConnection::server_name()`，写入每个隧道内 Flow 的 `NetworkInfo.sni`。
   **边界**：passthrough 路径不解析握手（那是该模式的定义），CONNECT 流只记录 authority。
2. ✅ **ALPN negotiation 记录**（2026-10-28）：`NetworkInfo.alpn` 记录协商结果（`h2` / `http/1.1`），
   与「hyper 解析出的请求版本」分开——前者是双方协商的事实，后者是实际说的话。
   `tls_version` 一并记录（`TLSv1.3` / `TLSv1.2`）。
3. ✅ **按 host/IP 决定 MITM / passthrough / drop**（2026-10-28）：`ProxyPolicy.tls`
   （决策 [`0012`](./decisions/0012-tls-passthrough-and-handshake-metadata.md)）。
   匹配 CONNECT authority，支持 `host`、`host:port`、`[ipv6]:port`、glob、IP、`cidr:`；
   `drop` > `passthrough` > `mitm`，空列表保持全量 MITM。
4. ✅ **ignore hosts / allow hosts 策略**（2026-10-28）：即 `passthrough_hosts` / `drop_hosts`。
   **边界**：匹配粒度是目标，不是客户端；按客户端/证书的决策仍在演进项。
5. ✅ **upstream 证书验证策略**（2026-10-30）：`ProxyPolicy.upstream_tls.verification`
   （决策 [`0013`](./decisions/0013-upstream-certificate-verification-policy.md)）：
   `native_roots`（默认）/ `custom_ca { path }`（**替换**而非叠加系统根）/ `insecure { reason }`
   （reason 必填、每次构建都 warn、API 始终可见）。
   策略先验证后入库，坏 bundle 不会造成「API 说 custom_ca、实际仍用旧信任」的分离；运行中变更会重建
   client + connector。**边界**：`custom_ca` 会替换信任库，HTTPS 父代理与目标必须同时在该 bundle 内；Web UI 已在 Settings → TLS 显示验证模式
   （insecure 时红色 `DISABLED` + 理由，无截图级验证）；**握手失败原因已记录为 `CloseReason::TlsError`**，**原始证书链与 connect/ssl 时间也已记录**（2026-10-30，仅新建直连）。
6. ✅ **动态叶证书**：DNS/IP SAN 已可用；**wildcard 与 IDN 已由握手用例锁定**（2026-11-01，`tls_leaf_test.rs`）。
7. ✅ **upstream 握手错误原因与原始证书链可观察**（2026-10-30）：
   `CloseReason::TlsError` 携带原因；`HttpResponse.upstream_certificates` 保存目标链（leaf first，base64 DER），
   Web UI 详情页现在可以展开每条证书查看 PEM。
   数据来自自建 TLS transport（`outbound_client.rs`），hyper 把连接元数据复制进 response extensions，
   因此不需要第二条连接或握手后探测。**边界**：只对**新建**直连生效；池化复用、父代理自身 TLS、
   passthrough 隧道不填（避免把旧握手算到本次请求）。
8. ✅ **TLS 握手超时与 timing**（2026-10-30）：TCP 连接与 TLS 握手分别计时，
   `ResponseTiming.connect_time_ms` / `ssl_time_ms` 在新建直连上真实可读，HAR 相应 phase 不再是 -1。
   **边界**：复用连接、h2c 明文出站与父代理握手不产生这两个值（未测量比假 0 诚实）。
9. ✅ **CA key 文件权限与加载失败策略**：`0600` 创建并修正旧文件，有断言测试（`tls/ca.rs`）。

### 可演进（E）

- ✅ **按 host 选择 mTLS client certificate**（2026-12-30）：`UpstreamTlsPolicy.client_certs`（精确/通配符 host + PEM 链/私钥），入库前同步校验并在 `TlsTransport` 按目标 host 选择 `ClientConfig`，已有 `WebPkiClientVerifier` 真实线路 E2E（`upstream_tls_policy_test.rs`）。
- JA3/JA4 等 TLS fingerprint metadata
- session resumption
- 证书 pinning 诊断
- TLS key log / Wireshark 协作
- STARTTLS/opportunistic TLS
- DTLS
- HSM/Keychain 托管 CA key

### 验收标准

- ✅ pinning/不兼容应用可以按策略 passthrough，而不是只能失败（决策 0012；
  线路契约 `tls_policy_test.rs`：客户端看到的叶子证书与上游证书逐字节相同，已双向验证）
- ✅ SNI/ALPN 在 Flow/Connection 中可用（MITM 路径；passthrough 路径按设计不解析握手）
- ✅ insecure 模式不会静默开启（2026-10-30）：只有显式 `insecure { reason }` 会关闭验证，
  reason 为空会被拒绝；没有「校验失败后自动降级」的路径；策略在入库前验证，坏 bundle 不会让报告与行为分离。
  **边界**：Web UI 的标记只是文本级验证（无截图靶场）；HTTPS 父代理仍固定 native roots。

---

## 9. 代理模式与 Capture Sources

### 必做（M1）

1. **Regular forward proxy**：继续作为默认稳定入口
2. **Transparent**：维持 Linux/macOS 可用性和平台矩阵
3. **Upstream**：HTTP/HTTPS、认证、bypass、fail-open/closed
4. **Reverse**：
   - HTTP/HTTPS 固定 upstream
   - 与 regular listener 并存
   - 多 listener 配置
   - preserve/rewrite host
   - 为 RelayCraft Share 和独立开发场景提供通用底座
5. CaptureSource/Listener 抽象不得绑定 HTTP parser
6. listener 级状态、错误、端口冲突和 shutdown 统一管理

### 可演进（E）

按长期价值顺序：

1. SOCKS5 CONNECT
2. Local Capture / 按 PID、进程名捕获
3. TUN interface
4. DNS listener
5. WireGuard capture
6. SOCKS5 UDP ASSOCIATE
7. 远程 capture agent

### 暂不投入（X）

- 同时实现所有模式
- 自研复杂 reverse routing 产品层
- 将 platform capture 细节写入 HTTP engine

### 验收标准

- 新 capture mode 只负责产出标准 Connection，不复制规则/脚本/协议处理链

---

## 10. 通用 TCP/UDP/DNS 与 L4 扩展

### 必做（M0 架构）

这里的“必做”是保留架构能力，而不是近期交付完整 L4 产品：

1. `CaptureSource` 不假设输入一定是 HTTP
2. protocol detection 可返回 HTTP/TLS/Raw/Unknown
3. `Layer::Tcp/Udp/Custom` 保持可扩展
4. Interceptor 生命周期可在不破坏现有 API 的情况下增加 TCP/UDP/DNS hooks
5. Connection/Message 模型不依赖 HTTP 字段
6. metrics、audit、storage 对非 HTTP Flow 不崩溃

### 可演进（E）

- Generic TCP relay
- TLS sniff + raw TLS passthrough/MITM
- TCP message segmentation 策略
- UDP session/datagram hooks
- DNS UDP/TCP proxy
- DNS mock/override/block
- DoT/DoH/DoQ 识别
- MQTT/Redis/PostgreSQL 等协议 codec
- DTLS metadata/MITM

### 验收标准

- 当前不实现完整 L4，也不会因 Flow/API/Interceptor 设计锁死未来扩展路径

---

## 11. Rules / Scripts / Manual Intercepts

### 必做（M0/M1）

1. 三者共用统一 hook 和 mutation contract
2. Rule compile 阶段验证：
   - stage/filter/action 合法性
   - regex/glob 编译
   - action 是否真实受支持
3. 规则执行结果结构化：
   - matched
   - skipped + reason
   - failed + reason
   - mutated fields
   - terminated
4. Rule 和 Script 修改结果在线路层语义一致
5. Inspect body ownership、超时和恢复行为明确
6. Script 资源边界：
   - execution timeout
   - body read budget
   - env allowlist
   - fetch allowlist
   - shared state hard/soft limit
7. 热更新失败时保留上一份可用脚本
8. 所有错误可由 adapter/UI/MCP 读取，不要求查日志

### 可演进（E）

- TCP/UDP/DNS/TLS hooks
- 第三方模块生态
- async streaming transform
- 规则调用脚本 helper
- 自定义 commands/options
- 多脚本 dependency graph
- deterministic script replay
- WASM interceptor backend

### 验收标准

- 对同一修改，Rule 与 Script 产生相同线路结果
- 不支持的 Action 在加载时失败，而不是运行时无声 no-op

---

## 12. Fault Injection 与流量模拟

### 必做（M1）

- 固定延迟
- 带宽限制
- request/response drop
- mock response
- redirect/map local/map remote
- HTTP status/header/body 修改
- rate limit
- 所有能力有真实线路测试和可观测 trace

### 可演进（E）

- jitter 和延迟分布
- 概率丢包
- TCP reset/half-close
- 截断 Body
- slow headers/slow body
- DNS failure/delay
- TLS handshake failure
- malformed HTTP/WebSocket frame
- 按连接/用户/host 的状态化故障模型
- 可复现 seed

---

## 13. Recording / Body Storage / Replay / HAR

### 必做（M0/M1）

1. Flow metadata 与 Body 生命周期分离
2. 为未来 `BodyRef`/blob handle 预留兼容模型
3. bounded in-memory Flow 与 message history
4. SQLite schema migration 机制
5. retention/size policy，不允许无限增长
6. HAR 1.2 核心字段准确：
   - request/response
   - headers/cookies/query
   - redirectURL
   - body encoding
   - timing 的未知值不伪造
7. client request replay
8. replay 请求需要明确是否再次被捕获、是否应用规则

### 可演进（E）

- 小 Body inline、较大 Body 压缩、超大 Body 文件/blob 分层
- server-side response replay
- session/workspace 概念
- `.relay` 原生归档格式
- HAR/session 流式导入导出
- replay concurrency/timing reproduction
- event journal 重建 Flow
- remote/object storage backend

### 验收标准

- 长时间运行不会因 Body/WS history/SQLite 无界增长失控
- HAR 中没有用固定 0 冒充实际 timing

---

## 14. Content Codec / Semantic Inspector

### 必做（M1）

- raw/text/hex/base64 稳定表示
- JSON/XML/form/multipart 基础解析
- Content-Encoding 解压和重编码
- MIME、charset、文件名 metadata
- codec 失败不影响原始流量透传
- codec 和 renderer 分离：core 输出语义，UI/TUI/MCP 自行展示

### 可演进（E）

按价值逐步增加：

1. SSE
2. gRPC framing
3. Protobuf descriptor-aware decode/re-encode
4. ✅ GraphQL（2026-12-29）
5. ✅ MessagePack/CBOR（2026-12-30，零依赖有界深度/条目解码器）
6. ✅ Socket.IO（2026-12-30，Engine.IO v3/v4 + Socket.IO v4/v5 WebSocket 帧解码）
7. MQTT
8. 图片/音视频/压缩包 metadata
9. 用户自定义 codec
10. 可编辑 content view 与 re-encode

### 验收标准

- 新 codec 不需要修改 HTTP proxy 主循环
- codec 异常、超时或大输入有预算保护

---

## 15. Observability / Reliability / Performance

### 必做（M0/M1）

1. ✅ 修复并可信化 benchmark harness（已完成，待补 baseline）：
   - 验证 target/proxy 进程和端口 ✅
   - 支持 `CARGO_TARGET_DIR` ✅
   - 验证响应成功率 ✅
   - 失败时不生成有效报告 ✅
   - ✅ 额外修复：就绪探测不带 `--fail`（502 曾判为 ready）、端口被占用时不中止
     （曾导致外部监听者冒充代理被压测）、无法读取的 RSS 记为 0MB 反而 PASS、
     `--strict` 在 release 模式不可达、`commit-baseline.sh` 不读状态字段
   - ✅ 额外修复：Python 上游饱和于 ~2.7k req/s（低于 10k DoD），导致所有吞吐数字实际
     测量的是上游。已替换为 `benchmarks/rust_echo_server.rs`（直连 ~104k req/s）。
     实测参考（M4 Max / 100 连接 / 1KB）：直连上游 ~104k req/s，经 RelayCore ~43k req/s，
     P99 ~10.3ms，成功率 100%
2. ✅ 已建立 0.10.0 可信 baseline（`benchmarks/results/baseline_v0.10.0.{json,md}`）：
   cold start 144.2ms、idle 内存 52.0MB、S1 吞吐 47,678.8 ±578.3 req/s、P99 1.17ms、
   成功率 100%；方差从旧基线的 ~40% 降至 ~1.2%。复现命令：
   `CONNECTIONS=25 ./benchmarks/bench_minimal.sh release --version 0.10.0 --runs 5 --warmup-runs 2 --duration 20`
3. 🟡 **mitmproxy differential fixtures 已建立**：
   `relay-core-lib/tests/mitmproxy_differential.rs` 用**同一上游 + 同一改写**分别经 RelayCore 与
   mitmproxy 代理，比较**客户端可观测结果**（status、`content-encoding`、`content-length` 与
   body 是否自洽、按声明编码解码后的 body），而不是 QPS。含一条基线场景（无改写，
   确认 harness 本身可信）。mitmproxy 不在 PATH 时**跳过并打印原因**（而非静默通过），
   CI 上可用 `REQUIRE_MITMPROXY=1` 强制要求。仍有待扩展：TLS/H2/WebSocket 场景。
4. 关键协议和 Action E2E
5. backpressure、channel full、subscriber lagged 可观测
6. 取消、超时、shutdown 不泄漏 task/connection
7. 2h soak，核心场景定期运行
8. 🟡 **parser/codec/rule 模糊与对抗测试已建立**（确定性、随常规测试运行，无需 nightly）：
   - `content_encoding::adversarial_tests`（6 项）：在每个长度截断合法帧、伪造魔数、
     堆叠编码（`gzip, br`）、畸形编码名（含空/逗号/unicode）、**解压炸弹**（64 MiB 展开必须被拒
     且原样透传，已双向验证）、任意字节重编码必须不 panic 且**只在真正应用编码时才声明**。
   - `loader::adversarial_tests`（5 项）：灾难性回溯正则、深度嵌套 `Not`/组合过滤器、
     全阶段 × 全过滤器形状、畸形 CIDR、畸形 transform 模式——不变量是**永远返回判定且不 panic**。
   - ⬜ 仍缺：`cargo-fuzz` 长期模糊（需 nightly 与独立目标）、soak 长稳测试。
9. metrics 区分：
   - connections
   - HTTP flows
   - streams/messages
   - bytes
   - dropped events
   - body degraded
   - rule/script errors
   - TLS/upstream errors
10. CI Linux quality gate 保持阻塞；macOS/Windows 至少有周期性真实验证

### 可演进（E）

- 24h/7d soak
- TSan/loom/model checking
- OpenTelemetry spans
- eBPF/OS-level process/network metrics
- 固定专用机器性能门禁
- flamegraph/perf regression bot
- chaos testing
- large-scale distributed load generation

### 验收标准

- 性能报告首先可信，其次才比较数值
- Stable 能力均有失败路径和资源释放验证

---

## 16. Security / Privacy

### 必做（M1）

- CA private key 权限和错误处理
- API 默认 loopback
- 非 loopback 暴露需要显式鉴权/确认
- proxy listener 远程暴露策略明确
- upstream credentials、API token 不进入日志和 Flow
- redaction 在 HTTP/Tauri/MCP/导出路径一致
- MapLocal 路径 sandbox
- script env/fetch allowlist
- Body、headers、URL 的大小和数量限制
- 依赖漏洞检查和锁文件更新流程

### 可演进（E）

- listener 端 proxy authentication
- 多租户隔离
- per-client policy
- mTLS API/control plane
- encrypted local body store
- CA key Keychain/HSM 托管
- SBOM、二进制签名和 provenance

---

## 17. Adapters 与 RelayCraft 对齐

### 必做（M0/M1）

1. Core/runtime 能力先通过窄 service traits 暴露
2. HTTP/Tauri/MCP/CLI 不各自实现不同业务语义
3. API 变更优先只做加法，破坏性变更需要版本化
4. 每个底层里程碑跑 RelayCraft 核心 contract fixtures
5. RelayCraft 特有字段由 adapter/extension metadata 承担
6. `.ai/archived/relaycraft-integration/056-relaycraft-mitmproxy-migration-checklist.md` 保持为接入清单，不反向主导 engine 数据模型
7. 在 core 模型稳定后再生成 OpenAPI/codegen，避免冻结临时模型

### 可演进（E）

- RelayCraft 双引擎灰度
- 完整 OpenAPI + TS/Swift codegen
- 兼容 `/_relay/*` 的迁移 adapter
- 跨版本 capability negotiation
- 远程 RelayCore host
- 第三方宿主 SDK

### 验收标准

- Core 数据面修复不要求 RelayCraft 大规模重写
- RelayCraft 接入需求不会把 UI-specific 概念下沉到 transport engine

---

## 18. MCP / AI-Native 能力

### 必做（M1）

- MCP 使用稳定 service traits，不直接复制业务逻辑
- flow/rule/intercept/audit 输出类型化
- Body 默认限量、脱敏、按需读取
- mutation 有 actor、来源和审计记录
- Agent 写操作具备明确错误和幂等语义
- 能解释规则命中、跳过和失败原因

### 可演进（E）

- 语义 codec 直接向 Agent 暴露 gRPC/Protobuf/GraphQL 结构
- before/after mutation diff
- 自动重放验证
- 临时规则事务和自动清理
- 流量聚类、异常检测和因果分析
- trace/Flow/日志联合诊断
- Agent 可订阅的高层语义事件

### 已交付：守护进程控制面（decision 0007）

MCP/CLI 不再"连接即拉起引擎"，而是由**全局单例守护进程**独占引擎与代理生命周期：

- `relay start / stop / restart / status / shutdown` 是一等命令，代理启停幂等且有明确错误。
- `@relay-core/mcp` 默认只做 stdio → daemon 的**协议桥**，不持有引擎；工具语义只有一份实现。
- MCP 工具补齐 `proxy_status` / `proxy_start` / `proxy_stop`；无代理且无历史时返回结构化
  `proxy_not_running`，而不是会被误读为"没有流量"的空列表。
- 工具契约 v2：全部工具返回 `structuredContent` + 同形状文本回退，写操作带 `ok`，
  全部工具带只读/破坏性/幂等注解，稳定形状处声明 `outputSchema`。
- 代理**默认不会自动关闭**；`--idle-timeout` 才启用超时关闭。
- `relay run` 收敛为**前台守护进程**（不再是第二份引擎），legacy :8081 控制面删除。
- 端口、MCP 开关、空闲超时等进 `$RELAY_DATA_DIR/config.toml`（flag > env > config > 默认）。

详见 [`decisions/0007-daemon-control-plane.md`](./decisions/0007-daemon-control-plane.md)。

### 原则

AI/MCP 是 RelayCore 的差异化 adapter，但不能替代底层协议正确性。先保证结构化事实可信，再增加自动分析。

---

## 19. 分阶段路线

> 以下时间仅表示建议的投入顺序和滚动窗口，不是版本 deadline。每个阶段以退出条件为准；未完成的必做项顺延，不为追赶日期并行铺开大量新协议。

> **2026-12-30 重新评估**：Phase A 退出条件已全部关闭（含 `BodyObservation::Off` 零拷贝与 serde 默认对齐，并修复 `BodyObservation::Full` 下未 poll `TapBody` drop 覆盖已录响应体的竞态）；
> Phase B 的 L7 基线核心全部完成（H2/WS/SSE/SNI/ALPN/TLS 策略 + **按 host 出站 mTLS 客户端证书** + **HTTP/HTTPS 入站 Reverse 模式与多监听共存**，决策 0015，含 AutoCa/CustomPem 与 HTTP/MCP/CLI/WebUI 全栈控制面），
> 剩余透明捕获三平台内核级 E2E；
> Phase C 已交付：gRPC framing + `.proto` 读时解码、rule trace、codec registry、HAR 共享信封、MCP 幂等键、
> **读时语义内容检查器**（GraphQL/JSON/MessagePack/CBOR/XML/form/multipart/gRPC/Socket.IO/hex，零热路径开销，HTTP/MCP/WebUI 三端贯通）、
> **规则干跑 before/after mutation diff**（HTTP/MCP/WebUI TraceView）、**带 TTL 自动回滚的临时规则事务**（HTTP/MCP/WebUI RulesView）、
> **Server-side Response Replay**（HTTP/MCP/CLI/WebUI + 线路 E2E）、**HAR 1.2 导入全栈闭环**（HTTP/MCP/CLI/WebUI）、**Lazy Body SQLite 存储分表（`SCHEMA_VERSION = 3`）**、**可复现 seed 抖动/概率故障/截断响应体注入**、**MCP 流量聚类诊断 `analyze_traffic`**（MCP 34 个工具）与 **`GET /api/v1/openapi.json` OpenAPI 3.1 规范端点**；Phase D 未启动。
> 高改造项（TUN/SOCKS/DNS、HTTP/3）维持延后，理由见 §24.11。

### Phase A — 近期架构关口（0–8 周）

目标：公开 L7 能力在线路层真实闭环。

- Mutation Pipeline
- BodyPlan
- Rule/Script/Intercept 统一语义
- Stable Action 真实线路矩阵
- Content-Length/Transfer-Encoding/Content-Encoding 正确性
- connection/stream/message 关系字段
- typed event 基础
- benchmark harness 修复
- 当前版本可信 baseline

**明确不扩张**：暂不同时新增 DNS/SOCKS/TUN/WireGuard/HTTP3 MITM。

### Phase B — L7 基线完善（2–6 个月滚动推进）

目标：成为可信的现代 HTTP 调试/修改引擎。

- HTTP/1 边界
- gzip/br/deflate
- HTTP/2 stream 语义
- WebSocket 修改、注入、关闭、压缩策略
- SSE 一等事件
- SNI/ALPN
- TLS passthrough/ignore hosts
- upstream TLS 策略
- Reverse mode
- 长时间稳定性和存储治理

### Phase C — 现代 L7 能力（6–12 个月持续演进）

目标：在 mitmproxy 基础覆盖之上形成结构化和自动化优势。

- client/server replay 完善
- ~~codec registry~~ ✅ 2026-11-10（`ContentCodec` trait + 注册表，0014）
- gRPC/Protobuf
- GraphQL/MessagePack/Socket.IO
- 更完整 fault injection
- event journal/lazy body
- OpenTelemetry 与 mutation explainability
- RelayCraft 深度接入和 MCP 能力统一

### Phase D — L4 与捕获模式演进（12–24 个月或按需求触发）

目标：保持 L7-first，同时扩展通用网络入口和非 HTTP 流量能力。

- Generic TCP/TLS
- UDP datagram hooks
- DNS
- SOCKS5
- Local Capture/TUN
- WireGuard
- QUIC metadata
- 依据生态成熟度评估 HTTP/3 MITM

---

## 20. 未来几个月的明确范围

### 必须完成或持续推进

1. 线路级 Mutation 语义闭环
2. Body-stage 规则/脚本真实生效
3. Stable Action E2E matrix
4. HTTP framing + content encoding
5. connection/stream/message 兼容模型
6. HTTP/2、WebSocket、SSE 主流 L7 能力
7. SNI/ALPN + TLS passthrough 基础策略
8. Reverse mode
9. benchmark、differential、fuzz、soak 的可信反馈
10. 存储增长和资源释放边界
11. RelayCraft contract 持续回归，但不以全量迁移阻塞 core

### 只做设计或扩展点，不承诺完整交付

- Generic TCP/TLS
- UDP message-level interception
- DNS
- SOCKS5
- Local Capture/TUN
- WireGuard
- gRPC/Protobuf 完整可编辑视图
- server replay 高级匹配
- OpenTelemetry 全链路

### 暂不投入

- 完整 HTTP/3 MITM
- DTLS MITM
- 覆盖所有 mitmproxy addon hooks
- 通用任意协议自动解析
- 为追求功能数量而增加未接线 API 枚举

---

## 21. 决策准则

新增能力进入排期前，依次回答：

1. 它是否修复已宣称能力的错误线路语义？若是，优先级最高。
2. 它是否避免未来 breaking data model / interceptor redesign？若是，进入 M0。
3. 它是否属于主流 L7 调试场景？若是，进入 M1 候选。
4. 它是否只对单一 adapter/UI 有价值？若是，优先留在 adapter。
5. 它是否需要新的 L4 capture/protocol stack？若是，默认进入 E。
6. 是否有真实用户场景、fixture 和验收方式？没有则不进入 Stable 路线。
7. 是否能在不复制处理链的前提下复用现有 CaptureSource/Interceptor/Service？不能则先解决架构。

---

## 22. Definition of Done

一项 engine 能力只有同时满足以下条件，才能标记 Stable：

- 有明确的数据面语义
- 有真实线路 E2E
- 有失败路径测试
- 有大小/时间/并发预算
- 有结构化错误和可观测指标
- Flow 记录与线路事实一致
- HTTP/Tauri/MCP 至少能通过共享 service 获取结果
- 文档没有超出真实实现进行宣传
- `./scripts/ci-check.sh` 通过
- 性能和资源消耗没有无法解释的显著回退

---

## 23. 最终方向

RelayCore 不需要在短期成为“支持所有协议和捕获模式”的庞大网络平台。

它首先需要成为：

> 一个数据面语义可靠、流式处理正确、HTTP/HTTPS/HTTP2/WebSocket/SSE 能力完整、规则和脚本真正在线路上生效、可嵌入且可持续演进的现代 L7 代理引擎。

在此基础上，通过稳定的 Connection/Stream/Message、CaptureSource、ProtocolLayer 和 Interceptor 扩展点，逐步演进到 Generic TCP/UDP/DNS、SOCKS、TUN、WireGuard 和 QUIC，而不要求现在一次实现。

RelayCraft 的接入应成为这套底座成熟度的证明，而不是底座设计的唯一驱动力。

---

## 24. 已知失真项（代码审计结论）

> 本节记录「已公开/已实现于代码，但与线路行为不符」的能力。这些项在修复并通过 §22 之前
> **不得标记 Stable**，也不应在 README / API schema / 文档中作为可用能力宣传。
>
> 审计基线：`eb4c4a5`（v0.10.0）。每条均附 file:line，随修复逐条移除。

### 24.1 规则动作已接受但未作用于线路（非 Tauri 宿主）

> **部分修复（A5a，2026-09-12）**：HTTP 响应方向已收敛到「Flow 为单一事实来源」——
> `handle_http_request` 现通过 `build_client_response_head` 从 Flow 重建客户端响应头与状态码
> （`proxy/http_utils.rs`），同时 body 仍保持上游流式传输。以下动作因此恢复生效并有
> wire-level 断言：`Add/Update/DeleteResponseHeader`、`SetResponseStatus`。
>
> 仍开放的项见下方表格。

| Action | 状态 | 说明 | 位置 |
|---|---|---|---|
| `Add/Update/DeleteResponseHeader` | ✅ 已修复 | 由 Flow 重建响应头 | `proxy/http_utils.rs` `build_client_response_head` |
| `SetResponseStatus` | ✅ 已修复 | 由 Flow 重建状态码 | 同上；线路用例 `wire_matrix_response_status_mutation_reaches_client` |
| `SetResponseBody` / `TransformResponseBody` | ✅ 已修复 | 响应 body 替换后由 Flow 提供字节并重建 framing（`content-length` 重算，丢弃 `transfer-encoding`/`content-encoding`），与请求方向对称 | `proxy/http_utils.rs` `build_response_body_from_flow` / `reframe_response_headers_for_replaced_body`；`proxy/http.rs` |
| `SetRequestBody` / `TransformRequestBody` | ✅ 已修复 | 检测到 Flow 持有替换体时改由 Flow 提供 body 并重建 framing（`content-length` 重算，丢弃 `transfer-encoding`/`content-encoding`）；未被替换的 body 仍保持流式 | `proxy/http_utils.rs` `build_request_body_from_flow` / `reframe_request_headers_for_replaced_body` |
| `SetTtl` | ⬜ 未实现 | 自带告警日志，属有意未实现 | `proxy/server.rs:238-247` |
| `MockWebSocketMessage` | ✅ 已修复 | mock 产生的帧即该阶段刚压入的消息，现直接替换（此前被通用终止路径转成 Drop） | `runtime/src/interceptors/rule.rs` |
| WebSocket 握手响应头 | ✅ 已修复 | WS 路径现调用 `on_response_headers` 并记录 `flow.handshake_response`，101 由 Flow 构造；同时补齐了此前缺失的握手响应可观测性 | `proxy/websocket.rs` |
| `MapRemote`（WebSocket 握手） | ✅ 已修复 | 转发目标改由 Flow 的 `handshake_request.url` 决定；此前取自原始请求元数据，改写被忽略 | `proxy/websocket.rs` |
| `ForwardPort` 的 `target_host` | ✅ 已修复 | 主机名现被解析（IP 字面量直接用，主机名解析，失败回退原 IP，无可解析目标则保持不变而非拨 `0.0.0.0`） | `proxy/server.rs` `resolve_forward_port_target` |

Tauri 宿主经 `TauriInterceptor` → `ModifiedResponse` 使多数项生效（`tauri/src/interceptor.rs:123-128`），
但其代价见 24.4。

### 24.2 Body-stage 规则在非 Tauri 宿主无法匹配 —— ✅ 已修复

**历史问题**：`RuleInterceptor::on_request`/`on_response` 在 body 被 poll 之前执行 body 阶段
引擎，而 body 过滤器读取 `flow.layer.*.body`，该字段此刻恒为 `None`；TapBody 抓取到的 body
写入的是 FlowStore actor 中的**另一个 Flow 实例**，活 Flow 永远不可见。

**请求方向已修复**：`RuleInterceptor::on_request` 现在先用 `BodyPlan` 决策，仅当 body 阶段规则
**确实需要 body**（`RuleEngine::stage_consumes_body`：存在 `ResponseBody`/`WebSocketMessage`
过滤器，或存在 body 改写动作）时才在预算内物化并写入 Flow，然后执行阶段；否则保持流式。
超预算时打 `rule_skipped:body_truncated` 标签而**不**让规则在前缀上匹配。
契约由 `wire_matrix_body_stage_rule_matches_on_the_body` 在真实线路上锁定。

**响应方向已修复**：响应 body 阶段在 header 时刻执行，而 body 此时尚未读取，因此规则
interceptor 在**请求阶段**就把「需要响应 body」及预算写入 `Flow.meta`
（`stage_guard::request_response_body`）；代理据此在 header 投影**之后**、header 阶段**之前**
按预算保留响应 body 并写入 Flow；未声明需求时响应保持流式。
契约由 `wire_matrix_response_body_rule_matches_on_the_body` 锁定（同时断言 body 未被消费仍送达客户端）。

**顺序陷阱（已记录）**：`update_flow_with_response_headers` 会整体替换 `HttpResponse`，
因此保留必须发生在其**之后**，否则刚记录的 body 会被丢弃。

### 24.3 响应构造器 framing 不安全 —— ✅ 已修复（本节此前为过期描述）

**历史问题**：`mock_to_response` 是唯一的 Flow→线路响应构造器，但它原样复制全部 header
（含残留的 `Content-Length` / `Transfer-Encoding` / `Content-Encoding`），且 `Bytes::from(b.content)`
不按 `b.encoding` 解码，而 `BodySource::Base64` 确凿写入 `encoding: "base64"`
（`rule/engine/actions/utils.rs:19-23`）⇒ 二进制 mock 会发出 base64 文本。hyper 1.10.1 对调用方
给出的 `Content-Length` 直接采信，release 下产生错帧。

**现状（已核对代码）**：`mock_to_response` 已改为委托 `build_response_from_flow_response`
（`proxy/http_utils.rs:430-441`），该函数会
（a）**丢弃** `content-length` / `transfer-encoding` / `connection`，
（b）仅当 body 仍是原编码时才保留 `content-encoding`，
（c）经 `body_data_to_bytes` 对 `base64` 实际**解码**（`http_utils.rs:377-428`）。
因此本节描述的两个问题都已不存在；此前本节未被标记，属于**反向失真**（文档比现实更差）。

### 24.4 重复执行与重复头部（Tauri 宿主）—— ✅ 已修复

**历史问题**：`runtime/src/lib.rs:1325-1336` 无条件加入 `RuleInterceptor`，Tauri 于
`tauri/src/commands/system.rs:208` 追加 `TauriInterceptor`，而 `CompositeInterceptor`
不对 `ModifiedRequest` 短路（`intercept/types.rs:186-212`）⇒ 每条规则执行两次；
`AddRequestHeader` 无条件 append（`actions/http.rs:146-152`）导致重复头部真实到达上游，
`Delay` 双重睡眠、`RateLimit` 双重计数。

**修复方式**：引入 `relay-core-lib/src/rule/stage_guard.rs` —— 首个执行该 stage 的
interceptor 在 `Flow.meta`（`#[serde(skip)]`，不进任何线路格式与存储）记录标记，
后续成员的规则执行跳过，但**各自宿主特有的职责（如 Tauri 的 body 缓冲、UI 事件）仍然执行**。
`RuleInterceptor` 记录标记，`TauriInterceptor` 依据标记跳过。
契约由 `wire_matrix_stage_guard_applies_mutation_once_per_chain` 在真实线路上锁定。

### 24.5 手工 Intercept「带修改恢复」在宿主间结果相反 —— ✅ 已修复

**历史问题**：`ModifiedRequest`/`ModifiedResponse` 落入 `_ => Drop` ⇒ body 阶段手工放行并修改
返回 **403**；同一 API 在 Tauri 正常。且 `apply_flow_modification` 对**任何** request 阶段都返回
`ModifiedRequest`（`modification.rs:47`），所以这不是边角情况——**每次**在 body 阶段带修改恢复
都会被拒。

**修复方式**：显式处理每种结果，与 Tauri 语义对齐：
- `ModifiedRequest` → 把编辑写回 Flow（并用 `reframe_request_headers_for_replaced_body` 重建 framing），
  复用与 `SetRequestBody` 相同的路径，使两者不会对 framing 产生分歧；
- `ModifiedResponse` → 在请求阶段视为 mock 回复；在响应阶段按修改后的响应构造；
- `Continue` → 原样继续。
契约由 `resuming_a_request_body_intercept_with_an_edit_applies_it` 锁定，
已双向验证：恢复旧的 catch-all 时该测试报 `got Drop`。

### 24.6 校验与结构化结果缺失

- ✅ **非法模式已改为加载期拒绝**：新增 `rule/engine/loader.rs`。此前非法 regex/glob/CIDR 被
  编译成**永不匹配**的哨兵（`compiler.rs:52-57`），规则被接受、显示为启用、然后**静默不生效**——
  这是最难从外部诊断的一类问题。现在 `validate_rule` 在**入库前**校验模式与阶段，
  `set_rules_from` 拒绝并把**全部**问题一次性返回（避免改一个报一个的往返）。
  校验区分**阻断性错误**（模式非法、阶段不匹配）与**警告**（规则无动作）：
  后者不阻断（「先建规则再配动作」是正常流程），但会记 warning 并可审计，
  使「已启用但什么都不做」可诊断。11 个单测 + 2 个验收测试，拒绝路径已双向验证。
- 🟡 **部分修复**：
  - ✅ **规则动作失败现在会被记录**：`executor.rs` 在产生 `RuleOutcome::Failed` 处直接 `warn`
    （此前只写进被丢弃的 trace）；`RuleInterceptor` 在每个阶段后汇总并逐条上报失败。
  - ✅ **错误指标已有生产者**：新增 `RuleService::report_rule_exec_error`，
    `relay_core_rule_exec_errors_total` 不再是恒为 0 的假健康指标（含 2 个单测）。
  - ✅ **跳过现在被显式记录**：body 超过检查预算时，依赖 body 的规则**不再**对截断前缀做匹配
    （会得到错误答案），而是被跳过并**逐条记录原因**（含预算字节数），同时计入错误指标。
    新增 `RuleEngine::rules_for_stage` 以列出某阶段将被执行的规则。
    「我的 body 规则为什么没生效」因此可回答。3 个单测覆盖。
  - ✅ **逐规则执行事件已对外暴露**（2026-10-28）：新增 `FlowEvent::RuleEvaluated`
    （`flow_id`、`direction`、`rule_id`、`stage`、`matched`、`duration_us`、`outcome`），
    由 `RuleInterceptor::publish_stage_events` 在每个阶段之后逐条发布——**包括未匹配与跳过**，
    因此「我的规则为什么没生效」不再只能靠内部日志。消费者：SSE `event: flow-event` 与 Web UI Trace。
    为此 executor 新增 `RuleOutcome::NotMatched`：**未匹配的规则此前根本不进 trace**，只有匹配的才记录，
    于是「trace 里没有这条规则」与「规则不存在」无法区分。
    Web UI Trace 把 `rule_evaluated` 归约为「rule X matched/did not match at Stage（failed/skipped/…）」。
    唯一的例外是 `NotMatched`：它不追加括号说明，因为「did not match」已经把话说完了。
    契约：`a_rule_that_does_not_match_is_still_traced`（executor）、
    `every_evaluated_rule_reaches_the_event_stream`（runtime）、
    `a_stage_that_matches_nothing_reports_only_the_evaluation`（真实事件通道，断言「只有评估、没有变更」）、
    `every_flow_event_round_trips_through_its_frame`、`flowEvents.test.ts` 2 个用例。
  - ✅ **按 flow 查询已有入口**（2026-10-30）：运行时保留有界的逐规则评估
    （`RuleTraceStore`：最多 256 个 flow × 每个 100 条，旧事件先丢），MCP 工具 `get_flow_rule_trace`、资源 `flows://{id}/trace` 与 **Web UI Trace 页的 Rule evaluations 段**返回 `{flow_id, events, truncated, note}`。它回答「当时为什么没匹配」，
    且明确说明「仅本进程、未持久化」。
  - 🟡 `RuleTrace`（`api/rule.rs`）作为**聚合容器**仍无构造点：其价值已被逐条 `RuleEvaluated`
    事件与 `RuleTraceSnapshot` 取代，保留类型是为了不破坏已导出的 API；不要再复制一条事件通道。

### 24.7 模型与时间语义失真

- ✅ **`Flow.end_time` 已修复**：HTTP 路径在**每个终止点**（成功、错误、丢弃、超时、
  mock、熔断等共 14 处）设置 `end_time`，因此 `FlowSummary.duration_ms` 不再恒为 `null`，
  且**失败**的交换同样可算时长（此前失败请求的持续时间无从得知）。
  契约由 `wire_matrix_completed_flow_records_its_end_time` 与
  `wire_matrix_failed_flow_records_its_end_time` 锁定，两条均已双向验证。
- ✅ **WebSocket 会话结束已可观测**：`handle_websocket_tunnel` 此前**任何出口都不发 Flow**——
  `WebSocketLayer.closed` 恒为 `false`、`end_time` 恒为 `None`，因此 UI 会把**已结束**的会话
  一直显示为进行中，长度也无从计算；HTTP 路径则在全部 14 个终止点都记录了两者。
  现 4 个出口（正常关闭、帧发送失败、协议错误、空闲超时）统一走 `report_websocket_end`。
  另外 **WS 握手失败**（上游拒绝升级 / 超时）此前**连 Flow 都不发**，交换在最需要被看到的
  场景下完全不可见；现记录 `handshake_response.status`（502/504）、`closed` 与 `end_time` 后再发出。
  契约由 `wire_matrix_ws_session_end_reaches_consumers` 与
  `wire_matrix_failed_ws_handshake_is_recorded` 锁定（真实 WS 客户端 + 真实上游），均已双向验证。
- ✅ **关闭/错误原因已类型化**（§4-3）：`Flow.close_reason: Option<CloseReason>`（可加字段，
  `None` 表示**未记录**而非「已完成」——把未记录当成成功正是此前错误与成功无法区分的原因）。
  在此之前关闭原因**只是自由字符串 tag**，且文档提到的 `"error"` tag **没有任何生产者**。
  映射（14 处 HTTP 终止点 + 4 处 WS 出口 + UDP 会话关闭）：
  | 终局 | `CloseReason` |
  |---|---|
  | 正常完成 / 规则 mock / 本地 map | `Completed` |
  | 规则或策略丢弃（请求头、请求体、响应头、响应体） | `PolicyDrop { detail }` |
  | 熔断开路拒绝 | `PolicyDrop { detail: "circuit breaker open for upstream" }` |
  | 上游连接失败、WS 上游握手被拒 | `UpstreamClosed` |
  | 上游超时 / WS 空闲超时 / WS 握手超时 | `Timeout { kind: "total" \| "websocket_idle" \| "handshake" }` |
  | WS 帧发送失败或被重置 | `Reset` |
  | WS 帧解析错误 | `ParserError { detail }` |
  | WS 中**客户端先关闭** / **上游先关闭** | `ClientClosed` / `UpstreamClosed` |
  | UDP 空闲关闭 | `Completed` |
  契约由 `wire_matrix_a_finished_exchange_reports_its_close_reason_once`（**恰好一次**）、
  `wire_matrix_dropped_exchange_is_not_reported_as_completed`、
  `wire_matrix_failed_flow_records_its_end_time` 与 3 个 serde 兼容测试锁定，均已双向验证。
- ✅ `ResponseTiming.connect_time_ms` / `ssl_time_ms` 已有赋值点（2026-10-30，新建直连；HAR 同步可读）；
  复用连接与父代理握手保持 `None`。
- ✅ **`NetworkInfo.sni` / `tls_version` / `alpn` 已有写入方**（2026-10-28，决策 0012）：
  `serve_tls_tunnel` 在握手后从 `ServerConnection` 读取并写入隧道内的每个 Flow；
  已由 `tls_is_intercepted_by_default` 在线路上断言（SNI `localhost`、ALPN `http/1.1`、版本 `TLSv1.x`）。
  **边界**：脚本 `onConnect` 的 `ConnectionInfo.tls_sni` 仍为 `None`——它在 TLS 之前构造，
  属于 §8 的客户端级决策，不在本次范围内。
- ✅ **出站 TLS 失败现在映射到 `CloseReason::TlsError`**（2026-10-30）：`map_hyper_error` 沿 source
  chain 识别 `rustls::Error`（并以证书错误文本兜底），Flow 的 `http.error` 与 `close_reason` 都带原因。
  契约：`a_self_signed_target_is_rejected_under_the_default_policy`（真实 TLS 上游 + 默认策略）与
  `a_tls_failure_keeps_its_reason_in_the_close_reason`。
  **边界**：入站 MITM 握手失败发生在 Flow 建立之前，仍没有可承载原因的 Flow；该终局尚未映射到它。

### 24.8 事件与存储

- ✅ **SSE 帧契约已统一**：新增 `relay-core-api/src/sse.rs`，`event` 名、payload 形状与**编解码双向**
  集中一处。此前适配器用 `serde_json::json!` 各自拼 payload，CLI 自己 `match` 事件名，两端无任何约束：
  - `event: http-body` 文档承诺「HTTP body received on a flow」，实际只写 `{"flow_id": ...}` ——
    **direction 与 body 都被丢弃**，UI 无法从流里显示 body；
  - `event: body-budget-exceeded` 同样丢 direction，「哪个方向超预算」无从得知；
  - `event: ws-message` 写的是 `{flow_id, message}`，而 CLI 按 tagged `FlowUpdate` 反序列化，
    **永远解析失败**（实测 `None`）；
  - 序列化失败时写空 `data:`，而 SSE 客户端会**静默忽略**空 data —— 与「没有流量」无法区分。
  现有：HTTP 适配器只渲染被交付的帧（无第二处可写错），CLI 只经同一模块解码，
  `every_update_round_trips_through_its_frame` 覆盖全部变体防止再次漂移。
  双向验证：还原解码器 → `ws-message frame should decode, got None`；还原写入器 → 帧字面为
  `data: {"flow_id":"flow-1"}`。SSE 断言读取的是**渲染后的线上文本**（经真实路由 + 真实 SSE 序列化）。
- ✅ **Web UI 已消费 `flow-event`**（2026-10-11）：`webui/src/lib/flowEvents.ts` 是唯一读取该 payload
  形状的地方；它把每个变体归约为一句人话（`MutationApplied` → 「rule:x changed a, b」），
  未知变体返回 `null` 被丢弃。store 由此得到「哪些 flow 正在等 Breakpoint」与每 flow 有界的事件列表，
  列表行显示 `PAUSED` 徽标、Trace 页显示 Lifecycle 段落。此前该事件只在引擎侧产生，界面侧无人消费。
- ✅ **类型化事件已接线**（§4-4/§4-5，决策见 [`decisions/0003`](./decisions/0003-typed-events-alongside-flow-snapshots.md)）：
  `FlowEvent` 此前**只有类型和单测**，无生产者、无消费者，因此 §4-4 并不成立。现新增独立广播通道
  （`FlowEventHub` / `FlowEventSink`），并在**拥有结构化取值处**产生事件：
  - `InterceptPaused` / `InterceptResolved`（`await_user_inspect`，含超时路径）——
    文档承诺的 `event: intercept` **从未有代码发出**，暂停甚至**没有审计事件**（只有「已解决」），
    因此 UI 只能轮询、MCP agent 完全无信号；
  - `MutationApplied`：每个**被应用**的规则一条，字段名由 `actions::mutated_fields` 从动作推导；
    `match` 穷尽 ⇒ 新增 `Action` 不补映射即**编译失败**；控制类动作（`Drop`/`Tag`/`Delay`/…）声明空集，
    失败或未匹配的动作**一条都不发**。
  消费者：SSE `event: flow-event`（与 `event: flow` **并存**，§4-5 只做加法）、Tauri `flow-event`、
  MCP 对 `proxy://status` 的通知（暂停/恢复会移动 `intercepts_pending`）。
  双向验证：把 mutation 发布点改为空操作 → `a matching rule must publish a mutation event: Empty`。
- ✅ **`Completed` / `Errored` 已有生产者**：代理在终止点把 `CloseReason` 记进 Flow
  （见 §24.7），runtime 的 flow pump 读**被声明的**原因并发出对应的终局事件
  （`services::terminal_event`）。之所以不是「由快照 diff 推断」：原因是**生产者写下的事实**，
  不是从字段是否被填充猜出来的——按 `end_time.is_some()` 推断会把每一次上游失败与策略丢弃
  都报成成功。契约由一个**真实起代理**的集成测试锁定
  （`a_flow_that_recorded_its_ending_publishes_a_terminal_event`）。
- ✅ **事件模型已补齐（§4-4 的全部 10 个变体都有生产者）**（2026-10-12；`RuleEvaluated` 2026-10-28）：
  - `MessageReceived` ← 被代理 SSE 流解析出的每个事件（§7.2）；
  - `Started` / `HeadersReceived` ← **代理声明的阶段**：新增 `FlowUpdate::Stage`，
    在**请求头解析完成处**（`handle_http_request`、WS 握手、CONNECT）声明 `Started` + `RequestHeaders`，
    在**响应头确立处**声明 `ResponseHeaders`；runtime 只做翻译。
  - `BodyChunk` ← `FlowUpdate::HttpBody`（这**就是**「有界 body 片段可用」的声明），
    其 `observed_bytes` 与 `truncated` 都来自**观察者**：`truncated` 是 `HttpBody` 上的新增字段
    （`BodyData` 只带传输大小，下游无法区分「完整的 4 KiB」与「4 MiB 的前 4 KiB」，
    所以不许猜）。**空 body 不发事件**：否则每个无 body 的请求都会在生命周期里多一个 0 字节 chunk。
  - 契约：`an_exchange_declares_its_stages_and_its_body`（真实代理 + 真实事件订阅），
    **已双向验证**：把 `declare_stage` 改成空操作后，该测试即以
    「one exchange must declare that it started exactly once」失败（只剩 `Completed` 与 `BodyChunk`）。
  - **为什么不是快照 diff**：本节此前的要求是「在代理的握手/帧路径上新增生产者」，
    实现严格照此办理——runtime 的每一次映射都对应代理的一次**声明**，没有一处是从字段是否被填充推出来的。它们需要在代理的握手/帧路径上新增生产者；
  由快照 diff 合成正是本模型要消除的推断，因此**明确不做**。
- ✅ **迁移机制已建立**：`Store` 现使用 `PRAGMA user_version` + `SCHEMA_VERSION` + 有序
  `apply_migration`。此前所有语句都是 `IF NOT EXISTS`，老库**永远升不上去**且没有任何版本记录；
  现在落后版本会**前滚**，更新版本会**被拒绝**（而非静默改造），连接时应用
  `journal_mode=WAL` 与 `busy_timeout=5000`。4 个测试覆盖：全新库版本、幂等、无版本库前滚、
  未来版本拒绝；已双向验证。
- ✅ **保留策略已建立**：`RetentionPolicy { max_flows, max_age_secs, max_audit_events }`
  + `Store::prune`（返回 `PrunedCounts`）。存储层的 `unbounded()` 仍表示不裁剪；
  产品默认是 5000 条且 7 天（决策 [`0008`](./decisions/0008-bounded-flow-retention.md)）。
  flows 与 summaries 按同一排序键裁剪以免两表漂移；audit 默认不设界（合规记录不应被流量历史
  挤掉）。
- ✅ **已接入 runtime**：`CoreState` 启动即套用产品默认并启动后台裁剪任务
  （30s 后首次、之后每 300s 一次）；`prune_now()` 供测试与运维手动触发。
  显式无界策略才让 `prune_now` 为空操作。`clear_captured_flows` / MCP `clear_flows`
  立即清掉流量与摘要，不动规则和审计。
  测试覆盖：显式无界不删、按数量保留最新、按时间只删过期、audit 独立界、
  经 runtime 落盘后被真实裁剪、默认有界时新鲜流量仍保留、清空捕获不碰审计。
- ✅ **落盘前脱敏已修复**：`FlowStoreActor` 持有与 `CoreState` **共享**的 `RedactionPolicy`
  （`update_policy_from` 同步更新），`persist_flow` 在序列化**之前**对 Flow 与 Summary 脱敏。
  此前脱敏只存在于输出路径，因此开启策略后**磁盘上仍是原始 headers/URL/body**——
  文件里正是 API 正在隐藏的那些秘密。契约由直接读取数据库文件的测试锁定
  （绕过所有输出路径脱敏），已双向验证。
- ✅ **历史数据可追溯脱敏**：`CoreState::redact_stored_history` + `Store::redact_existing_flows`
  / `redact_existing_flow_summaries`。此前开启脱敏只影响**新写入**，因此之前落盘的秘密会
  **永久留在磁盘上**；现在可按需对既有历史重写（分页读取，避免把整库读进内存，
  且不改动 `created_at`/索引时间戳）。策略关闭时为空操作。2 个测试覆盖：
  开启后重写历史（已双向验证）、关闭时不动任何行。

### 24.9 协议与压缩

- ✅ **明文 h2c 已支持**（2026-09-13）：明文监听改为**按连接前言自动识别 H1/H2**
  （`server.rs`，`auto::Builder` + `serve_connection_with_upgrades`），因此
  **h2c（prior-knowledge）现在可被抓取并转发**。H1 客户端行为不变（自动识别只在前言匹配时选 H2）。
  这是**差异化的能力**：mitmproxy 不支持 h2c。契约由 `wire_matrix_h2c_ingress_is_captured_and_forwarded`
  锁定（h2c 客户端 + 真实上游 + 规则改写 + Flow 记录 `HTTP/2.0`），已双向验证：
  退回 H1-only 监听 → `broken pipe`；退回「无条件传播入站版本」→ `502`。
  独立客户端复核：`curl --http2-prior-knowledge`（nghttp2 1.68.1）经此路径返回 `HTTP/2 200`。
- ✅ **顺带修掉一个由此暴露的真实缺陷**：转发请求此前**无条件**带上入站版本，于是 h2c 入站会让
  hyper 拒绝发送（`Connection is HTTP/1, but request requires HTTP/2` → 502）。现在
  **只传播 HTTP/1.x**；H2 入站的协议由上游连接（URL/ALPN）决定，不由客户端决定。
- ✅ **CONNECT 隧道内的 h2c 已支持**（2026-09-13）：隧道此前**无条件做 TLS 终止**，因此
  「CONNECT 之后讲 HTTP/2 前言」的客户端握手失败、完全抓不到——而这正是**配了 `HTTP_PROXY`
  的 gRPC 客户端针对明文目标的行为**。现在隧道先读取客户端**前几个字节**再决定协议
  （TLS ClientHello / HTTP/2 前言 / 明文 HTTP/1.x），三条路径共用一个 H1+H2 服务配置。
  已读的字节**会按原样交回**给接手的一方（TLS 路径同样如此，因为 ClientHello 已被部分消耗）。
  顺带修好：**明文 HTTP/1.x 走 CONNECT** 此前同样不可用；明文隧道的 Flow 现在如实记录
  `http://` 与 `tls = false`（此前会谎报 `https` + TLS）。
  契约由 `wire_matrix_h2c_inside_a_connect_tunnel_is_captured` 锁定（`CONNECT → h2c → 规则改写 →
  Flow 的 URL/版本/tls`），已双向验证（强制走 TLS 分支 → 测试失败）。
  独立客户端复核：`curl --proxytunnel --http2-prior-knowledge -x <proxy> http://<target>/` → `HTTP/2 200`；
  `--proxytunnel` 的 HTTP/1.1 对照 → 200/1.1；TLS 路径（`https://example.com`）→ 200，无回归。
- ✅ **明文 h2c 出站腿已补齐**（2026-09-13）：此前 `DirectConnector` 用 hyper 的 legacy client，
  它对 `http://` 目标只讲 **HTTP/1.1**，因此真正的明文 gRPC 服务（只讲 H2）**不可达**（实测 502）。
  现在按请求特征选择 h2c（`te: trailers` 或 `content-type: application/grpc*`，且目标是明文），
  按 authority 缓存 `http2::SendRequest`（多路复用、连接关闭即丢弃）。
  **回退**：h2c **没有协议协商**，乐观握手对 H1 服务器也会成功，失败只在 `send_request` 时暴露
  ——那时 body 已发送、无法重放。因此在新建连接后给一个 **100ms 观察窗**：若连接在此期间失败
  即判定上游不讲 h2c，改用 H1 重试（此时请求仍完好）。代价是**每个新连接一次**，不是每请求。
  契约：`wire_matrix_h2c_upstream_is_reachable`（h2c-only 上游 + trailer 端到端）与
  `wire_matrix_grpc_shaped_request_falls_back_to_http1`，均已双向验证（关闭选择器 → 502）。
- ✅ **HTTP trailers 已记录**（2026-09-13）：`HttpResponse.trailers` + `FlowUpdate::ResponseTrailers`
  （SSE 帧 `response-trailers`，含 round-trip 测试）。此前 trailers **能透传但从不记录**——
  客户端能看到 `grpc-status`，而 API/MCP 的捕获**看不到**，即「知道发生过一次调用，不知道是否成功」。
  实现要点：trailers 在 body 之后到达，因此不能进原始快照，走**增量更新**；`TapBody` 在
  `ServerToClient` 方向上发出该更新。
  脱敏同样覆盖（`grpc-message` 是服务端自由文本，可按敏感名屏蔽）。
  契约：`wire_matrix_h2c_upstream_is_reachable` 现在同时断言**转发到客户端**与**记录进 Flow**，
  以及 `tap.rs` 的单测（既报 body 也报 trailers）。已双向验证。
- ✅ **请求方向 trailers 也已记录**（2026-10-30）：`HttpRequest.trailers`（可加字段）+
  `FlowUpdate::RequestTrailers`（SSE 帧 `request-trailers`）。`TapBody` 现在按方向选择更新类型，
  不再只处理响应方向；`SetRequestTrailers` 写入 request 而非 response，脱敏同 headers。
  此前它们被**转发后丢弃**，捕获无法回答客户端到底发了什么。
  契约：`request_trailers_are_recorded_on_the_flow`（真实 chunked 上传经代理）、
  `request_trailers_are_stored_on_the_request`（写入正确的方向）、
  `test_tap_body_records_request_trailers` 与 SSE round-trip。
- ✅ **gRPC 消息级 framing 已端到端落地**（2026-09-16；本节此前为 🟡，且其「根因」结论是**错的**）。
  解析层：`relay-core-api/src/grpc.rs`（5 字节前缀 → `{index, length, compressed}` + `unparsed_bytes`；
  单条/多条/空体/二进制/截断报错/尾部残字节，7 个单测；`application/grpc-web` **有意排除**——它复用
  framing 但状态在 body 内编码的 trailer 里）；`BodyData.grpc` 可加字段；
  `process_body_with_framing` 在两条物化路径接线（2 个单测）。
  捕获侧：`TapBody` 此前只在 `Poll::Ready(None)` 上报，而 hyper 在 `is_end_stream()` 为真时不再 poll
  ⇒ 定长 body（HTTP/1 常见）与未知长度的 h2 流都可能**完全不进捕获**。现改为**三个完成信号**
  （`Ready(None)`、`size_hint()` 归零、`Drop`），且回调里只做 O(1) 的「移动 + 交接」，base64 与
  framing 交给 runtime（原始字节走内部通道，**公开 SSE 契约不变**）。契约
  `wire_matrix_grpc_body_is_captured_as_messages`（h2c 上的 gRPC 交换**两个方向**都捕获到 framing），
  已双向验证。**该能力因此可以宣称。**
  ⚠️ **更正**：本节原先记录的「在 `is_end_stream()` 里上报会取前缀缓冲的锁，导致
  `test_h1_concurrent_connections` 无限挂起 ⇒ 该位置必须是纯查询、正确修法尚未设计」**已被证伪**。
  真因是 `protocol_tests` 的辅助函数给 `handle_http_request` 一个**容量 10 且从不读取**的通道，
  而该处用阻塞发送；基线刚好没填满十格，于是**任何多一条更新的正确实现**都会顶满它并挂住。
  「丢唤醒」也是误读：阻塞在满通道上的 `await` 与空闲在 `kevent` 在栈上长得一样。
  四次错误结论与两条教训的完整记录见
  [`design-tap-body-completion.md`](./design-tap-body-completion.md) §6bis。
- ✅ 请求方向的 trailers 已记录（2026-10-30）。✅ 出站 RST_STREAM 现记录为 `CloseReason::Reset`
  （2026-10-30，`h2_reset_test.rs`）；✅ GOAWAY 现在是独立的 `CloseReason::GoAway`，
  但**只在 hyper 把 h2 GOAWAY 作为错误上报时**成立——实测 h2 服务端 abrupt close 时客户端只看到
  broken pipe，仍归 `UpstreamClosed`（这是传输层事实，不是没分类）；⬜ 仍缺：取消的细分、
  `:authority` 与 CONNECT 目标不一致的诊断。
- ✅ **入站 HTTP version 已传播**：`build_forward_request` 现调用
  `.version(parse_http_version(&current_req.version))`，转发请求的元数据反映真实入站协议
  （此前恒为 builder 默认的 HTTP/1.1）。新增 `parse_http_version` 解析 `Flow` 中
  `format!("{:?}")` 形式的版本串（含 `HTTP/2.0`、`HTTP/3.0` 等）与未知值回退，3 个单测 +
  1 个 wire 测试（以 HTTP/1.0 请求代理，转发请求行必须为 `HTTP/1.0`），已双向验证。
  说明：TLS 上的实际线协议仍由 ALPN 决定，此项修正的是请求自身的元数据与可诊断性
- ✅ **响应版本已回传**：`build_client_response_head` 现用 `parse_http_version(&http.request.version)`
  设定响应版本，即**响应讲客户端所讲的版本**，而非继承上游版本。此前 HTTP/1.0 客户端可能收到
  HTTP/1.1 响应（framing 与 keep-alive 语义不同），H2 客户端的响应元数据也会误述。
  契约由 `wire_matrix_response_version_matches_the_client_not_the_upstream` 锁定
  （H1.0 上游 + H1.1 客户端），已双向验证；H2 端到端测试（`test_https_mitm_h2`）仍通过。
- ✅ **已修复（A7）**：新增 `proxy/content_encoding.rs`，支持 **gzip / deflate / br / zstd** ——
  与 mitmproxy 12.2.3 的编解码覆盖**完全对齐**。规则看到的是明文；重写后按原编码**重新编码**，
  `Content-Encoding` 与所发字节始终一致，`content-length` 随之重算。
  未知编码与堆叠编码（如 `gzip, br`）**从不猜测**：不重写则原样透传，重写则丢弃该头并发明文
  （header 与 body 仍一致），并打 `body-encoding-dropped` 标签使降级可见。
  解码统一设 **16 MiB 上限**以抵御压缩炸弹。
  测试使用 `zstd`/`brotli` CLI 生成的**真实帧 fixture**（`relay-core-lib/tests/fixtures/`），
  避免「用同一库产出再喂回同一库」这种会掩盖格式误解的自证；并有 wire 级测试逐一验证
  gzip / br / zstd 改写后客户端按声明编码解码得到替换内容。
  契约由 `wire_matrix_gzip_response_rewrite_stays_decodable` 锁定（客户端按声明的编码解码必须得到替换内容），
  已双向验证：不重新编码时该测试必失败。
- ✅ **匹配路径已修复**：`record_decoded_body_on_flow` 在记录 body 时先按 `Content-Encoding`
  解码，因此 body 过滤器在 gzip/br/zstd 响应上匹配的是**明文**而非压缩字节
  （此前会静默永不命中）。未修改的 body 仍原样透传，客户端收到的字节不变。
  契约由 `wire_matrix_body_filter_verdict_is_matched_not_missed_on_gzip` 锁定，
  已双向验证：关闭解码记录时该测试必失败。
- ✅ **请求方向的 `Content-Encoding` 现已对称支持解压与重编码（2026-12-30）**：规则阶段已通过
  `record_decoded_body_on_flow` 按 `gzip`/`deflate`/`br`/`zstd`（含栈式编码）解码请求体用于匹配；
  在 `proxy/http.rs` 与 `proxy/http_utils.rs` 转发路径上，被规则/脚本替换后的请求体复用了与响应方向
  对称的 `encode_after_rewrite` 重编码并保留正确的 `Content-Encoding` 与重算后的 `Content-Length`；
  遇到未知编码时自动降级发送明文、丢弃 `Content-Encoding` 并打 `body-encoding-dropped` 标签。
  契约由 `wire_matrix_compressed_request_rewrite_re_encodes_and_drops_unknown` 在真实线路上双向锁定。
- 📊 **mitmproxy 12.2.3 实测对标**见 [`mitmproxy-policy-benchmark.md`](./mitmproxy-policy-benchmark.md)：
  mitmproxy 支持 gzip/deflate/**br**/**zstd** 且读写自动重编码（header 与字节始终一致）；
  但其**默认全量缓冲** body，流式与可读性互斥。RelayCore 的默认流式 + 有界前缀观察是更优取舍，
  而 **br/zstd 能力缺口是真实差距**，应按该文档 §3.3 补齐

### 24.10 验证体系基线

- **v0.19.0 release baseline — 明文 HTTP/1.1（2026-12-31，3 warmup + 5 rounds × 30s，25 connections，1KB）**：
  **35,807.4 req/s / P99 1.16ms / cold start 52.6ms / idle RSS 6.4MB / 100% success**，全部 DoD PASS。
  基线文件：`benchmarks/results/baseline_v0.19.0.{json,md}`。
- **v0.18.0 release baseline — 明文 HTTP/1.1（2026-12-30，3 warmup + 5 rounds × 30s，25 connections，1KB）**：
  **38,082.8 req/s / P99 0.88ms / cold start 54.4ms / idle RSS 6.0MB / 100% success**，全部 DoD PASS。
  基线文件：`benchmarks/results/baseline_v0.18.0.{json,md}`。
- **v0.18.0 release baseline — TLS 1.3 MITM + H2 ALPN（2026-12-30，3 warmup + 5 rounds × 30s，25 connections，1KB，Rust TLS 上游 + `--upstream-ca` 完整 X.509 校验）**：
  **45,598.6 req/s / P99 0.75ms / cold start 80.2ms / idle RSS 7.0MB / 100% success**，全部 DoD PASS（由 `relay-core-lib/examples/bench_tls_echo.rs` + `./benchmarks/bench_minimal.sh release --tls` 复现，不再受 Python 上游 ~2.7k req/s 上限影响）。
  基线文件：`benchmarks/results/baseline_tls_v0.18.0.{json,md}`。
- **v0.15.0 release baseline（2026-11-01，5 rounds × 30s，25 connections，1KB）**：
  **33,007.8 req/s / P99 1.51ms / cold start 146ms / idle RSS 58.2MB / 100% success**，全部 DoD PASS。
  基线文件：`benchmarks/results/baseline_v0.15.0.{json,md}`。
  旧的 `release_v0.15.0_20261015_190830` 报告（5,791 req/s / P99 26.3ms / cold 854ms）与本次实测相差约 6 倍，
  **已不可引用**；它记录的是 v0.14.0 的代码，却标了 0.15.0。
- **出站 transport A/B（2026-11-01，quick 模式，25 连接、1KB、10s）**：
  旧 hyper-rustls 连接器 **38,869 req/s / P99 1.19ms / RSS 60MB**；
  新 `TlsTransport` **39,480 与 39,754 req/s / P99 1.03 与 0.95ms / RSS 60MB**（无回退）。
  TLS MITM 路径的正式 release 基准已于 2026-12-30 补齐（见上方 `baseline_tls_v0.18.0`）。
- **实测测试计数（2026-12-30，`v0.18.0` + Wave 1–3）**：
  `cargo test --workspace` 为 **1,100 passed / 0 failed / 0 ignored**（61 个测试套件；Linux CI 上另有 5 个 `linux_tproxy` cmsg 解析用例），
  Web UI 侧 `vitest run` 为 **126 passed / 0 failed**（19 个测试文件；含 `openapi.generated.test.ts` 与浏览器截图靶场 `scripts/ui-fixtures.sh` 验证）；
  `relay-core-lib/tests/` 含 `wire_matrix.rs`、`reverse_proxy_test.rs`（7 个，含 HTTPS 入站 TLS）、`upstream_tls_policy_test.rs`（8 个，含 mTLS `WebPkiClientVerifier`）、`tls_policy_test.rs`、`flow_relationships.rs`、`sse_stream_test.rs`、`ws_extensions_test.rs`、`request_trailers_test.rs`、`h2_reset_test.rs`、`tls_leaf_test.rs` 等 socket 级 E2E，**0 个 `#[ignore]`**。
  数字只在下一次实测时更新——**不要用估算值替换它**。
- **「不存在字节级断言」已不成立**：`wire_matrix.rs` 现在录制并断言上游 socket 实际收到的
  head/body，以及客户端在解码后实际收到的字节（gzip/br/zstd 三条重写用例）。
- ✅ **UDP E2E 现在在 Linux 上也跑**（2026-10-13）：此前整文件被 `#![cfg(not(target_os = "linux"))]` 门控，
  ⇒ **在唯一的阻塞门禁平台上一个用例都不跑**。根因是 `UdpProxy::run` 在 Linux 上**无条件**启用 TPROXY，
  且为每个会话无条件创建透明 socket 对（需要 `IP_TRANSPARENT`/`CAP_NET_ADMIN`），
  于是连「带显式 `remote_addr` 的**普通** UDP 转发」也要特权。
  现在：`run` 只在**目的地来自内核时**（透明模式）进入 TPROXY 路径，
  `get_or_create_session(src, dst, transparent)` 只在透明模式创建透明 socket 对，
  普通转发走的是原来只在非 Linux 平台上编译的那条实现 —— 它**本来就不需要特权**。
  门控已移除，两个用例在 macOS 与 Linux 上都跑（本地已验证；Linux 侧由 `quality` job 验证）。
- ✅ **依赖审计已接入 CI**（2026-09-13）：新增 `deny.toml` 与 `audit` job，licences/bans 为**阻塞门禁**
  （实测通过），advisories 先作为追踪项。首次运行即暴露存量漏洞，其中最严重的是
  **`rustls-webpki 0.101.7` 的 3 条证书校验漏洞**与 **`h2 0.4.15` 的 DoS**——两者都在本引擎的
  威胁模型内。清单见 [`engine-capability-status.md`](./engine-capability-status.md) §2.5；
  收敛方式由 [`decisions/0004`](./decisions/0004-dependency-advisories-owned-by-dependabot.md) 裁定：
  **交 Dependabot 自动管理**，不人工逐条 `ignore`。因此在接入 Dependabot 前，
  **advisories 不阻塞发布**，且「CI 绿」不代表无已知漏洞。
- ✅ **差分套件现在会真的失败**：新增 `differential` job（安装 mitmproxy + `REQUIRE_MITMPROXY=1`）。
  在此之前没有任何 workflow 设置该变量，3 个 fixture 在 CI 上恒为 `ok` 且什么都没比较。
- ✅ **coverage 阈值已设**（2026-10-11）：`--fail-under-lines 75`，取自首次真实测量（78.95% 行），
  并加 `set -o pipefail`——否则管道状态是 `tee` 的，阈值失败会被报成通过。
- ✅ **soak 已接入 CI**（2026-10-12，决策 [`0011`](./decisions/0011-soak-and-fuzz-ci-promise.md)）：
  `.github/workflows/soak.yml` 每周日跑 20 分钟，**判据是脚本自己的 verdict**（panic 或 RSS 增长 > 50% 即 FAIL）。
  接线时发现它在未接线期间**已漂移到测错对象**：上游是饱和于 ~2.7k req/s 的 Python echo server，
  代理从未进入持续负载。现已改用与性能 harness 相同的 Rust 上游，并在报告里写明上游是谁。
- ⬜ **fuzz 明确不承诺**（同决策）：`cargo-fuzz` 需要 nightly + 独立 fuzz 目标 + 语料库，
  而当前对已知对抗面的保证是**确定性用例**（`content_encoding.rs` 6 个、`rule/engine/loader.rs` 5 个）。
  这一条从「未做」改为「不承诺」，以免被读成「已 fuzz 过」。
- ⬜ CI 仍无 fuzz、macOS/Windows 仅构建不测试。
  （**本行此前还写着「没有任何 workflow 设置 `REQUIRE_MITMPROXY`，也不安装 mitmproxy ⇒ 差分恒为 ok」——
  该陈述已被上方同节的 `differential` job 条目推翻，属实现追赶文档后的残留，2026-10-11 删除。**）
- **HTTP/2 线路用例已不止一处**（本节此前写「**无任何线路用例**」，与 §24.9 自相矛盾，已更正）：
  `wire_matrix_h2c_ingress_is_captured_and_forwarded`（明文 h2c 入站）、
  `wire_matrix_h2c_inside_a_connect_tunnel_is_captured`（CONNECT 隧道内 h2c）、
  `wire_matrix_h2c_upstream_is_reachable`（h2c-only 上游 + trailer 端到端）、
  `test_https_mitm_h2`（TLS 后两并发 stream + 规则改写 + 版本）。
  **已补**：出站 RST_STREAM → `Reset` 的线路用例；GOAWAY 有独立变体但缺稳定线路复现（hyper 只报 broken pipe）；**仍缺**：取消的语义断言。
- 透明捕获三个平台 provider（`linux_tproxy.rs` / `macos_pf.rs` / `windows.rs`）**各有 0 个测试**，
  测试全部基于 mock ⇒ 「Linux/macOS 可用」目前没有平台级证据
- ✅ **MCP 资源订阅已实现**（本节此前写「不可订阅却在推送」，已过期）：
  `relay-core-probe/src/server.rs` 现声明 `resources.subscribe` 并提供 `subscribe`/`unsubscribe`，
  且有一条测试断言「被推送的 URI 就是可订阅的 URI」。
  （决策与实现见提交 `d4b3689 feat(probe): make MCP subscriptions real, and stop serving credentials by default`。）

**载荷生成器上限（重要）**

- 默认 `CONNECTIONS=100` 在 20s 持续压测下会**耗尽客户端临时端口**
  （oha 报 `Can't assign requested address (os error 49)` 数万次），成功率塌陷到 0–30%。
  这是**压测客户端**的限制，不是代理回归。harness 现已识别该特征并把该轮标记为
  `INVALID` 而非 `FAIL`，避免产生假回归信号。
- ⚠️ **归因已作废**（2026-10-11 更正）：此前记「根因是代理响应携带 `Connection: close`，使 oha 无法复用
  连接」。**该归因不成立**——新增线路用例
  `wire_matrix_client_connection_is_reused_for_a_second_request` 在同一客户端连接上连续发两个请求并都成功
  （上游未声明 close 时），代理是**忠实转发上游的关闭语义**；当年症状来自当时的默认 Python 上游
  （`echo_server.py` 未设 `protocol_version`，即 HTTP/1.0，每次响应即关）。同一更正已写入
  [`engine-capability-status.md`](./engine-capability-status.md) §2.5，此处是补记。
  当前 baseline 仍以 `CONNECTIONS=25` 采集，但**理由改为「代理在该并发下的容量上限 + 熔断放大」**
  （见 [`decisions/0005`](./decisions/0005-circuit-breaker-defaults.md)）。

**已知的待办与代价（A5b）**

- Tauri 宿主对**每个**携带 body 的请求都会 `collect()` 完整 body（`tauri/src/interceptor.rs:65,147`，
  且不受 `rule_body_inspect_budget` 限制），因此该宿主下 body 恒为缓冲态；A5b 之后会再发生一次
  「Flow → 线路」的物化。功能正确（非预算超限路径下字节等价），但属重复开销。
  根治需要在 A6（BodyPlan）中统一 body 计划，而不是各处自行缓冲。
- 未来在 `Flow.meta` 中引入「body 显式替换」标记，可让未被替换的 body 免于该次物化。

**A6 BodyPlan / 类型化事件（进行中）**

- ✅ 新增 `relay-core-api/src/body_plan.rs`：`BodyPlan { PassThrough, Capture{limit}, Buffer{limit} }`
  与纯决策函数 `decide(BodyPlanInputs)`，含单测（无消费者→PassThrough；仅观察→Capture 保持流式；
  任一改写方→Buffer；budget=0→不缓冲）。
- ✅ 新增 `relay-core-lib/src/proxy/body_plan.rs`：`PrefixBuffer` 保留有界前缀且**不改变线路字节**，
  超预算明确标记 `truncated`（供 body 规则拒绝对前缀做匹配），并有单测覆盖「超限仍完整转发」
  与「读到上限即停」。
- ✅ `TapBody` 改为委托 `buffer_prefix`，消除重复实现，原有测试全部通过。
- ✅ `relay-core-api/src/event.rs` 不再是空文件：补 `FlowEvent`（9 个阶段化变体）与 `CloseReason`
  枚举（对应 §4-3/§4-4 的缺口），含序列化单测。
- ✅ `RuleEngine::stage_consumes_body`：区分「body 阶段规则只是改元数据」与「真的需要 body」，
  避免为前者付出缓冲代价；含 3 个单测。
- ✅ `buffer_body_within_budget`：决策发生在转发之前的场景用物化（按帧读取、到预算即停），
  与 `buffer_prefix`（观察场景，仅保留流过的字节）职责分离。
- ✅ `RuleInterceptor::on_request` 已接线 BodyPlan，请求方向 body 阶段规则可匹配（§24.2 请求侧关闭）。
- ✅ 响应方向接线完成（§24.2 关闭）：请求阶段声明意图 → 代理在 header 投影后按预算保留 → header 阶段匹配。
- ✅ **body 观察策略已显式化**：`ProxyPolicy::body_observation`
  （`off` / `prefixed` / `full`）。观察是产品决策，不再从「有没有 body 阶段规则」推断——
  桌面 UI 要显示 body，无界面运行不需要，推断会静默改变用户能看到什么。
  默认 `off`：保留流式，且计划层有回归测试锁定「无消费者 → 零拷贝」。
- ✅ **已决策并对齐 mitmproxy**：桌面宿主声明 `BodyObservation::Full`（详见
  [`decisions/0002`](./decisions/0002-body-observation-policy.md)），因为 mitmproxy 默认即
  **完整缓冲** body；引擎默认保持 `Off` 以免无谓缓冲。桌面宿主现依据代理已保留的 body
  **跳过自身重复缓冲**，「body 规则看到的」与「UI 看到的」成为同一来源。

**修复进度（2026-09-12）**

- ✅ harness 可信化：就绪探测带 `--fail`、进程与端口预检、oha 成功率 DoD、
  RSS 不可测即失败、报告闸门、`CARGO_TARGET_DIR` 支持、`commit-baseline.sh` 拒绝非 PASS 报告
- ✅ 上游性能上限解除：`benchmarks/rust_echo_server.rs` 取代饱和于 ~2.7k req/s 的 Python
  实现，harness 现可测量代理本身（实测 ~43k req/s / P99 10.3ms / 100% 成功率）
- ✅ wire-level 矩阵（`relay-core-lib/tests/wire_matrix.rs`）：**6 个用例全部通过，无 `#[ignore]`
  占位**（基线往返、请求头、请求 body、响应头、响应状态、链式单次应用、WS 握手响应头）
- ✅ **0.15.0 baseline 已产出**（见 §15-2）
- ✅ A5a HTTP 响应方向收敛（§24.1 响应头/状态已修复）
- ✅ A5b 请求 body 替换生效并重建 framing（§24.1 `SetRequestBody` 已修复）
- ✅ A5c WS 握手响应收敛并补齐 `on_response_headers`（§24.1 WS 握手项已修复）
- ✅ A1 双执行已修复（§24.4，stage_guard）
- ✅ §24.1 响应 body 替换已修复（`SetResponseBody`/`TransformResponseBody`）
- ✅ §24.1 `MockWebSocketMessage` 已修复（帧替换而非丢弃）
- ✅ §24.1 `MapRemote`(WS) 已修复（目标由 Flow 决定）
- ✅ §24.1 `ForwardPort` host 已修复（此前 host 被丢弃，仅 port 生效）
- ✅ §24.1 `MapRemote`(WS) 已修复
- ✅ §24.1 `ForwardPort` 的 `target_host` 已修复
- ✅ §24.7 WS 会话结束与握手失败现已可观测（此前 `closed`/`end_time` 恒缺失、失败握手无 Flow）
- ✅ §24.8 SSE 帧契约已统一（`relay-core-api/src/sse.rs`，编解码双向同源 + round-trip 锁定）
- ✅ §24.8 类型化事件已接线（intercept 暂停/恢复、规则改动归因；决策见 `decisions/0003`）
- ✅ §24.7 `Flow.close_reason` 已类型化并在全部终局赋值（14 处 HTTP 终止点 + 4 处 WS 出口 + UDP）
- ✅ §24.8 `Completed`/`Errored` 已由 runtime 从 Flow 记录的关闭原因发出
- ✅ §24.8 的事件模型已补齐（2026-10-12；`Started`/`HeadersReceived`/`BodyChunk`/`MessageReceived`
  均有生产者，`RuleEvaluated` 于 2026-10-28 追加）——上一行「仍无生产者」是过期记录。
- ⬜ §24.1 仅剩 `SetTtl`（有意不实现：需要 raw socket，超出当前连接模型）。
- ⬜ 其余线路缺陷以 §24 各小节为准；`§24.2–§24.9` 的大部分已在 2026-09/10 的提交中关闭。
- ✅ **Reverse / 多监听已全栈落地**（2026-12-30，决策 [`0015`](./decisions/0015-reverse-proxy-and-multi-listener.md)）：`ProxyMode::Reverse`（含 HTTP 与 `InboundTlsConfig` AutoCa/CustomPem 入站 HTTPS TLS 终结、H1/H2 ALPN）复用单一 HTTP/WS/规则/脚本管道，支持 preserve/rewrite `Host`、base path prefix、拒绝 `CONNECT`（405）；`CoreState` 的 `ListenerRegistry` 支持与主代理共存并同步检测端口冲突，已完整暴露至 HTTP `/api/v1/listeners`、MCP `list/start/stop_listener`、CLI `listeners` 与 WebUI Settings 面板。
- ⬜ **透明捕获**只有 Linux `REDIRECT` 手工验证；TPROXY / PF / WinDivert 无端到端用例。
- ✅ **请求方向 `Content-Encoding`** 已对称支持解压与重编码（gzip/deflate/br/zstd，2026-12-30，`wire_matrix_compressed_request_rewrite_re_encodes_and_drops_unknown`）。
- ✅ **Opt-in TLS Key Log（`SSLKEYLOGFILE`）** 已接入入站 MITM 与出站 TLS（2026-12-30，`TlsPolicy.key_log_path` / `--tls-key-log` / `RELAY_TLS_KEY_LOG`，`0600` 权限，热更新生效，`tls_key_log_writes_nss_secrets_only_when_explicitly_enabled`）。
- ✅ **SSE 按序回放 / Last-Event-ID** 已做（2026-11-01，`/flows/{id}/events`）。
- ⬜ **TLS per-client 决策**未做；wildcard/IDN 叶证书已有握手用例（`tls_leaf_test.rs`）。

### 24.11 验证边界（2026-12-30 更新）

这张表回答「哪些结论有实测支撑，哪些只是代码存在」——§22 的第 8 条要求文档不超出实现，
反向同样成立：没有覆盖的能力不能因为 CI 绿就被当作已验证。

| 能力 | 已实测 | 未验证 / 边界 |
|---|---|---|
| HTTP/1.x、H2（含 h2c 双向）、WS、SSE、gRPC framing、Reverse HTTP/HTTPS、双向 Content-Encoding、`relay-core-tauri` 全命令对齐与 OpenAPI 3.1 TS 契约 | macOS 本机 + Linux CI 套件（1,100 Rust + 126 WebUI + `gen-openapi-types.mjs --check`） | Windows CI 仅构建不运行测试 |
| TLS 策略（passthrough/drop、验证模式、按 host mTLS、SNI/ALPN、证书链、timing、opt-in SSLKEYLOGFILE） | 线路用例 + trust matrix + HTTPS 父代理 + wildcard/IDN + `WebPkiClientVerifier` mTLS E2E + key log E2E | 按**客户端**的 TLS 决策与 JA3/JA4 未做 |
| 透明捕获 | Linux `REDIRECT` + `SO_ORIGINAL_DST` 手工跑通（101） | TPROXY / PF / WinDivert 内核级用例；三平台无端到端 |
| 规则 trace & 临时规则事务 | store/HTTP/MCP/CLI/WebUI + 未匹配/干跑 diff/TTL 自动回滚用例 | `RuleTraceStore` 不持久化；daemon 重启即清空 |
| Script/deno | macOS 与标准 Linux CI 测试通过 | 特定内核环境（101 / Ubuntu 26.04）上 V8 isolate 初始化 SIGSEGV 待进一步定位 |
| 性能 | `v0.19.0` 明文 release（35,807.4 req/s / P99 1.16ms）+ TLS 1.3 MITM release（45,598.6 req/s / P99 0.75ms，见 §24.10） | 旧 `release_v0.15.0` 报告与实测差 6 倍，已不可引用 |

**明确延后项及理由**：TUN/SOCKS/DNS/WireGuard 属 Phase D，当前投入产出不匹配；
HTTP/3 MITM 明确不承诺；`cargo-fuzz` 按决策 0011 不承诺；OpenTelemetry 全链路与分布式压测待后续单独排优先级（Lazy Body SQLite 外置存储已于 Wave 1 `SCHEMA_VERSION = 3` 交付）。
