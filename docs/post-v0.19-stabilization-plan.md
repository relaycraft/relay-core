# RelayCore v0.19 之后的稳定化计划（Post-v0.19 Stabilization Plan）

> **定位与权威说明**：本文是 `v0.19.0` 之后、RelayCraft 冻结契约之前的**阶段性执行计划**。
> 长期原则、能力成熟度与验收口径仍以 [`l7-first-engine-evolution-roadmap.md`](./l7-first-engine-evolution-roadmap.md)
> 为唯一权威；本文与其冲突时以路线图为准，并应回来修正本文。
> 前一窗口见 [`pre-relaycraft-upgrade-plan.md`](./pre-relaycraft-upgrade-plan.md)。

- **Created**: 2026-12-31
- **Baseline**: `v0.19.0`（`a068e1c` / `273606a`）
- **建议窗口**: 约 6 周（2027-01-04 起），以每阶段的退出条件为准，不以日期为准

> **English summary** — v0.19.0 shipped two minor versions and ~17k lines of new code within 48 hours
> and then declared a contract freeze for RelayCraft. This plan pauses feature work and spends ~6 weeks
> on: (0) turning the freeze into a release candidate with explicit exit criteria, (1) a soak +
> dogfooding window and a trustworthy performance re-measurement, (2) a behaviour-neutral split of
> the 2,400-line `impl CoreState`, (3) closing the two largest verification blind spots (transparent
> capture on Linux, the V8 SIGSEGV), and (4) slimming the roadmap docs. The contract is frozen only
> after the gate in §8 passes.

---

## 1. 为什么需要这个窗口

| 观察 | 证据 | 风险 |
|---|---|---|
| 两天内连发 v0.18 / v0.19，约 25 个 `feat` 提交、1.7 万行以上新增，随即宣布 Release Freeze | `git log --since=2026-12-29`；`pre-relaycraft-upgrade-plan.md` Wave 3 | 新能力有单测/线路用例，但**几乎零长时间运行与真实使用**；契约冻结过早会把未暴露的问题锁进兼容性承诺 |
| v0.19 明文 P99 较 v0.18 +32%（0.88 → 1.16 ms），吞吐 −6% | `benchmarks/results/baseline_v0.18.0.md` / `baseline_v0.19.0.md` | 违反路线图 §22 第 10 条「无无法解释的显著回退」；但 v0.19 的 P99 标准差 ±0.52、最大 2.08 ms，**可能只是单轮离群** |
| TLS 基线（45.6k req/s）高于明文（35.8k），且标注为 `v0.18.0`，实际测于 `7ec815e`（v0.18.0 bump 之后、仅被 v0.19.0 包含） | `baseline_tls_v0.18.0.md` 的 Commit 字段；`git tag --contains 7ec815e` | 两组数字条件不同、版本标签不实——与路线图 §24.10 作废 `release_v0.15.0` 报告是**同一类问题** |
| `relay-core-runtime/src/lib.rs` 4,576 行，`impl CoreState` 约 2,400 行、84 个 `pub fn` | `lib.rs:420-2815` | 所有能力域（规则、事务、审计、保留、策略、拦截、事件、脚本、代理生命周期、多监听）共享一个对象，是后续最大的维护与并发推理负担 |
| 透明捕获三平台 0 个端到端用例；脚本引擎在 101（Ubuntu 26.04）上 V8 初始化 SIGSEGV | 路线图 §24.11 | 「宣称 Linux/macOS 可用」无平台级证据；脚本崩溃若发生在 daemon 内会拖垮全部宿主 |
| 路线图 1,558 行且计划/日志混写；能力盘点文档声明「其余段落仍是 2026-09-13 的结论」 | 两份文档头部 | 失真风险本身在增长，违反路线图 §22 第 8 条的维护成本也在增长 |

---

## 2. 总览

```mermaid
flowchart LR
    P0["Phase 0 口径与止血（1–2 天）"] --> P1["Phase 1 观察窗口与性能复核（约 2 周）"]
    P1 -->|"1.3/1.4 基线可信后"| P2["Phase 2 CoreState 拆分（约 2–3 周）"]
    P1 --> P3["Phase 3 验证盲区（约 2 周，可与 P2 并行）"]
    P0 -.->|"任意时刻"| P4["Phase 4 文档瘦身（约 1 周）"]
    P2 --> G["§8 契约冻结闸门"]
    P3 --> G
    P4 --> G
```

