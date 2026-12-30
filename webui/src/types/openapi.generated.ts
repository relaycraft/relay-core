/* eslint-disable */
// AUTO-GENERATED from relay-core-http/src/routes/openapi.rs — DO NOT EDIT.
// Regenerate with: node scripts/gen-openapi-types.mjs

export const OPENAPI_SPEC_VERSION = "3.1.0" as const;

export interface ClientCertRule {
  /** Exact host, IP, '*.example.com', or '*' */
  host: string;
  /** Path to PEM client certificate chain */
  cert_path: string;
  /** Path to PEM client private key */
  key_path: string;
}

export interface CoreInterceptSnapshot {
  pending_count: number;
  ws_pending_count: number;
  items?: InterceptItem[];
}

export interface CoreMetrics {
  flows_total: number;
  flows_in_memory: number;
  flows_dropped: number;
  intercepts_pending: number;
  ws_pending_messages: number;
  oldest_intercept_age_ms?: number | null;
  oldest_ws_message_age_ms?: number | null;
  rule_exec_errors: number;
  audit_events_total: number;
  audit_events_failed: number;
  flow_events_lagged_total?: number;
  audit_events_lagged_total?: number;
  proxy_body_degraded_total?: number;
  proxy_http_request_total: number;
  proxy_sandbox_reject_total?: number;
  proxy_invalid_status_total?: number;
  proxy_stream_mode_tap_total?: number;
  proxy_stream_mode_degrade_total?: number;
}

export interface CoreStatusSnapshot {
  phase: LifecyclePhase;
  running: boolean;
  port: number | null;
  uptime: number | null;
  last_error: string | null;
}

export interface EndpointTrafficStats {
  method: string;
  host: string;
  path_template: string;
  count: number;
  error_count: number;
  error_rate: number;
  p50_ms?: number | null;
  p95_ms?: number | null;
  max_ms?: number | null;
  status_counts: Record<string, number>;
  sample_flow_id: string;
  sample_error_flow_id?: string | null;
}

export interface FlowMutationDiff {
  flow_id: string;
  dry_run: boolean;
  has_changes: boolean;
  matched_rules?: string[];
  terminated: boolean;
  terminated_by?: string | null;
  termination_reason?: string | null;
  request?: HttpRequestDiff;
  response?: HttpResponseDiff;
  tags_added?: string[];
  tags_removed?: string[];
}

export interface FlowPage {
  items: FlowSummary[];
  returned: number;
  limit: number;
  offset: number;
}

export interface FlowSummary {
  id: string;
  method: string;
  url: string;
  host: string;
  path: string;
  status: number | null;
  duration_ms: number | null;
  tags: string[];
  start_time_ms: number;
  has_error: boolean;
  is_websocket: boolean;
  grpc_status?: number | null;
  grpc_message?: string | null;
}

export interface HarImportSummary {
  imported: number;
  skipped: number;
  flow_ids: string[];
  warnings?: string[];
}

export interface HeaderChange {
  name: string;
  before: string[];
  after: string[];
}

export interface HostTrafficSummary {
  host: string;
  count: number;
  error_count: number;
}

export interface HttpRequestDiff {
  method_changed?: string[] | null;
  url_changed?: string[] | null;
  headers_added?: string[][];
  headers_removed?: string[][];
  headers_changed?: HeaderChange[];
  body_changed: boolean;
  body_before_preview?: string | null;
  body_after_preview?: string | null;
}

export interface HttpResponseDiff {
  status_changed?: (number | null)[] | null;
  headers_added?: string[][];
  headers_removed?: string[][];
  headers_changed?: HeaderChange[];
  body_changed: boolean;
  body_before_preview?: string | null;
  body_after_preview?: string | null;
}

export interface InterceptItem {
  key: string;
  flow_id: string;
  phase: string;
  url: string;
  method: string;
  created_at_ms: number;
}

export type LifecyclePhase = "Created" | "Starting" | "Running" | "Stopping" | "Stopped" | "Failed";

export type ListenerMode = {
  type: "forward";
} | {
  type: "reverse";
  upstream: string;
  preserve_host?: boolean;
  tls?: boolean;
  tls_domain?: string | null;
  tls_cert?: string | null;
  tls_key?: string | null;
};

export interface ListenerStartRequest {
  id: string;
  port: number;
  mode: ListenerMode;
  ca_cert?: string | null;
  ca_key?: string | null;
}

export type ListenerState = "running" | "stopped" | "failed";

export interface ListenerStatus {
  id: string;
  port: number;
  mode: ListenerMode;
  state: ListenerState;
  error?: string | null;
}

export interface RedactionPolicy {
  enabled: boolean;
  sensitive_header_names: string[];
  sensitive_query_keys: string[];
  redact_bodies: boolean;
}

export interface RetentionPolicy {
  max_flows?: number | null;
  max_age_secs?: number | null;
  max_audit_events?: number | null;
}

export interface Rule {
  id: string;
  name: string;
  active: boolean;
  stage: RuleStage;
  priority: number;
  termination: RuleTermination;
  filter: Record<string, unknown>;
  actions: Record<string, unknown>[];
}

export type RuleStage = "Connect" | "RequestHeaders" | "RequestBody" | "ResponseHeaders" | "ResponseBody" | "WebSocketMessage";

export type RuleTermination = "Continue" | "Stop";

export interface RuleTransactionBeginRequest {
  rules: Rule[];
  ttl_secs?: number;
  note?: string;
}

export interface RuleTransactionInfo {
  transaction_id: string;
  rule_ids: string[];
  overwritten_rule_ids: string[];
  created_at_ms: number;
  expires_at_ms?: number | null;
  ttl_secs?: number | null;
  note?: string | null;
}

