//! Pure traffic analysis and endpoint clustering over [`FlowSummary`] records.
//!
//! Shared across MCP (`analyze_traffic`), HTTP (`GET /api/v1/flows/analyze`), and Tauri desktop
//! commands so every host computes identical error rates, status buckets, path templates, and
//! latency percentiles.

use crate::modification::FlowSummary;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};

/// Status code distribution across analyzed flows.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatusBuckets {
    #[serde(rename = "2xx")]
    pub s2xx: usize,
    #[serde(rename = "3xx")]
    pub s3xx: usize,
    #[serde(rename = "4xx")]
    pub s4xx: usize,
    #[serde(rename = "5xx")]
    pub s5xx: usize,
    pub no_status: usize,
}

/// Per-host volume and error count.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostTrafficSummary {
    pub host: String,
    pub count: usize,
    pub error_count: usize,
}

/// Aggregated statistics for a single normalized `(method, host, path_template)` endpoint.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EndpointTrafficStats {
    pub method: String,
    pub host: String,
    pub path_template: String,
    pub count: usize,
    pub error_count: usize,
    pub error_rate: f64,
    pub p50_ms: Option<u64>,
    pub p95_ms: Option<u64>,
    pub max_ms: Option<u64>,
    pub status_counts: BTreeMap<String, usize>,
    pub sample_flow_id: String,
    pub sample_error_flow_id: Option<String>,
}

/// Complete clustered traffic diagnostic snapshot.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TrafficAnalysis {
    pub total_flows: usize,
    pub error_flows: usize,
    pub error_rate: f64,
    pub status_buckets: StatusBuckets,
    pub hosts: Vec<HostTrafficSummary>,
    pub top_failing_endpoints: Vec<EndpointTrafficStats>,
    pub slowest_endpoints: Vec<EndpointTrafficStats>,
}

/// Cluster and summarize a slice of [`FlowSummary`] entries.
pub fn analyze_flow_summaries(summaries: &[FlowSummary], top_n: usize) -> TrafficAnalysis {
    let top_n = top_n.clamp(1, 50);
    let total_flows = summaries.len();
    let mut error_flows = 0usize;
    let mut status_buckets = StatusBuckets::default();

    struct EndpointAgg {
        method: String,
        host: String,
        path_template: String,
        count: usize,
        errors: usize,
        durations: Vec<u64>,
        status_counts: BTreeMap<String, usize>,
        sample_flow_id: String,
        sample_error_flow_id: Option<String>,
    }

    let mut endpoints: HashMap<(String, String, String), EndpointAgg> = HashMap::new();
    let mut hosts: BTreeMap<String, (usize, usize)> = BTreeMap::new();

    for flow in summaries {
        let is_err = flow.has_error || flow.status.is_some_and(|s| s >= 500);
        if is_err {
            error_flows += 1;
        }
        match flow.status {
            Some(200..=299) => status_buckets.s2xx += 1,
            Some(300..=399) => status_buckets.s3xx += 1,
            Some(400..=499) => status_buckets.s4xx += 1,
            Some(500..=599) => status_buckets.s5xx += 1,
            _ => status_buckets.no_status += 1,
        }

        let host_entry = hosts.entry(flow.host.clone()).or_insert((0, 0));
        host_entry.0 += 1;
        if is_err {
            host_entry.1 += 1;
        }

        let norm_path = normalize_endpoint_path(&flow.path);
        let key = (flow.method.clone(), flow.host.clone(), norm_path.clone());
        let agg = endpoints.entry(key).or_insert_with(|| EndpointAgg {
            method: flow.method.clone(),
            host: flow.host.clone(),
            path_template: norm_path,
            count: 0,
            errors: 0,
            durations: Vec::new(),
            status_counts: BTreeMap::new(),
            sample_flow_id: flow.id.clone(),
            sample_error_flow_id: None,
        });
        agg.count += 1;
        if is_err {
            agg.errors += 1;
            if agg.sample_error_flow_id.is_none() {
                agg.sample_error_flow_id = Some(flow.id.clone());
            }
        }
        if let Some(ms) = flow.duration_ms {
            agg.durations.push(ms);
        }
        let status_key = flow
            .status
            .map(|s| s.to_string())
            .unwrap_or_else(|| "none".to_string());
        *agg.status_counts.entry(status_key).or_insert(0) += 1;
    }

    let to_stats = |agg: &EndpointAgg| -> EndpointTrafficStats {
        let mut sorted = agg.durations.clone();
        sorted.sort_unstable();
        let p50_ms = percentile_ms(&sorted, 50);
        let p95_ms = percentile_ms(&sorted, 95);
        let max_ms = sorted.last().copied();
        let error_rate = if agg.count == 0 {
            0.0
        } else {
            (agg.errors as f64 / agg.count as f64 * 10000.0).round() / 10000.0
        };
        EndpointTrafficStats {
            method: agg.method.clone(),
            host: agg.host.clone(),
            path_template: agg.path_template.clone(),
            count: agg.count,
            error_count: agg.errors,
            error_rate,
            p50_ms,
            p95_ms,
            max_ms,
            status_counts: agg.status_counts.clone(),
            sample_flow_id: agg.sample_flow_id.clone(),
            sample_error_flow_id: agg.sample_error_flow_id.clone(),
        }
    };

    let mut failing: Vec<&EndpointAgg> = endpoints.values().filter(|e| e.errors > 0).collect();
    failing.sort_by(|a, b| {
        b.errors
            .cmp(&a.errors)
            .then_with(|| b.count.cmp(&a.count))
            .then_with(|| a.path_template.cmp(&b.path_template))
    });
    let top_failing_endpoints = failing.into_iter().take(top_n).map(to_stats).collect();

    let mut slowest: Vec<(&EndpointAgg, u64)> = endpoints
        .values()
        .filter_map(|e| {
            let mut sorted = e.durations.clone();
            sorted.sort_unstable();
            percentile_ms(&sorted, 95).map(|p95| (e, p95))
        })
        .collect();
    slowest.sort_by(|a, b| {
        b.1.cmp(&a.1)
            .then_with(|| b.0.count.cmp(&a.0.count))
            .then_with(|| a.0.path_template.cmp(&b.0.path_template))
    });
    let slowest_endpoints = slowest
        .into_iter()
        .take(top_n)
        .map(|(e, _)| to_stats(e))
        .collect();

    let host_list = hosts
        .into_iter()
        .map(|(host, (count, error_count))| HostTrafficSummary {
            host,
            count,
            error_count,
        })
        .collect();

    let error_rate = if total_flows == 0 {
        0.0
    } else {
        (error_flows as f64 / total_flows as f64 * 10000.0).round() / 10000.0
    };

    TrafficAnalysis {
        total_flows,
        error_flows,
        error_rate,
        status_buckets,
        hosts: host_list,
        top_failing_endpoints,
        slowest_endpoints,
    }
}

