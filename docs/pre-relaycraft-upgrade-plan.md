# RelayCore Pre-RelayCraft-Upgrade Execution Plan (3-Wave Window)

> **定位与权威说明**：本文档是在 RelayCraft 桌面端升级窗口期（约 1 个月）内的**阶段性执行计划**，用于收敛架构、存储与跨端契约。长期架构原则、能力成熟度与验收口径仍以 [`l7-first-engine-evolution-roadmap.md`](./l7-first-engine-evolution-roadmap.md) 为唯一权威。
>
> **Scope**: A 3-wave pre-upgrade hardening plan for `relay-core` (`v0.18.0` → `v0.19.0`) before RelayCraft migrates onto the Rust core, avoiding dual-repo churn once desktop integration starts.

- **Created**: 2026-12-30
- **Baseline**: `v0.18.0` (`38,082.8 req/s` / `P99 0.88 ms` / `6.0 MB` idle RSS / `1,081` Rust + `124` WebUI tests + 22 headless Chrome visual checks)

---

## Wave 1 — Storage & Replay Foundation (`HAR 1.2 Import` + `Lazy Body` Storage) — ✅ Completed (2026-12-30)

**Why first**: SQLite schema changes and HAR round-trip contracts should settle *before* RelayCraft desktop ships with local user databases.

### 1.1 HAR 1.2 Import (Full-Stack)
- **Core parser (`relay-core-api::har`)**:
  - `flows_from_har_log(&Value) -> Result<HarImportResult, String>` (symmetric with `flows_to_har_log`, tolerant of Chrome DevTools / Charles / Proxyman / mitmproxy `.har` exports).
  - Preserves method, URL, headers, query params, cookies, `postData` (text & base64), response status/headers/cookies/content (`encoding: "base64"` aware), timings (`wait` / `receive` / `connect` / `ssl`), and `_relaycore` metadata when present; skips malformed entries with structured warning count rather than aborting the whole archive.
  - Enforces bounded entry count & body size limits so hostile archives cannot exhaust memory.
- **Runtime (`FlowReadService` / `CoreState`)**:
  - `import_flows(&self, flows: Vec<Flow>, source_tag: Option<&str>) -> HarImportSummary`: applies active redaction policy before persistence, tags imported flows (`imported-har`), records audit event, and broadcasts updates so live UI/SSE clients see them immediately.
