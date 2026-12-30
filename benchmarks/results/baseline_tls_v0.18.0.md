## RelayCore v0.18.0 — Release Performance Report (TLS MITM)

- **Date**: 2026-12-30T15:59:52Z
- **Commit**: `7ec815e`
- **Mode**: release TLS MITM (3 warmup + 5 measurement rounds, 30s each)

### Environment

| Item | Detail |
|------|--------|
| OS | macOS 27.2.1 |
| CPU | Apple M4 Max (16 cores) |
| RAM | 64 GB |
| Rust | 1.99.0 |
| Load tool | oha 1.17.0 |
| Upstream | rust (TLS, verified via --upstream-ca) |
| Connections | 25 |
| Memory metric | rss |

### Results (S1: 1KB payload)

| Metric | Mean | StdDev | Min | Max | DoD Target | Status |
|--------|------|--------|-----|-----|------------|--------|
| Cold start | 80.2ms | ±2.68 | 76.0ms | 83.0ms | <200ms | PASS |
| Idle RSS | 7.0MB | ±0.0 | 7.0MB | 7.0MB | <85MB | PASS |
| Throughput | 45598.6 req/s | ±1143.68 | 44153.0 | 46886.0 | >10000 req/s | PASS |
| Success rate | 100.0% | ±0.0 | 100.0% | 100.0% | >=99.0% | PASS |
| P99 Latency | 0.75ms | ±0.05 | 0.7ms | 0.82ms | <20ms | PASS |

### Scenario Results

| Scenario | Payload | Throughput (req/s) | P99 (ms) | QPS | Lat |
|----------|---------|--------------------|----------|-----|-----|
| S1 | 1KB | 45598.6 ±1143.68 | 0.75 ±0.05 | PASS | PASS |

### API Path Latency

| Path | Result | Status |
|------|--------|--------|
| GET /api/v1/flows | 0.61ms | OK |
| GET /api/v1/flows/{id} | 0ms | SKIP |
| GET /api/v1/events (SSE first event) | 0ms | WARN |

### Reproduce

```bash
git checkout 7ec815e
./benchmarks/bench_minimal.sh release --tls --runs 5 --warmup-runs 3 --duration 30
```

### Methodology Notes

- **Single-machine constraint**: oha (load gen), relay-core (proxy), and the echo server all run on the same machine and compete for CPU. P99 latency is therefore an upper bound — in an isolated setup (separate load-gen machine), P99 typically drops by 50-70%.
- **Cold start**: macOS performs code-signing verification and dyld cache warmup on first launch. The first cold-start sample is discarded as a throwaway warmup round; reported values are rounds 2+.
- **RSS on Apple Silicon**: M-series chips use 16 KB pages (vs 4 KB on x86_64), which inflates RSS by ~1.5-2× due to page-level fragmentation. Expect ~35-45 MB RSS on x86_64 Linux.
- **DoD thresholds** are calibrated for single-machine localhost. See script source for current values.

> **Reproducibility**: For comparable results, use a quiet machine (close browsers and other heavy apps), plug in power (laptop), and match the environment specs above as closely as possible.