| 阶段 | 建议时间 | 依赖 | 版本产出 |
|---|---|---|---|
| Phase 0 | 2026-12-31 – 2027-01-03 | — | 无（仅文档与决策） |
| Phase 1 | W1–W2（01-04 – 01-17） | Phase 0 | 按需 `v0.19.x` patch |
| Phase 2 | W2–W4（01-11 – 01-31） | Phase 1 的 1.3/1.4 完成（需要可信基线判断重构是否回退） | `v0.19.x` patch（公开 API 不变） |
| Phase 3 | W3–W5（01-18 – 02-07） | Phase 0；可与 Phase 2 并行 | 按需 `v0.19.x` patch |
| Phase 4 | 任意时刻，建议 W5 | — | 无 |
| §8 闸门 | 约 W6（2027-02-08 当周） | Phase 1–4 退出条件 | `v0.20.0`（Contract Frozen） |

**窗口纪律**（Phase 0 生效，至 §8 闸门通过为止）：

- 只合入 `fix` / `perf` / `refactor` / `test` / `docs` / `chore`；`feat` 仅限由 RelayCraft 接入暴露的阻断性缺口，且需在本文 §9 登记。
- 每个 patch 版本照常走 `AGENTS.md` / `RELEASE.md` 发布纪律（`ci-check.sh` → baseline → bump → CI 绿 → preflight → tag 一次）。
- Phase 2 的每个提交都必须是**行为中立**的；任何行为变化单独提交并以 `fix` 标注。

---

## 3. Phase 0 — 口径与止血（1–2 天）

**目标**：把「已冻结」改为「候选」，让后续工作有明确的退出口径。

- [x] **0.1 新增决策 `docs/decisions/0016-contract-freeze-gate.md`**：
  - `v0.19.x` 的对外契约（Flow JSON、OpenAPI 3.1、SSE 帧、MCP 工具、Tauri 命令）状态为 **Release Candidate**，不是 Frozen；
  - 冻结条件即本文 §8；冻结后的规则：只做加法，破坏性变更需版本化；
  - 决策按 `docs/decisions/README.md` 的格式编号、只追加。
- [x] **0.2 修正 `pre-relaycraft-upgrade-plan.md` Wave 3**：把「Release Freeze」改为「Contract RC」，并链接 0016 与本文（只改口径，不删历史内容）。
- [x] **0.3 仓库卫生**：删除被跟踪的空文件 `struct`。
- [x] **0.4 建立问题登记处**：采用本文 §9 表格作为 RelayCraft 接入问题（Contract RC Issues）的唯一登记处。

**退出条件**：0016 已合入；窗口纪律对所有后续提交生效。

---

## 4. Phase 1 — 观察窗口与性能复核（约 2 周）

### 4.1 Soak（长稳）

现状：`benchmarks/stability_test.sh` 只在 Linux 上运行（读 `/proc`），只覆盖明文路径；`soak.yml` 每周 20 分钟、`timeout-minutes: 60`。

- [ ] **1.1a** 把 `soak.yml` 的 `timeout-minutes` 提到 ≥ 150（已改为 180），用 `workflow_dispatch` 对 `v0.19.0` 跑一次 **120 分钟**明文 soak。
- [x] **1.1b** 给 `stability_test.sh` 增加 `--tls`：复用 `bench_minimal.sh --tls` 已有的 `bench_tls_echo` 上游与证书生成逻辑，使 TLS MITM 路径也有长稳数据；`soak.yml` 增加 `tls` 输入。
- [ ] **1.1c** 跑一次 120 分钟 TLS soak。
- [ ] **1.1d** （可选）在 101 上手工跑一次 12 小时明文 soak（`--duration 12`），作为窗口内唯一的长时间样本。

**判据**：无 panic；RSS 增长低于脚本的 **WARN 阈值（20%）**，而不只是低于 FAIL 阈值（50%）；成功率 ≥ 99.9%。

### 4.2 RelayCraft 真实使用（dogfooding）

- [ ] **1.2a** RelayCraft 开发分支切到 `relay-core-tauri` `v0.19.x`，作为日常调试代理连续使用 **≥ 10 个工作日**。
- [ ] **1.2b** 所有契约问题登记到 §9，分级：
  - **P0**：数据错误 / 崩溃 / 线路行为与 Flow 不一致；
  - **P1**：契约形状需要破坏性修改；
  - **P2**：可加法解决的缺口。
- [ ] **1.2c** P0 在窗口内修复并发 patch；P1 汇总成一次性的契约修订（必须在 §8 闸门前完成，否则冻结推迟）。

### 4.3 明文性能回退复核

