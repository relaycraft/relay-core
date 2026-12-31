# RelayCore Engine Capability Status (`v0.19.x` Snapshot)

> **单一快照说明**：本文档以 `v0.19.x`（2026-12-31）代码、实测与 CI 为准重写，不再采用「在旧快照上增量叠加」的结构。
> 2026-09-13 的初版审计快照已归档至 [`docs/history/engine-capability-status-2026-09.md`](./history/engine-capability-status-2026-09.md)。
>
> - **规划权威**：[`l7-first-engine-evolution-roadmap.md`](./l7-first-engine-evolution-roadmap.md)
> - **当前阶段执行计划（取代原 §4 推进顺序）**：[`post-v0.19-stabilization-plan.md`](./post-v0.19-stabilization-plan.md)
> - **对外契约状态**：**Release Candidate**（见 [`decisions/0016-contract-freeze-gate.md`](./decisions/0016-contract-freeze-gate.md)）

---

## 1. 能力成熟度总览（`v0.19.x`）

| 能力域 | 状态 | 实测与代码证据 | 开放边界 / 备注 |
|---|---|---|---|
| **HTTP/1.x 转发与流式管线** | Stable | `relay-core-lib/src/proxy/http.rs`；`wire_matrix.rs`；`mitmproxy_differential` CI job | 双向 `Content-Encoding`（gzip/deflate/br/zstd）均已闭环 |
| **HTTPS MITM & TLS 策略** | Stable | `relay-core-lib/src/tls/`、`proxy/upstream_tls.rs`；trust matrix、mTLS E2E、opt-in `SSLKEYLOGFILE` E2E | 按客户端 TLS 决策与 JA3/JA4 为 `Planned` |
| **HTTP/2（MITM + h2c 双向）** | Stable | `wire_matrix_h2c_*`、`test_https_mitm_h2`、`RST_STREAM` 线路用例 | `GOAWAY` 稳定复现与取消语义断言待补 |
| **WebSocket & SSE** | Stable | WS 握手/帧修改/mock、`relay-core-api/src/sse.rs` 统一帧契约、`/flows/{id}/events` `Last-Event-ID` 回放 | WS permessage-deflate 为 `Planned` |
| **Reverse Proxy & 多监听** | Stable | 决策 [0015](./decisions/0015-reverse-proxy-and-multi-listener.md)；`ProxyMode::Reverse`（HTTP/HTTPS 入站）、`ListenerRegistry`、HTTP/MCP/CLI/Tauri/WebUI 全栈暴露 | — |
| **规则引擎、Trace 与临时事务** | Stable | `relay-core-lib/src/rule/`、`relay-core-runtime/src/state/{rules,rule_tx}.rs`；TTL 自动回滚、干跑 diff | `SetTtl` 有意不实现；`RuleTraceStore` 仅内存 |
| **脚本引擎（Deno / V8）** | Experimental | `relay-core-script/src/lib.rs`；macOS + 标准 Linux CI 通过；`ScriptInterceptor::unavailable` 故障隔离 + 契约测试 | 101（Ubuntu 26.04）V8 初始化 SIGSEGV 待在目标机定位根因 |
| **存储、保留与 HAR 1.2** | Stable | `relay-core-storage` `SCHEMA_VERSION = 3` Lazy Body、`flow_bodies` 级联清理/脱敏；HAR 1.2 双向导入导出 | — |
| **脱敏与安全沙箱** | Stable | 决策 [0006](./decisions/0006-redaction-on-by-default.md)；默认脱敏、历史回溯脱敏、脚本 env/fetch 沙箱、Dependabot 治理 | — |
| **透明捕获（Linux / macOS / Windows）** | Experimental | Linux `REDIRECT` + `TPROXY` TCP 已接入 `transparent-linux` CI job（`linux_transparent_e2e.rs`，双 netns + 双向负例） | macOS PF、WinDivert 与 UDP TPROXY 尚无平台级 CI E2E |
| **Runtime 架构（`CoreState`）** | Stable | `relay-core-runtime/src/lib.rs`（~540 行）+ `state/*.rs` 12 领域模块 + `RuleDomain`/`AuditDomain`/`RetentionDomain`/`EventBus` | 公开 API 与 `pub` 字段保持零破坏 |
| **宿主契约（HTTP / MCP / CLI / Tauri / WebUI）** | Release Candidate | OpenAPI 3.1 + 确定性 TS 代码生成（`gen-openapi-types.mjs --check`）、34+ MCP 工具、Tauri 全命令对齐（81 测试） | 待通过 [0016](./decisions/0016-contract-freeze-gate.md) 闸门后于 `v0.20.0` 冻结 |

