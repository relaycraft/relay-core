# 0016 · 契约冻结闸门（Contract Freeze Gate）

- **Status**: Accepted
- **Date**: 2026-12-31
- **Related**: [`../post-v0.19-stabilization-plan.md`](../post-v0.19-stabilization-plan.md)（§3、§8）、
  [`../pre-relaycraft-upgrade-plan.md`](../pre-relaycraft-upgrade-plan.md)（Wave 3）、
  [`../l7-first-engine-evolution-roadmap.md`](../l7-first-engine-evolution-roadmap.md)（§22、§24）

## 背景

`v0.18.0` 至 `v0.19.0` 在 48 小时内合入了约 25 个 `feat` 提交与 1.7 万行以上新增代码（覆盖 HAR 1.2 导入、Lazy Body 存储、`SSLKEYLOGFILE`、请求方向压缩重编码、Tauri 命令对齐与 OpenAPI 3.1 TypeScript 代码生成），并在 `pre-relaycraft-upgrade-plan.md` Wave 3 中宣布了 Release Freeze。

虽然新增能力均具备单元测试与线路级用例，但尚未经历长时间稳定性运行（soak）、真实桌面端日常使用（dogfooding），且存在待复核的性能波动（`v0.19.0` 明文 P99 较 `v0.18.0` 上升 32%）、`CoreState` 单文件过度膨胀（`relay-core-runtime/src/lib.rs` 4,576 行）以及透明捕获 / V8 初始化等验证盲区。在缺乏真实运行证据的前提下立即冻结外部契约，会将尚未暴露的形状问题锁入长期兼容性承诺。

## 决策

1. **将 `v0.19.x` 的对外契约状态明确为 Release Candidate（RC），而非 Frozen**：
   涵盖以下五个对外契约面：
   - Flow JSON 结构（`relay-core-api`）
   - OpenAPI 3.1 规范与生成的 TypeScript 类型（`relay-core-http` / `webui`）
   - SSE 事件帧格式（`relay-core-http`）
   - MCP 工具定义与返回结构（`relay-core-probe`）
   - Tauri 命令与权限声明（`relay-core-tauri`）
2. **契约仅在满足冻结闸门后正式冻结**：
   冻结条件以 [`../post-v0.19-stabilization-plan.md`](../post-v0.19-stabilization-plan.md) §8 为准，全部满足后发布 `v0.20.0` 并在本文末尾**追加**「已冻结」记录（只追加，不改写历史）。
3. **稳定化窗口纪律**：
   自本决策生效至 `v0.20.0` 冻结闸门通过前，主分支原则上只合入 `fix` / `perf` / `refactor` / `test` / `docs` / `chore`；`feat` 仅限由 RelayCraft 接入暴露的阻断性缺口，且须登记在稳定化计划 §9。
4. **冻结后的兼容性规则**：
   一旦通过闸门并发布 `v0.20.0`，上述五个契约面只允许向后兼容的**加法变更**；任何破坏性变更必须显式版本化，并新增一份决策记录说明迁移路径。

## 理由（与排除的替代方案）

- **排除方案 A：维持 `v0.19.0` 即时冻结**。代价是 RelayCraft 接入阶段一旦暴露字段命名、错误码或事件帧缺陷，就必须立即引入 v2 兼容层或打破刚作出的冻结承诺。
- **排除方案 B：无限期开放契约、不设冻结闸门**。代价是 RelayCraft 桌面端迁移缺乏稳定目标，双仓库持续返工。
- **采用方案的代价**：契约正式冻结推迟约 6 周（以退出条件而非日期为准），期间暂停 Phase D 新协议/捕获模式开发。

## 影响

- RelayCraft 开发分支可立即基于 `v0.19.x` 开展 dogfooding，但须知契约处于 RC 阶段，P1 级契约修订将在 `v0.20.0` 前一次性收敛。
- `docs/pre-relaycraft-upgrade-plan.md` Wave 3 的口径由「Release Freeze」更正为「Contract RC」，历史交付记录保留不删。
- 后续发布 `v0.19.x` patch 版本继续严格执行 `AGENTS.md` 与 `RELEASE.md` 的质量门与基线纪律。

## 相关证据

- `docs/post-v0.19-stabilization-plan.md`（§1 证据表、§8 冻结闸门）
- `benchmarks/results/baseline_v0.18.0.md`、`benchmarks/results/baseline_v0.19.0.md`、`benchmarks/results/baseline_tls_v0.18.0.md`
- `docs/l7-first-engine-evolution-roadmap.md`（§22、§24.10、§24.11）