- [x] **1.3a** 在**同一次开机、同一电源与负载条件下**背靠背重测 `v0.18.0` 与 `v0.19.0` 两个 tag（2026-12-31，交替顺序各两轮，3 warmup + 5×30s，25 conn，1KB）：
  - `v0.18.0` 第 1 轮：39,421.2 ±1,407.8 req/s，P99 0.85 ±0.02 ms，RSS 6.0 MB
  - `v0.19.0` 第 1 轮：39,579.8 ±1,134.5 req/s，P99 0.85 ±0.01 ms，RSS 6.0 MB
  - `v0.18.0` 第 2 轮：39,415.6 ±1,289.0 req/s，P99 0.85 ±0.01 ms，RSS 6.0 MB
  - `v0.19.0` 第 2 轮：39,256.4 ±1,044.3 req/s，P99 0.85 ±0.01 ms，RSS 6.0 MB
- [x] **1.3b** 判定：**无回归**。两者均值完全一致（39,418 req/s vs 39,418 req/s；P99 均为 0.85 ms），原 `baseline_v0.19.0.md` 的 1.16 ms（±0.52，max 2.08 ms）确认为单轮离群噪声。
- [x] **1.3c** 以上述 39.4k req/s / P99 0.85 ms 作为 Phase 2 对照基线（并在 `v0.19.x` 发版时照常产出新 release 基线）。

### 4.4 TLS 与明文基线可比性

- [x] **1.4a** 在 `bench_minimal.sh` 报告中写明**每一段**的协议：客户端 → 代理（是否 CONNECT、ALPN）、代理 → 上游（H1/H2、ALPN），并支持 `--http1` / `--http2` 与 `bench_tls_echo` `TLS_ALPN` 显式对齐。不写明协议的报告不得进入 `benchmarks/results/`。
- [x] **1.4b** 补齐同协议对照组（2026-12-31，同机 3 warmup + 5×30s，25 conn，1KB）：
  - **Plaintext H1**：39,418 req/s，P99 0.85 ms，RSS 6.0 MB（`rust_echo_server` 明文 HTTP/1.1）
  - **TLS H1 (MITM)**：42,065.2 ±2,743.0 req/s，P99 0.92 ±0.51 ms，RSS 7.0 MB（`bench_tls_echo`，双段 ALPN `http/1.1`，见 `benchmarks/results/baseline_tls_v0.19.0.{md,json}`）
  - **TLS H2 (MITM)**：41,269.2 ±1,186.4 req/s，P99 0.93 ±0.07 ms，RSS 7.0 MB（`bench_tls_echo`，双段 ALPN `h2`，见 `benchmarks/results/baseline_tls_h2_v0.19.0.{md,json}`）
- [x] **1.4c** 已在 `v0.19.0` 二进制上产出 `baseline_tls_v0.19.0.{json,md}` 与 `baseline_tls_h2_v0.19.0.{json,md}`；`baseline_tls_v0.18.0.*` 已移入 `benchmarks/results/archived/`。

**Phase 1 退出条件**：

- 明文与 TLS 各有一次 120 分钟 soak 通过 §4.1 判据；
- RelayCraft 连续使用 ≥ 10 个工作日，§9 中 P0 清零，P1 已有处理方案；
- v0.19 的 P99 变化已被修复或以复测数据解释；
- 明文与 TLS 基线均测于真实 tag，且报告写明各段协议。

---

## 5. Phase 2 — `CoreState` 拆分（约 2–3 周，行为中立）

**约束**：`relay-core-runtime` 已发布到 crates.io，`CoreState` 的公开方法签名与 `pub` 字段（`policy_tx`、`flows_dropped`、`script_interceptor`）在本阶段**保持不变**。

### 5.1 Step A：按能力域拆分 `impl` 块（纯移动）

Rust 允许同一 crate 内多个 `impl CoreState` 块分布在不同模块。按 `lib.rs:420-2815` 的现有方法分组：