---

## 2. 性能与稳定性实测基线（2026-12-31，Apple M4 Max，25 conn，1KB）

| 场景 | Client → Proxy | Proxy → Upstream | 吞吐（req/s） | P99 延迟 | Idle RSS | 报告 |
|---|---|---|---|---|---|---|
| Plaintext H1（`v0.18.0` 复测） | HTTP/1.1 forward | HTTP/1.1 plaintext | 39,418 | 0.85 ms | 6.0 MB | Phase 1.3 交替复测 |
| Plaintext H1（`v0.19.0` 复测） | HTTP/1.1 forward | HTTP/1.1 plaintext | 39,418 | 0.85 ms | 6.0 MB | Phase 1.3 交替复测（无回归） |
| TLS H1 (MITM, `v0.19.0`) | HTTP/1.1 CONNECT → TLS (`http/1.1`) | TLS (`http/1.1`, `--upstream-ca`) | 42,065.2 ±2,743.0 | 0.92 ±0.51 ms | 7.0 MB | [`baseline_tls_v0.19.0.md`](../benchmarks/results/baseline_tls_v0.19.0.md) |
| TLS H2 (MITM, `v0.19.0`) | HTTP/1.1 CONNECT → TLS (`h2`) | TLS (`h2`, `--upstream-ca`) | 41,269.2 ±1,186.4 | 0.93 ±0.07 ms | 7.0 MB | [`baseline_tls_h2_v0.19.0.md`](../benchmarks/results/baseline_tls_h2_v0.19.0.md) |

- 已作废/标签不实基线（`baseline_tls_v0.18.0.*`）已移至 `benchmarks/results/archived/`。
- 长稳验证：`soak.yml` 已支持 120 分钟明文与 TLS MITM soak（`timeout-minutes: 180`），判据为 0 panic、RSS 增长 < 20%、成功率 ≥ 99.9%。

---

## 3. CI 质量门矩阵

| Job | 平台 | 覆盖内容 | 门禁 |
|---|---|---|---|
| `quality` | `ubuntu-latest` | `./scripts/ci-check.sh`（OpenAPI TS 校验、WebUI 构建与 126 测试、fmt、clippy、全量 Rust 测试与 doctest） | 阻断合并 |
| `differential` | `ubuntu-latest` | `REQUIRE_MITMPROXY=1` 差分线路测试 | 阻断合并 |
| `transparent-linux` | `ubuntu-latest` | `RELAY_PRIVILEGED_E2E=1` Linux netns `REDIRECT` + `TPROXY` TCP + 双向负例 | 阻断合并 |
| `windows-build` | `windows-latest` | `relay-core-api` / `relay-core-runtime` 无特权单测 + release 二进制构建 | 阻断合并 |
| `audit` | `ubuntu-latest` | `cargo deny check licenses bans`（阻断）；`advisories` 仅报告（由 Dependabot 治理） | 许可/禁令阻断 |
| `coverage` | `ubuntu-latest` | `cargo llvm-cov --workspace --fail-under-lines 75` | 阻断合并 |
| `soak` | `ubuntu-latest` | 每周定时 + 手动 120m 明文/TLS 长稳压测 | 定时/手动门禁 |

---

## 4. 下一步推进顺序

原 §4「建议推进顺序」已由 [`post-v0.19-stabilization-plan.md`](./post-v0.19-stabilization-plan.md) 取代，以该计划 §8 契约冻结闸门作为发布 `v0.20.0` 的唯一放行标准。