- **Adapters**:
  - HTTP API: `POST /api/v1/flows/import/har` (registered in OpenAPI 3.1 + `/api/v1/version` capability `har_import`).
  - MCP (`relay-core-probe`): `import_har` tool (accepts HAR JSON object or `path` to local `.har` file; registered as tool #34).
  - CLI (`relay-core-cli`): `relay-core flows import <FILE> [--api-url ...] [--json]`.
  - WebUI (`webui/`): `Import HAR` file picker button in the Flows view (imports `.har` and reloads flow list).
- **Acceptance**:
  - Round-trip unit tests (`flows_to_har_log` → `flows_from_har_log` preserves HTTP/base64/timings/cookies).
  - End-to-end HTTP + MCP tests: import a `.har`, then run `inspect_flow`, `explain_rules`, `analyze_traffic`, and `server_replay` on the imported flow!

### 1.2 Lazy Body Storage (`relay-core-storage`, `SCHEMA_VERSION = 3`)
- **Schema migration (`v2 → v3`)**:
  - Add `flow_bodies (flow_id TEXT NOT NULL, direction TEXT NOT NULL, encoding TEXT NOT NULL, content TEXT NOT NULL, size INTEGER NOT NULL, grpc_json TEXT, PRIMARY KEY (flow_id, direction))`.
  - Forward-rolling migration on existing `v2` databases (preserving all existing rows; `get_flow` reads both inline legacy bodies and externalized `flow_bodies` transparently).
- **Externalize bodies on write**:
  - `save_flow` strips request/response `BodyData` above a small threshold (or all non-empty bodies) into `flow_bodies` and stores lightweight stubs in `flows.data` (`encoding: "__lazy__"`, keeping `size` and `grpc` metadata intact).
  - `get_flow` hydrates bodies on demand from `flow_bodies`; metadata-only queries (`search_flows`, `prune`, `get_recent_flows` metadata scans) avoid deserializing large body blobs.
  - `prune`, `clear_flows`, and `redact_existing_flows` cleanly cascade to `flow_bodies` (no orphan rows, no unredacted body leaks on disk).
- **Acceptance**:
  - Unit & migration tests covering: `v2 → v3` upgrade on pre-existing DB, save + hydrate round-trip (UTF-8, base64, gRPC), `prune` & `clear_flows` cascade verifying `0` orphan rows in `flow_bodies`, and `redact_existing_flows` redacting externalized bodies when `redact_bodies = true`.

---

## Wave 2 — Deep L7 Debugging Polish — ✅ Completed (2026-12-30)

1. **`SSLKEYLOGFILE` export (§8)** — ✅
   - Opt-in `PathKeyLog` (`rustls::KeyLog`, `0600` Unix permissions) wired into both inbound MITM (`CertificateAuthority::gen_server_config_with_key_log`) and outbound `TlsTransport` (`build_upstream_client_with_key_log`), configured via `TlsPolicy.key_log_path`, CLI `--tls-key-log`, or `RELAY_TLS_KEY_LOG` (off by default, live hot-reloadable).
   - Wire E2E test (`tls_key_log_writes_nss_secrets_only_when_explicitly_enabled`) + unit test (`path_key_log_writes_nss_line_with_restricted_permissions`) verifying NSS secret lines and `0600` mode.
2. **Request-direction `Content-Encoding` decode & re-encode (§5 / §24.9)** — ✅
   - Reused `proxy/content_encoding.rs` (`encode_after_rewrite`) symmetrically on the request forwarding path (`proxy/http.rs` + `http_utils.rs`): rewritten compressed requests are re-encoded (`gzip`/`deflate`/`br`/`zstd`) with recalculated `Content-Length`, while unknown encodings fall back to plaintext with `Content-Encoding` dropped and `body-encoding-dropped` tagged.
   - Verified on the wire via `wire_matrix_compressed_request_rewrite_re_encodes_and_drops_unknown`.
3. **TLS MITM Release Performance Baseline (§24.10 / §24.11)** — ✅
   - Added Rust TLS upstream `relay-core-lib/examples/bench_tls_echo.rs` and updated `benchmarks/bench_minimal.sh --tls` with real X.509 CA + leaf cert (`--upstream-ca`).
   - Verified release baseline (`benchmarks/results/baseline_tls_v0.18.0.{json,md}`, 3 warmup + 5×30s, 25 connections, 1KB): **45,598.6 req/s / P99 0.75 ms / cold start 80.2 ms / idle RSS 7.0 MB / 100.0% success** (all DoD PASS).

---

## Wave 3 — `relay-core-tauri` Alignment & Contract RC (Pre-RelayCraft Integration) — ✅ Completed (2026-12-31, `v0.19.0`)

> **口径修订（2026-12-31）**：根据 [`decisions/0016-contract-freeze-gate.md`](./decisions/0016-contract-freeze-gate.md) 与 [`post-v0.19-stabilization-plan.md`](./post-v0.19-stabilization-plan.md)，`v0.19.0` 的对外契约状态由「Release Freeze」调整为 **Contract RC（Release Candidate）**，待稳定化计划 §8 闸门全部通过后于 `v0.20.0` 正式冻结。

1. **`relay-core-tauri` Command Parity** — ✅
   - Extracted shared `relay-core-api::analysis` (`analyze_flow_summaries`) reused by MCP, HTTP (`GET /api/v1/flows/analyze`), and Tauri (`analyze_traffic`) with zero duplicated logic.
   - Wired `TauriContext.listeners` (`CoreListenerService`) and exposed full command parity in `relay-core-tauri` (and Tauri v2 `build.rs` permissions):
     - `search_flows`, `inspect_flow`, `explain_flow_rules`, `get_flow_rule_trace`, `server_replay_flow`, `export_har`, `import_har`, `analyze_traffic`, `clear_captured_flows`
     - `list_rules`, `upsert_rule`, `delete_rule`, `list_rule_transactions`, `begin_rule_transaction`, `commit_rule_transaction`, `rollback_rule_transaction`
     - `list_listeners`, `start_listener`, `stop_listener`
     - Strict `upstream_tls` validation on `update_policy` / `patch_policy` (per-host mTLS + TLS `key_log_path`).
   - Locked with 6 new offline contract tests in `relay-core-tauri/tests/offline_dev_tests.rs` (81/81 `relay-core-tauri` tests passing).
2. **OpenAPI 3.1 Full Schemas + Generated TypeScript Contract** — ✅
   - Expanded `relay-core-http/src/routes/openapi.rs` with complete typed `components.schemas` + `/api/v1/flows/analyze` + `$ref` integrity test.
   - Added zero-dependency deterministic generator `scripts/gen-openapi-types.mjs` emitting `webui/src/types/openapi.generated.ts`, enforced by `node scripts/gen-openapi-types.mjs --check` in `scripts/ci-check.sh` and verified by `webui/src/types/openapi.generated.test.ts`.
3. **Contract RC (`v0.19.0`)**（原记作 Release Freeze，口径已按 [0016](./decisions/0016-contract-freeze-gate.md) 调整为 Contract RC） — ✅
   - Full `./scripts/ci-check.sh` verified green (1,100 Rust + 126 WebUI tests) + verified `v0.19.0` release baseline (`benchmarks/results/baseline_v0.19.0.{json,md}`: 35,807.4 req/s / P99 1.16 ms / cold start 52.6 ms / idle RSS 6.4 MB / 100.0% success) alongside TLS 1.3 MITM baseline (`baseline_tls_v0.18.0.{json,md}`: 45,598.6 req/s / P99 0.75 ms).

---

## Explicit Non-Goals for This Window
- Phase D L4 expansion (`SOCKS5`, `DNS`, `TUN`, `WireGuard`) and HTTP/3 MITM.
- Breaking major dependency upgrades without security advisories (`solid-js 2.0`, `rcgen 0.14`, `etherparse 0.21`).