export interface RuleTransactionList {
  count: number;
  transactions: RuleTransactionInfo[];
}

export interface RuleTransactionRollback {
  transaction_id: string;
  removed_rule_ids: string[];
  restored_rule_ids: string[];
}

export interface ServerReplayRequest {
  match_method?: boolean;
  match_query?: boolean;
  temporary?: boolean;
  ttl_secs?: number;
  note?: string;
}

export interface ServerReplayResponse {
  rule_id: string;
  transaction_id?: string | null;
  temporary: boolean;
  ttl_secs?: number | null;
  flow_id: string;
  method: string;
  url: string;
  status: number;
}

export interface StatusBuckets {
  "2xx": number;
  "3xx": number;
  "4xx": number;
  "5xx": number;
  no_status: number;
}

export interface TlsPolicy {
  passthrough_hosts?: string[];
  drop_hosts?: string[];
  /** Optional path for opt-in NSS SSLKEYLOGFILE export (0600) */
  key_log_path?: string | null;
}

export interface TrafficAnalysis {
  total_flows: number;
  error_flows: number;
  error_rate: number;
  status_buckets: StatusBuckets;
  hosts: HostTrafficSummary[];
  top_failing_endpoints: EndpointTrafficStats[];
  slowest_endpoints: EndpointTrafficStats[];
}

export interface UpstreamTlsPolicy {
  verification?: UpstreamTlsVerification;
  client_certs?: ClientCertRule[];
}

export type UpstreamTlsVerification = {
  mode: "native_roots";
} | {
  mode: "custom_ca";
  path: string;
} | {
  mode: "insecure";
  reason: string;
};

export interface VersionInfo {
  engine_version: string;
  api_version: string;
  capabilities: string[];
}

export interface OpenApiRoute {
  readonly operationId: string;
  readonly method: string;
  readonly path: string;
}

export const OPENAPI_ROUTES = [
  { operationId: "getAudit", method: "GET", path: "/api/v1/audit" },
  { operationId: "shutdownDaemon", method: "POST", path: "/api/v1/daemon/shutdown" },
  { operationId: "streamEvents", method: "GET", path: "/api/v1/events" },
  { operationId: "searchFlows", method: "GET", path: "/api/v1/flows" },
  { operationId: "analyzeTraffic", method: "GET", path: "/api/v1/flows/analyze" },
  { operationId: "exportFlowsHar", method: "GET", path: "/api/v1/flows/export/har" },
  { operationId: "importFlowsHar", method: "POST", path: "/api/v1/flows/import/har" },
  { operationId: "getFlow", method: "GET", path: "/api/v1/flows/{id}" },
  { operationId: "getFlowEvents", method: "GET", path: "/api/v1/flows/{id}/events" },
  { operationId: "explainFlowRules", method: "POST", path: "/api/v1/flows/{id}/explain-rules" },
  { operationId: "getFlowHar", method: "GET", path: "/api/v1/flows/{id}/har" },
  { operationId: "inspectFlow", method: "GET", path: "/api/v1/flows/{id}/inspect" },
  { operationId: "replayFlow", method: "POST", path: "/api/v1/flows/{id}/replay" },
  { operationId: "serverReplayFlow", method: "POST", path: "/api/v1/flows/{id}/server-replay" },
  { operationId: "getFlowTrace", method: "GET", path: "/api/v1/flows/{id}/trace" },
  { operationId: "listIntercepts", method: "GET", path: "/api/v1/intercepts" },
  { operationId: "setIntercept", method: "POST", path: "/api/v1/intercepts" },
  { operationId: "resumeIntercept", method: "POST", path: "/api/v1/intercepts/{key}/resume" },
  { operationId: "listListeners", method: "GET", path: "/api/v1/listeners" },
  { operationId: "startListener", method: "POST", path: "/api/v1/listeners" },
  { operationId: "stopListener", method: "DELETE", path: "/api/v1/listeners/{id}" },
  { operationId: "getMetrics", method: "GET", path: "/api/v1/metrics" },
  { operationId: "getMetricsPrometheus", method: "GET", path: "/api/v1/metrics/prometheus" },
  { operationId: "quickMock", method: "POST", path: "/api/v1/mock" },
  { operationId: "getOpenApiSpec", method: "GET", path: "/api/v1/openapi.json" },
  { operationId: "getPolicy", method: "GET", path: "/api/v1/policy" },
  { operationId: "patchPolicy", method: "PATCH", path: "/api/v1/policy" },
  { operationId: "startProxy", method: "POST", path: "/api/v1/proxy/start" },
  { operationId: "getProxyStatus", method: "GET", path: "/api/v1/proxy/status" },
  { operationId: "stopProxy", method: "POST", path: "/api/v1/proxy/stop" },
  { operationId: "listRules", method: "GET", path: "/api/v1/rules" },
  { operationId: "putRule", method: "PUT", path: "/api/v1/rules" },
  { operationId: "listRuleTransactions", method: "GET", path: "/api/v1/rules/transactions" },
  { operationId: "beginRuleTransaction", method: "POST", path: "/api/v1/rules/transactions" },
  { operationId: "rollbackRuleTransaction", method: "DELETE", path: "/api/v1/rules/transactions/{id}" },
  { operationId: "commitRuleTransaction", method: "POST", path: "/api/v1/rules/transactions/{id}/commit" },
  { operationId: "deleteRule", method: "DELETE", path: "/api/v1/rules/{id}" },
  { operationId: "loadScript", method: "POST", path: "/api/v1/script" },
  { operationId: "getStatus", method: "GET", path: "/api/v1/status" },
  { operationId: "getVersion", method: "GET", path: "/api/v1/version" },
] as const satisfies readonly OpenApiRoute[];