| 新文件（建议 `relay-core-runtime/src/state/`） | 迁入的方法（现行行号区间，约） |
|---|---|
| `metrics.rs` | `get_metrics`、`get_metrics_prometheus_text`、`status_snapshot`、`status_report`（508–590） |
| `audit.rs` | `audit_snapshot`、`query_audit_snapshot`、`subscribe_audit_events`、`recent_audit_events` 等 |
| `rules.rs` | `get_rules` … `get_rule_engine`、`report_rule_exec_error`、`rule_trace`（785–1190） |
| `rule_tx.rs` | `begin/commit/rollback/list_rule_transactions`（858–1012） |
| `retention.rs` | `redact_stored_history`、`set_retention_policy`、`retention_policy`、`prune_now`（1192–1360） |
| `policy.rs` | `update_policy`、`patch_policy_from`、`policy_snapshot`、`update_policy_from`（1362–1456） |
| `intercept.rs` | `register/resolve_intercept`、pending WS message、`resolve_intercept_with_modifications*` |
| `flow_ingest.rs` | `upsert_flow`、`append_ws_message`、`update_http_body`、trailers、`tag_flow_budget_exceeded`、`import_har`、`search_flows`、`clear_captured_flows`、`get_flow` |
| `events.rs` | `subscribe_flow_updates/events`、`publish_flow_event`、lagged 计数、`redact_flow_update_for_output` |
| `script.rs` | `load_script_from`、`current_script`、`set_script_env/fetch_allow` |
| `proxy.rs` | `ca_cert_pem`、`spawn_proxy`、`start_proxy`（约 200 行）、`stop_proxy`、lifecycle 访问器 |
| `listeners.rs` | `start/stop/stop_all/list_listeners` |

- [x] **2.1a** 已按能力域拆分为 12 个模块（`relay-core-runtime/src/state/*.rs`，单文件 77–473 行 ≤ 600）并将单元测试移入 `src/tests.rs`（行为中立，提交 `5b83454`）。
- [x] **2.1b** `lib.rs` 仅保留 `CoreState` 结构定义、构造函数、模块声明与再导出（536 行 ≤ 800）。

**Step A 退出条件**：`lib.rs` ≤ 800 行（实测 536 行），`state/` 下单文件 ≤ 600 行（最大 473 行）；`cargo test --workspace` 用例数不减少；公开 API 无变化。

### 5.2 Step B：字段归属

- [x] **2.2a** 已把相关字段收进能力域结构体（`state/mod.rs`，提交 `5875194`）：
  - `RuleDomain { rule_store, rule_traces, rule_transactions }`
  - `AuditDomain { audit_broadcast_tx, audit_history, audit_events_total, audit_events_failed, audit_events_lagged_total }`
  - `RetentionDomain { db_url, retention, retention_task_started }`
  - `EventBus { flow_broadcast_tx, flow_event_broadcast_tx, flow_events_lagged_total }`
- [x] **2.2b** `services/*.rs` 中的 `impl XxxService for CoreState` 保持 trait 签名不变并委托至 `CoreState` 能力域方法。
- [x] **2.2c** `pub` 字段（`policy_tx`、`flows_dropped`、`script_interceptor`）与所有公开方法签名保持完全不变。
- [ ] **2.2d** （延伸目标，不阻塞闸门）盘点各 adapter 直接调用 `CoreState` 固有方法之处（当前 adapter 源码中 `CoreState` 出现约 160 处），把可走 trait 的改为走 trait，为将来把 adapter 依赖从具体类型收窄到 trait 做准备。

### 5.3 每一步的验证

- [ ] `./scripts/ci-check.sh` 通过。
- [ ] 公开 API 对比 `v0.19.0` 无破坏：使用 `cargo semver-checks check-release -p relay-core-runtime`（或 `cargo public-api diff`）；工具需要联网安装，作为本地步骤执行。
- [ ] `bench_minimal.sh quick` 与 §4.3 产出的基线相比落在标准差内。

**Phase 2 退出条件**：Step A 与 Step B 完成（2.2d 除外），三项验证全部通过，并以一个 `v0.19.x` patch 发布。

---

## 6. Phase 3 — 验证盲区（约 2 周，可与 Phase 2 并行）

### 6.1 Linux 透明捕获进 CI

现状：`relay-core-lib/tests/transparent_proxy_test.rs` 的 2 个用例基于 mock provider；`linux_tproxy.rs` / `macos_pf.rs` / `windows.rs` 无端到端用例；Linux `REDIRECT` 只在 101 上手工跑通。

- [x] **3.1a** 新增 CI job `transparent-linux`（ubuntu-latest，runner 具备 sudo）：在独立双 network namespace 中配置 iptables `REDIRECT`，跑真实客户端 → `SO_ORIGINAL_DST` → 代理 → 上游的端到端用例（`relay-core-lib/tests/linux_transparent_e2e.rs`）。
- [x] **3.1b** 同一 job 增加 TPROXY 用例（`ip rule` + `ip route local` + iptables `TPROXY` + `IP_TRANSPARENT` + `LinuxOriginalDstProvider` `local_addr()` 回退），覆盖 TCP；UDP TPROXY 作为第二步。
- [x] **3.1c** 用例以 `RELAY_PRIVILEGED_E2E=1` 门控：缺少特权时打印跳过原因，在 `transparent-linux` job 中强制运行；0 个 `#[ignore]`。
- [x] **3.1d** 双向验证：新增 `wrong_original_dst_provider_fails_routing`，确认 `OriginalDstProvider` 返回错误地址时请求失败。
- [x] **3.1e** macOS PF 与 WinDivert：本窗口不做，已在路线图 §24.11 保持「未验证」并写明理由。