/// Normalize numeric, UUID, and long hex path segments into `{id}` so endpoints cluster cleanly.
pub fn normalize_endpoint_path(path: &str) -> String {
    let base = path.split('?').next().unwrap_or(path);
    if base.is_empty() || base == "/" {
        return "/".to_string();
    }
    let normalized: Vec<&str> = base
        .split('/')
        .map(|seg| {
            if seg.is_empty() {
                ""
            } else if seg.bytes().all(|b| b.is_ascii_digit())
                || (seg.len() == 36
                    && seg.chars().filter(|&c| c == '-').count() == 4
                    && seg.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-'))
                || (seg.len() >= 16 && seg.bytes().all(|b| b.is_ascii_hexdigit()))
            {
                "{id}"
            } else {
                seg
            }
        })
        .collect();
    normalized.join("/")
}

fn percentile_ms(sorted: &[u64], pct: usize) -> Option<u64> {
    if sorted.is_empty() {
        return None;
    }
    let idx = (sorted.len().saturating_sub(1) * pct).div_ceil(100);
    sorted.get(idx.min(sorted.len() - 1)).copied()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn summary(id: &str, path: &str, status: Option<u16>, duration_ms: Option<u64>) -> FlowSummary {
        FlowSummary {
            id: id.to_string(),
            method: "GET".to_string(),
            url: format!("https://api.example.com{path}"),
            host: "api.example.com".to_string(),
            path: path.to_string(),
            status,
            duration_ms,
            tags: vec![],
            start_time_ms: 1_700_000_000_000,
            has_error: status.is_some_and(|s| s >= 500),
            is_websocket: false,
            grpc_status: None,
            grpc_message: None,
        }
    }

    #[test]
    fn normalize_endpoint_path_replaces_numeric_uuid_and_hex_ids() {
        assert_eq!(normalize_endpoint_path("/"), "/");
        assert_eq!(
            normalize_endpoint_path("/v1/users/42/orders/550e8400-e29b-41d4-a716-446655440000?a=1"),
            "/v1/users/{id}/orders/{id}"
        );
        assert_eq!(
            normalize_endpoint_path("/blobs/0123456789abcdef0123"),
            "/blobs/{id}"
        );
    }

    #[test]
    fn analyze_flow_summaries_clusters_errors_and_latencies() {
        let flows = vec![
            summary("f1", "/api/orders/101", Some(200), Some(15)),
            summary("f2", "/api/orders/202", Some(502), Some(250)),
            summary("f3", "/api/health", Some(200), Some(5)),
        ];
        let report = analyze_flow_summaries(&flows, 10);
        assert_eq!(report.total_flows, 3);
        assert_eq!(report.error_flows, 1);
        assert_eq!(report.status_buckets.s2xx, 2);
        assert_eq!(report.status_buckets.s5xx, 1);
        assert_eq!(report.top_failing_endpoints.len(), 1);
        assert_eq!(
            report.top_failing_endpoints[0].path_template,
            "/api/orders/{id}"
        );
        assert_eq!(report.top_failing_endpoints[0].count, 2);
        assert_eq!(
            report.top_failing_endpoints[0]
                .sample_error_flow_id
                .as_deref(),
            Some("f2")
        );
        assert_eq!(
            report.slowest_endpoints[0].path_template,
            "/api/orders/{id}"
        );
        assert_eq!(report.slowest_endpoints[0].p95_ms, Some(250));
    }
}