### 6.2 V8 SIGSEGV（101 / Ubuntu 26.04）

- [ ] **3.2a** 在 101 上用最小命令复现：`cargo test -p relay-core-script`，保留 core dump 与 `gdb`/`lldb` 回溯；记录内核版本、glibc 版本与 `rusty_v8`/`deno_core` 版本。（需在 101 目标机执行）
- [ ] **3.2b** 逐条排查并记录结论（待 101 core dump 采集后补全）。
- [x] **3.2c** 故障隔离已落地（提交 `6cdcb8d`）：新增 `ScriptInterceptor::unavailable(reason)`，`CoreState::new` 在脚本引擎初始化失败时降级而非 panic，加载脚本返回结构化错误并记审计失败事件，补契约测试 `unavailable_script_engine_isolates_fault_without_crashing_runtime`。
- [x] **3.2d** 验证边界与故障隔离结论已写入路线图 §24.11。

### 6.3 Windows（延伸目标）

- [x] **3.3** `windows-build` job 已增加 `cargo test -p relay-core-api -p relay-core-runtime --lib`（提交 `5545160`）。

**Phase 3 退出条件**：Linux REDIRECT 与 TPROXY（TCP）各有一个会真实失败的 CI 用例；V8 SIGSEGV 有根因结论或明确的环境限制，且 daemon 具备故障隔离与对应测试。

---

## 7. Phase 4 — 文档瘦身（约 1 周，可在任意时刻进行）

遵循 `AGENTS.md`：归档靠**移动**，不删除；外部可见决策进 `docs/decisions/`。

- [x] **4.1 路线图拆分**：`l7-first-engine-evolution-roadmap.md` 已精简至 ≤ 600 行，仅保留定位、优先级、各能力面现状/未完成项/验收标准、§19–§23 与 §24 开放项；历史完整记录已移入 `docs/history/roadmap-2026.md`。
- [x] **4.2 能力盘点重写为单一快照**：`engine-capability-status.md` 已以 `v0.19.x` 为准重写为单一快照，旧版移入 `docs/history/engine-capability-status-2026-09.md`，§4 由本文取代。
- [x] **4.3 双语**：已为路线图 §0–§2、§22 与 §24 开放项补英文摘要。
- [x] **4.4 基线文件整理**：标签不实的 `baseline_tls_v0.18.0.*` 已移入 `benchmarks/results/archived/` 并在路线图 §24.10 注明原因。

**Phase 4 退出条件**：任一事实只有一处权威表述；文档中不再存在「本段为过期」「其余段落仍是旧结论」一类叠层说明。

---

## 8. 契约冻结闸门（Contract Freeze Gate）

以下条件**全部满足**后，发布 `v0.20.0` 并在决策 0016 中追加「已冻结」记录（追加，不改写）：

- [ ] Phase 1 退出条件全部满足（soak、dogfooding、性能复核、基线可比）；
- [ ] Phase 2 Step A 与 Step B 完成，公开 API 对比无破坏；
- [ ] Phase 3 退出条件满足；
- [ ] §9 中无未关闭的 P0 / P1；
- [ ] Phase 4 至少完成 4.1 与 4.2；
- [ ] `./scripts/release-preflight.sh 0.20.0` 通过。

冻结后：Flow JSON、OpenAPI、SSE 帧、MCP 工具、Tauri 命令只做加法；破坏性变更需要版本化，并新增决策记录。

---

## 9. RelayCraft 接入问题登记（Contract RC Issues）

| # | 发现日期 | 级别 | 描述 | 涉及契约面 | 处理方式 | 状态 |
|---|---|---|---|---|---|---|
| — | — | — | （Phase 1.2 开始后填写） | — | — | — |

---

## 10. 本窗口明确不做

- 任何新的协议、捕获模式或 codec（Phase D 全部延后：SOCKS5 / DNS / TUN / WireGuard / HTTP/3 MITM）。
- 没有安全公告驱动的大版本依赖升级（沿用前一窗口的清单：`solid-js 2.0`、`rcgen 0.14`、`etherparse 0.21`）。
- 改变 `CoreState` 公开签名或 `pub` 字段。
- `cargo-fuzz`（决策 0011 维持「不承诺」）。
