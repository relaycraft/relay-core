//! OpenAPI 3.1 specification endpoint (`GET /api/v1/openapi.json`, roadmap §17).
//!
//! Machine-readable contract for all `/api/v1/*` routes and core schemas. This document is the
//! single source of truth for `scripts/gen-openapi-types.mjs`, which generates
//! `webui/src/types/openapi.generated.ts` and is drift-checked in `scripts/ci-check.sh`.

use axum::{Json, Router, routing::get};
use serde_json::{Value, json};

/// Mount `GET /api/v1/openapi.json`.
pub fn router() -> Router {
    Router::new().route("/api/v1/openapi.json", get(handler))
}

const OPENAPI_TEMPLATE: &str = r##"{
  "openapi": "3.1.0",
  "info": {
    "title": "RelayCore HTTP API",
    "version": "0.0.0",
    "summary": "L7 traffic interception, semantic inspection, rules, replay, traffic analysis, and managed listener API",
    "license": { "name": "MIT" }
  },
  "servers": [
    { "url": "/", "description": "Current RelayCore daemon instance" }
  ],
  "security": [{ "bearerAuth": [] }],
  "tags": [
    { "name": "meta", "description": "Version, status, metrics, audit, and schema discovery" },
    { "name": "flows", "description": "Flow search, detail, traffic analysis, semantic inspection, HAR import/export, replay, and rule explain/trace" },
    { "name": "rules", "description": "Traffic rules, quick mock, and scoped temporary rule transactions" },
    { "name": "intercepts", "description": "Interactive breakpoints and resume actions" },
    { "name": "listeners", "description": "Managed forward and HTTP/HTTPS reverse proxy listeners" },
    { "name": "policy", "description": "Runtime proxy, TLS passthrough/key-log, upstream mTLS, redaction, and retention policy" },
    { "name": "proxy", "description": "Primary proxy lifecycle and daemon control" },
    { "name": "events", "description": "Real-time Server-Sent Events stream" },
    { "name": "scripts", "description": "Dynamic Deno/V8 script loading" }
  ],
  "components": {
    "securitySchemes": {
      "bearerAuth": {
        "type": "http",
        "scheme": "bearer",
        "description": "Optional bearer token configured via HttpApiConfig::with_bearer_token (also accepted via relay_core_token cookie)."
      }
    },
    "schemas": {
      "VersionInfo": {
        "type": "object",
        "required": ["engine_version", "api_version", "capabilities"],
        "properties": {
          "engine_version": { "type": "string" },
          "api_version": { "type": "string" },
          "capabilities": { "type": "array", "items": { "type": "string" } }
        }
      },
      "LifecyclePhase": {
        "type": "string",
        "enum": ["Created", "Starting", "Running", "Stopping", "Stopped", "Failed"]
      },
      "CoreStatusSnapshot": {
        "type": "object",
        "required": ["phase", "running", "port", "uptime", "last_error"],
        "properties": {
          "phase": { "$ref": "#/components/schemas/LifecyclePhase" },
          "running": { "type": "boolean" },
          "port": { "type": ["integer", "null"] },
          "uptime": { "type": ["integer", "null"] },
          "last_error": { "type": ["string", "null"] }
        }
      },
      "CoreMetrics": {
        "type": "object",
        "required": [
          "flows_total",
          "flows_in_memory",
          "flows_dropped",
          "intercepts_pending",
          "ws_pending_messages",
          "rule_exec_errors",
          "audit_events_total",
          "audit_events_failed",
          "proxy_http_request_total"
        ],
        "properties": {
          "flows_total": { "type": "integer" },
          "flows_in_memory": { "type": "integer" },
          "flows_dropped": { "type": "integer" },
          "intercepts_pending": { "type": "integer" },
          "ws_pending_messages": { "type": "integer" },
          "oldest_intercept_age_ms": { "type": ["integer", "null"] },
          "oldest_ws_message_age_ms": { "type": ["integer", "null"] },
          "rule_exec_errors": { "type": "integer" },
          "audit_events_total": { "type": "integer" },
          "audit_events_failed": { "type": "integer" },
          "flow_events_lagged_total": { "type": "integer" },
          "audit_events_lagged_total": { "type": "integer" },
          "proxy_body_degraded_total": { "type": "integer" },
          "proxy_http_request_total": { "type": "integer" },
          "proxy_sandbox_reject_total": { "type": "integer" },
          "proxy_invalid_status_total": { "type": "integer" },
          "proxy_stream_mode_tap_total": { "type": "integer" },
          "proxy_stream_mode_degrade_total": { "type": "integer" }
        }
      },
      "FlowSummary": {
        "type": "object",
        "required": [
          "id",
          "method",
          "url",
          "host",
          "path",
          "status",
          "duration_ms",
          "tags",
          "start_time_ms",
          "has_error",
          "is_websocket"
        ],
        "properties": {
          "id": { "type": "string" },
          "method": { "type": "string" },
          "url": { "type": "string" },
          "host": { "type": "string" },
          "path": { "type": "string" },
          "status": { "type": ["integer", "null"] },
          "duration_ms": { "type": ["integer", "null"] },
          "tags": { "type": "array", "items": { "type": "string" } },
          "start_time_ms": { "type": "integer" },
          "has_error": { "type": "boolean" },
          "is_websocket": { "type": "boolean" },
          "grpc_status": { "type": ["integer", "null"] },
          "grpc_message": { "type": ["string", "null"] }
        }
      },
      "FlowPage": {
        "type": "object",
        "required": ["items", "returned", "limit", "offset"],
        "properties": {
          "items": { "type": "array", "items": { "$ref": "#/components/schemas/FlowSummary" } },
          "returned": { "type": "integer" },
          "limit": { "type": "integer" },
          "offset": { "type": "integer" }
        }
      },
      "StatusBuckets": {
        "type": "object",
        "required": ["2xx", "3xx", "4xx", "5xx", "no_status"],
        "properties": {
          "2xx": { "type": "integer" },
          "3xx": { "type": "integer" },
          "4xx": { "type": "integer" },
          "5xx": { "type": "integer" },
          "no_status": { "type": "integer" }
        }
      },
      "HostTrafficSummary": {
        "type": "object",
        "required": ["host", "count", "error_count"],
        "properties": {
          "host": { "type": "string" },
          "count": { "type": "integer" },
          "error_count": { "type": "integer" }
        }
      },
      "EndpointTrafficStats": {
        "type": "object",
        "required": [
          "method",
          "host",
          "path_template",
          "count",
          "error_count",
          "error_rate",
          "status_counts",
          "sample_flow_id"
        ],
        "properties": {
          "method": { "type": "string" },
          "host": { "type": "string" },
          "path_template": { "type": "string" },
          "count": { "type": "integer" },
          "error_count": { "type": "integer" },
          "error_rate": { "type": "number" },
          "p50_ms": { "type": ["integer", "null"] },
          "p95_ms": { "type": ["integer", "null"] },
          "max_ms": { "type": ["integer", "null"] },
          "status_counts": { "type": "object", "additionalProperties": { "type": "integer" } },
          "sample_flow_id": { "type": "string" },
          "sample_error_flow_id": { "type": ["string", "null"] }
        }
      },
      "TrafficAnalysis": {
        "type": "object",
        "required": [
          "total_flows",
          "error_flows",
          "error_rate",
          "status_buckets",
          "hosts",
          "top_failing_endpoints",
          "slowest_endpoints"
        ],
        "properties": {
          "total_flows": { "type": "integer" },
          "error_flows": { "type": "integer" },
          "error_rate": { "type": "number" },
          "status_buckets": { "$ref": "#/components/schemas/StatusBuckets" },
          "hosts": { "type": "array", "items": { "$ref": "#/components/schemas/HostTrafficSummary" } },
          "top_failing_endpoints": { "type": "array", "items": { "$ref": "#/components/schemas/EndpointTrafficStats" } },
          "slowest_endpoints": { "type": "array", "items": { "$ref": "#/components/schemas/EndpointTrafficStats" } }
        }
      },
      "HarImportSummary": {
        "type": "object",
        "required": ["imported", "skipped", "flow_ids"],
        "properties": {
          "imported": { "type": "integer" },
          "skipped": { "type": "integer" },
          "flow_ids": { "type": "array", "items": { "type": "string" } },
          "warnings": { "type": "array", "items": { "type": "string" } }
        }
      },
      "HeaderChange": {
        "type": "object",
        "required": ["name", "before", "after"],
        "properties": {
          "name": { "type": "string" },
          "before": { "type": "array", "items": { "type": "string" } },
          "after": { "type": "array", "items": { "type": "string" } }
        }
      },
      "HttpRequestDiff": {
        "type": "object",
        "required": ["body_changed"],
        "properties": {
          "method_changed": { "type": ["array", "null"], "items": { "type": "string" } },
          "url_changed": { "type": ["array", "null"], "items": { "type": "string" } },
          "headers_added": { "type": "array", "items": { "type": "array", "items": { "type": "string" } } },
          "headers_removed": { "type": "array", "items": { "type": "array", "items": { "type": "string" } } },
          "headers_changed": { "type": "array", "items": { "$ref": "#/components/schemas/HeaderChange" } },
          "body_changed": { "type": "boolean" },
          "body_before_preview": { "type": ["string", "null"] },
          "body_after_preview": { "type": ["string", "null"] }
        }
      },
      "HttpResponseDiff": {
        "type": "object",
        "required": ["body_changed"],
        "properties": {
          "status_changed": { "type": ["array", "null"], "items": { "type": ["integer", "null"] } },
          "headers_added": { "type": "array", "items": { "type": "array", "items": { "type": "string" } } },
          "headers_removed": { "type": "array", "items": { "type": "array", "items": { "type": "string" } } },
          "headers_changed": { "type": "array", "items": { "$ref": "#/components/schemas/HeaderChange" } },
          "body_changed": { "type": "boolean" },
          "body_before_preview": { "type": ["string", "null"] },
          "body_after_preview": { "type": ["string", "null"] }
        }
      },
      "FlowMutationDiff": {
        "type": "object",
        "required": ["flow_id", "dry_run", "has_changes", "terminated"],
        "properties": {
          "flow_id": { "type": "string" },
          "dry_run": { "type": "boolean" },
          "has_changes": { "type": "boolean" },
          "matched_rules": { "type": "array", "items": { "type": "string" } },
          "terminated": { "type": "boolean" },
          "terminated_by": { "type": ["string", "null"] },
          "termination_reason": { "type": ["string", "null"] },
          "request": { "$ref": "#/components/schemas/HttpRequestDiff" },
          "response": { "$ref": "#/components/schemas/HttpResponseDiff" },
          "tags_added": { "type": "array", "items": { "type": "string" } },
          "tags_removed": { "type": "array", "items": { "type": "string" } }
        }
      },
      "ServerReplayRequest": {
        "type": "object",
        "properties": {
          "match_method": { "type": "boolean", "default": true },
          "match_query": { "type": "boolean", "default": false },
          "temporary": { "type": "boolean", "default": true },
          "ttl_secs": { "type": "integer", "default": 300 },
          "note": { "type": "string" }
        }
      },
      "ServerReplayResponse": {
        "type": "object",
        "required": ["rule_id", "temporary", "flow_id", "method", "url", "status"],
        "properties": {
          "rule_id": { "type": "string" },
          "transaction_id": { "type": ["string", "null"] },
          "temporary": { "type": "boolean" },
          "ttl_secs": { "type": ["integer", "null"] },
          "flow_id": { "type": "string" },
          "method": { "type": "string" },
          "url": { "type": "string" },
          "status": { "type": "integer" }
        }
      },
      "RuleStage": {
        "type": "string",
        "enum": [
          "Connect",
          "RequestHeaders",
          "RequestBody",
          "ResponseHeaders",
          "ResponseBody",
          "WebSocketMessage"
        ]
      },
      "RuleTermination": {
        "type": "string",
        "enum": ["Continue", "Stop"]
      },
      "Rule": {
        "type": "object",
        "required": ["id", "name", "active", "stage", "priority", "termination", "filter", "actions"],
        "properties": {
          "id": { "type": "string" },
          "name": { "type": "string" },
          "active": { "type": "boolean" },
          "stage": { "$ref": "#/components/schemas/RuleStage" },
          "priority": { "type": "integer" },
          "termination": { "$ref": "#/components/schemas/RuleTermination" },
          "filter": { "type": "object" },
          "actions": { "type": "array", "items": { "type": "object" } }
        }
      },
      "RuleTransactionBeginRequest": {
        "type": "object",
        "required": ["rules"],
        "properties": {
          "rules": { "type": "array", "items": { "$ref": "#/components/schemas/Rule" } },
          "ttl_secs": { "type": "integer", "minimum": 1 },
          "note": { "type": "string" }
        }
      },
      "RuleTransactionInfo": {
        "type": "object",
        "required": ["transaction_id", "rule_ids", "overwritten_rule_ids", "created_at_ms"],
        "properties": {
          "transaction_id": { "type": "string" },
          "rule_ids": { "type": "array", "items": { "type": "string" } },
          "overwritten_rule_ids": { "type": "array", "items": { "type": "string" } },
          "created_at_ms": { "type": "integer" },
          "expires_at_ms": { "type": ["integer", "null"] },
          "ttl_secs": { "type": ["integer", "null"] },
          "note": { "type": ["string", "null"] }
        }
      },
      "RuleTransactionList": {
        "type": "object",
        "required": ["count", "transactions"],
        "properties": {
          "count": { "type": "integer" },
          "transactions": { "type": "array", "items": { "$ref": "#/components/schemas/RuleTransactionInfo" } }
        }
      },
      "RuleTransactionRollback": {
        "type": "object",
        "required": ["transaction_id", "removed_rule_ids", "restored_rule_ids"],
        "properties": {
          "transaction_id": { "type": "string" },
          "removed_rule_ids": { "type": "array", "items": { "type": "string" } },
          "restored_rule_ids": { "type": "array", "items": { "type": "string" } }
        }
      },
      "InterceptItem": {
        "type": "object",
        "required": ["key", "flow_id", "phase", "url", "method", "created_at_ms"],
        "properties": {
          "key": { "type": "string" },
          "flow_id": { "type": "string" },
          "phase": { "type": "string" },
          "url": { "type": "string" },
          "method": { "type": "string" },
          "created_at_ms": { "type": "integer" }
        }
      },
      "CoreInterceptSnapshot": {
        "type": "object",
        "required": ["pending_count", "ws_pending_count"],
        "properties": {
          "pending_count": { "type": "integer" },
          "ws_pending_count": { "type": "integer" },
          "items": { "type": "array", "items": { "$ref": "#/components/schemas/InterceptItem" } }
        }
      },
      "ClientCertRule": {
        "type": "object",
        "required": ["host", "cert_path", "key_path"],
        "properties": {
          "host": { "type": "string", "description": "Exact host, IP, '*.example.com', or '*'" },
          "cert_path": { "type": "string", "description": "Path to PEM client certificate chain" },
          "key_path": { "type": "string", "description": "Path to PEM client private key" }
        }
      },
      "TlsPolicy": {
        "type": "object",
        "properties": {
          "passthrough_hosts": { "type": "array", "items": { "type": "string" } },
          "drop_hosts": { "type": "array", "items": { "type": "string" } },
          "key_log_path": { "type": ["string", "null"], "description": "Optional path for opt-in NSS SSLKEYLOGFILE export (0600)" }
        }
      },
      "UpstreamTlsVerification": {
        "oneOf": [
          {
            "type": "object",
            "required": ["mode"],
            "properties": { "mode": { "type": "string", "enum": ["native_roots"] } }
          },
          {
            "type": "object",
            "required": ["mode", "path"],
            "properties": {
              "mode": { "type": "string", "enum": ["custom_ca"] },
              "path": { "type": "string" }
            }
          },
          {
            "type": "object",
            "required": ["mode", "reason"],
            "properties": {
              "mode": { "type": "string", "enum": ["insecure"] },
              "reason": { "type": "string" }
            }
          }
        ]
      },
      "UpstreamTlsPolicy": {
        "type": "object",
        "properties": {
          "verification": { "$ref": "#/components/schemas/UpstreamTlsVerification" },
          "client_certs": {
            "type": "array",
            "items": { "$ref": "#/components/schemas/ClientCertRule" }
          }
        }
      },
      "RedactionPolicy": {
        "type": "object",
        "required": ["enabled", "sensitive_header_names", "sensitive_query_keys", "redact_bodies"],
        "properties": {
          "enabled": { "type": "boolean" },
          "sensitive_header_names": { "type": "array", "items": { "type": "string" } },
          "sensitive_query_keys": { "type": "array", "items": { "type": "string" } },
          "redact_bodies": { "type": "boolean" }
        }
      },
      "RetentionPolicy": {
        "type": "object",
        "properties": {
          "max_flows": { "type": ["integer", "null"] },
          "max_age_secs": { "type": ["integer", "null"] },
          "max_audit_events": { "type": ["integer", "null"] }
        }
      },
      "ListenerMode": {
        "oneOf": [
          {
            "type": "object",
            "required": ["type"],
            "properties": { "type": { "type": "string", "enum": ["forward"] } }
          },
          {
            "type": "object",
            "required": ["type", "upstream"],
            "properties": {
              "type": { "type": "string", "enum": ["reverse"] },
              "upstream": { "type": "string" },
              "preserve_host": { "type": "boolean" },
              "tls": { "type": "boolean" },
              "tls_domain": { "type": ["string", "null"] },
              "tls_cert": { "type": ["string", "null"] },
              "tls_key": { "type": ["string", "null"] }
            }
          }
        ]
      },
      "ListenerState": {
        "type": "string",
        "enum": ["running", "stopped", "failed"]
      },
      "ListenerStartRequest": {
        "type": "object",
        "required": ["id", "port", "mode"],
        "properties": {
          "id": { "type": "string" },
          "port": { "type": "integer", "minimum": 0, "maximum": 65535 },
          "mode": { "$ref": "#/components/schemas/ListenerMode" },
          "ca_cert": { "type": ["string", "null"] },
          "ca_key": { "type": ["string", "null"] }
        }
      },
      "ListenerStatus": {
        "type": "object",
        "required": ["id", "port", "mode", "state"],
        "properties": {
          "id": { "type": "string" },
          "port": { "type": "integer" },
          "mode": { "$ref": "#/components/schemas/ListenerMode" },
          "state": { "$ref": "#/components/schemas/ListenerState" },
          "error": { "type": ["string", "null"] }
        }
      }
    }
  },
  "paths": {
    "/api/v1/openapi.json": {
      "get": {
        "tags": ["meta"],
        "operationId": "getOpenApiSpec",
        "summary": "Return this OpenAPI 3.1.0 specification document",
        "responses": { "200": { "description": "OpenAPI 3.1.0 JSON document" } }
      }
    },
    "/api/v1/version": {
      "get": {
        "tags": ["meta"],
        "operationId": "getVersion",
        "summary": "Return engine version, API version, and enabled capabilities",
        "responses": {
          "200": {
            "description": "Version metadata",
            "content": { "application/json": { "schema": { "$ref": "#/components/schemas/VersionInfo" } } }
          }
        }
      }
    },
    "/api/v1/status": {
      "get": {
        "tags": ["meta"],
        "operationId": "getStatus",
        "summary": "Return runtime status snapshot",
        "responses": {
          "200": {
            "description": "CoreStatusSnapshot",
            "content": { "application/json": { "schema": { "$ref": "#/components/schemas/CoreStatusSnapshot" } } }
          }
        }
      }
    },
    "/api/v1/metrics": {
      "get": {
        "tags": ["meta"],
        "operationId": "getMetrics",
        "summary": "Return engine metrics in JSON",
        "responses": {
          "200": {
            "description": "CoreMetrics",
            "content": { "application/json": { "schema": { "$ref": "#/components/schemas/CoreMetrics" } } }
          }
        }
      }
    },
    "/api/v1/metrics/prometheus": {
      "get": {
        "tags": ["meta"],
        "operationId": "getMetricsPrometheus",
        "summary": "Return engine metrics in Prometheus text exposition format",
        "responses": { "200": { "description": "text/plain Prometheus metrics" } }
      }
    },
    "/api/v1/audit": {
      "get": {
        "tags": ["meta"],
        "operationId": "getAudit",
        "summary": "Query runtime audit events",
        "responses": { "200": { "description": "CoreAuditSnapshot" } }
      }
    },
    "/api/v1/events": {
      "get": {
        "tags": ["events"],
        "operationId": "streamEvents",
        "summary": "Stream real-time flow and engine updates over Server-Sent Events",
        "responses": { "200": { "description": "text/event-stream" } }
      }
    },
    "/api/v1/flows": {
      "get": {
        "tags": ["flows"],
        "operationId": "searchFlows",
        "summary": "Search and paginate captured flows",
        "parameters": [
          { "name": "q", "in": "query", "schema": { "type": "string" } },
          { "name": "host", "in": "query", "schema": { "type": "string" } },
          { "name": "method", "in": "query", "schema": { "type": "string" } },
          { "name": "status", "in": "query", "schema": { "type": "integer" } },
          { "name": "limit", "in": "query", "schema": { "type": "integer" } },
          { "name": "offset", "in": "query", "schema": { "type": "integer" } }
        ],
        "responses": {
          "200": {
            "description": "FlowPage",
            "content": { "application/json": { "schema": { "$ref": "#/components/schemas/FlowPage" } } }
          }
        }
      }
    },
    "/api/v1/flows/analyze": {
      "get": {
        "tags": ["flows"],
        "operationId": "analyzeTraffic",
        "summary": "Cluster captured traffic by normalized endpoint template, error rates, status buckets, and p50/p95/max latencies",
        "parameters": [
          { "name": "host", "in": "query", "schema": { "type": "string" } },
          { "name": "path_contains", "in": "query", "schema": { "type": "string" } },
          { "name": "limit", "in": "query", "schema": { "type": "integer" } },
          { "name": "top_n", "in": "query", "schema": { "type": "integer" } }
        ],
        "responses": {
          "200": {
            "description": "TrafficAnalysis",
            "content": { "application/json": { "schema": { "$ref": "#/components/schemas/TrafficAnalysis" } } }
          }
        }
      }
    },
    "/api/v1/flows/export/har": {
      "get": {
        "tags": ["flows"],
        "operationId": "exportFlowsHar",
        "summary": "Export matching flows as HAR 1.2 JSON",
        "responses": { "200": { "description": "HAR 1.2 archive" } }
      }
    },
    "/api/v1/flows/import/har": {
      "post": {
        "tags": ["flows"],
        "operationId": "importFlowsHar",
        "summary": "Import HTTP flows from a HAR 1.2 JSON document into the capture store",
        "requestBody": {
          "required": true,
          "content": { "application/json": { "schema": { "type": "object" } } }
        },
        "responses": {
          "201": {
            "description": "HarImportSummary",
            "content": { "application/json": { "schema": { "$ref": "#/components/schemas/HarImportSummary" } } }
          },
          "400": { "description": "Invalid HAR 1.2 payload" }
        }
      }
    },
    "/api/v1/flows/{id}": {
      "get": {
        "tags": ["flows"],
        "operationId": "getFlow",
        "summary": "Retrieve full captured flow detail by ID",
        "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string" } }],
        "responses": {
          "200": { "description": "Flow detail" },
          "404": { "description": "Flow not found" }
        }
      }
    },
    "/api/v1/flows/{id}/inspect": {
      "get": {
        "tags": ["flows"],
        "operationId": "inspectFlow",
        "summary": "Read-time semantic body and WebSocket frame inspection (GraphQL, JSON, MessagePack, CBOR, XML, Form, Multipart, gRPC, Socket.IO)",
        "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string" } }],
        "responses": {
          "200": { "description": "FlowInspection" },
          "404": { "description": "Flow not found" }
        }
      }
    },
    "/api/v1/flows/{id}/explain-rules": {
      "post": {
        "tags": ["flows"],
        "operationId": "explainFlowRules",
        "summary": "Dry-run active or candidate rules against a captured flow and return a before/after mutation diff",
        "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string" } }],
        "responses": {
          "200": {
            "description": "FlowMutationDiff",
            "content": { "application/json": { "schema": { "$ref": "#/components/schemas/FlowMutationDiff" } } }
          },
          "404": { "description": "Flow not found" }
        }
      }
    },
    "/api/v1/flows/{id}/trace": {
      "get": {
        "tags": ["flows"],
        "operationId": "getFlowTrace",
        "summary": "Get rule execution trace for a flow",
        "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string" } }],
        "responses": { "200": { "description": "FlowRuleTrace" } }
      }
    },
    "/api/v1/flows/{id}/events": {
      "get": {
        "tags": ["flows"],
        "operationId": "getFlowEvents",
        "summary": "Replay ordered lifecycle events for a flow",
        "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string" } }],
        "responses": { "200": { "description": "Ordered flow events" } }
      }
    },
    "/api/v1/flows/{id}/har": {
      "get": {
        "tags": ["flows"],
        "operationId": "getFlowHar",
        "summary": "Export a single flow as HAR 1.2",
        "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string" } }],
        "responses": { "200": { "description": "HAR 1.2 archive" } }
      }
    },
    "/api/v1/flows/{id}/replay": {
      "post": {
        "tags": ["flows"],
        "operationId": "replayFlow",
        "summary": "Client-side replay of a captured HTTP request",
        "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string" } }],
        "responses": { "200": { "description": "Replay result" } }
      }
    },
    "/api/v1/flows/{id}/server-replay": {
      "post": {
        "tags": ["flows"],
        "operationId": "serverReplayFlow",
        "summary": "Install a mock rule that replays a captured flow's response for matching future requests",
        "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string" } }],
        "requestBody": {
          "content": {
            "application/json": { "schema": { "$ref": "#/components/schemas/ServerReplayRequest" } }
          }
        },
        "responses": {
          "201": {
            "description": "Installed server-replay rule",
            "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ServerReplayResponse" } } }
          }
        }
      }
    },
    "/api/v1/rules": {
      "get": {
        "tags": ["rules"],
        "operationId": "listRules",
        "summary": "List active traffic rules",
        "responses": {
          "200": {
            "description": "Rule list",
            "content": { "application/json": { "schema": { "type": "array", "items": { "$ref": "#/components/schemas/Rule" } } } }
          }
        }
      },
      "put": {
        "tags": ["rules"],
        "operationId": "putRule",
        "summary": "Create or replace a traffic rule",
        "requestBody": {
          "required": true,
          "content": { "application/json": { "schema": { "$ref": "#/components/schemas/Rule" } } }
        },
        "responses": {
          "200": {
            "description": "Stored rule",
            "content": { "application/json": { "schema": { "$ref": "#/components/schemas/Rule" } } }
          }
        }
      }
    },
    "/api/v1/rules/{id}": {
      "delete": {
        "tags": ["rules"],
        "operationId": "deleteRule",
        "summary": "Delete a traffic rule by ID",
        "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string" } }],
        "responses": { "200": { "description": "Deleted" } }
      }
    },
    "/api/v1/rules/transactions": {
      "get": {
        "tags": ["rules"],
        "operationId": "listRuleTransactions",
        "summary": "List active temporary rule transactions",
        "responses": {
          "200": {
            "description": "RuleTransactionList",
            "content": { "application/json": { "schema": { "$ref": "#/components/schemas/RuleTransactionList" } } }
          }
        }
      },
      "post": {
        "tags": ["rules"],
        "operationId": "beginRuleTransaction",
        "summary": "Apply temporary rules with automatic TTL rollback",
        "requestBody": {
          "required": true,
          "content": {
            "application/json": { "schema": { "$ref": "#/components/schemas/RuleTransactionBeginRequest" } }
          }
        },
        "responses": {
          "201": {
            "description": "RuleTransactionInfo",
            "content": { "application/json": { "schema": { "$ref": "#/components/schemas/RuleTransactionInfo" } } }
          }
        }
      }
    },
    "/api/v1/rules/transactions/{id}": {
      "delete": {
        "tags": ["rules"],
        "operationId": "rollbackRuleTransaction",
        "summary": "Roll back a temporary rule transaction immediately",
        "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string" } }],
        "responses": {
          "200": {
            "description": "RuleTransactionRollback",
            "content": { "application/json": { "schema": { "$ref": "#/components/schemas/RuleTransactionRollback" } } }
          }
        }
      }
    },
    "/api/v1/rules/transactions/{id}/commit": {
      "post": {
        "tags": ["rules"],
        "operationId": "commitRuleTransaction",
        "summary": "Promote a temporary rule transaction to permanent rules",
        "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string" } }],
        "responses": {
          "200": {
            "description": "RuleTransactionInfo",
            "content": { "application/json": { "schema": { "$ref": "#/components/schemas/RuleTransactionInfo" } } }
          }
        }
      }
    },
    "/api/v1/mock": {
      "post": {
        "tags": ["rules"],
        "operationId": "quickMock",
        "summary": "Install a quick HTTP mock rule by URL pattern",
        "responses": { "200": { "description": "Created mock rule" } }
      }
    },
    "/api/v1/intercepts": {
      "get": {
        "tags": ["intercepts"],
        "operationId": "listIntercepts",
        "summary": "List breakpoint patterns and currently paused flows",
        "responses": {
          "200": {
            "description": "CoreInterceptSnapshot",
            "content": { "application/json": { "schema": { "$ref": "#/components/schemas/CoreInterceptSnapshot" } } }
          }
        }
      },
      "post": {
        "tags": ["intercepts"],
        "operationId": "setIntercept",
        "summary": "Register an interactive breakpoint pattern",
        "responses": { "200": { "description": "Registered" } }
      }
    },
    "/api/v1/intercepts/{key}/resume": {
      "post": {
        "tags": ["intercepts"],
        "operationId": "resumeIntercept",
        "summary": "Resume, drop, or reject a paused flow with optional modifications",
        "parameters": [{ "name": "key", "in": "path", "required": true, "schema": { "type": "string" } }],
        "responses": { "200": { "description": "Resumed" } }
      }
    },
    "/api/v1/listeners": {
      "get": {
        "tags": ["listeners"],
        "operationId": "listListeners",
        "summary": "List managed forward and reverse proxy listeners",
        "responses": {
          "200": {
            "description": "ListenerStatus array",
            "content": { "application/json": { "schema": { "type": "array", "items": { "$ref": "#/components/schemas/ListenerStatus" } } } }
          }
        }
      },
      "post": {
        "tags": ["listeners"],
        "operationId": "startListener",
        "summary": "Start a managed forward or HTTP/HTTPS reverse proxy listener",
        "requestBody": {
          "required": true,
          "content": {
            "application/json": { "schema": { "$ref": "#/components/schemas/ListenerStartRequest" } }
          }
        },
        "responses": {
          "201": {
            "description": "ListenerStatus",
            "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ListenerStatus" } } }
          },
          "400": { "description": "Invalid listener configuration" },
          "409": { "description": "Listener ID or port conflict" }
        }
      }
    },
    "/api/v1/listeners/{id}": {
      "delete": {
        "tags": ["listeners"],
        "operationId": "stopListener",
        "summary": "Stop a managed listener by ID",
        "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string" } }],
        "responses": {
          "200": {
            "description": "Stopped ListenerStatus",
            "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ListenerStatus" } } }
          },
          "404": { "description": "Listener not found" }
        }
      }
    },
    "/api/v1/policy": {
      "get": {
        "tags": ["policy"],
        "operationId": "getPolicy",
        "summary": "Return the active ProxyPolicy",
        "responses": { "200": { "description": "ProxyPolicy" } }
      },
      "patch": {
        "tags": ["policy"],
        "operationId": "patchPolicy",
        "summary": "Partially update ProxyPolicy (redaction, TLS passthrough/key-log, upstream TLS/mTLS, upstream proxy, retention)",
        "responses": {
          "200": { "description": "Updated ProxyPolicy" },
          "400": { "description": "Validation error" }
        }
      }
    },
    "/api/v1/proxy/status": {
      "get": {
        "tags": ["proxy"],
        "operationId": "getProxyStatus",
        "summary": "Return primary proxy listener status",
        "responses": { "200": { "description": "Proxy status" } }
      }
    },
    "/api/v1/proxy/start": {
      "post": {
        "tags": ["proxy"],
        "operationId": "startProxy",
        "summary": "Start the primary proxy listener",
        "responses": { "200": { "description": "Started" } }
      }
    },
    "/api/v1/proxy/stop": {
      "post": {
        "tags": ["proxy"],
        "operationId": "stopProxy",
        "summary": "Stop the primary proxy listener",
        "responses": { "200": { "description": "Stopped" } }
      }
    },
    "/api/v1/daemon/shutdown": {
      "post": {
        "tags": ["proxy"],
        "operationId": "shutdownDaemon",
        "summary": "Request graceful daemon shutdown",
        "responses": { "202": { "description": "Shutdown scheduled" } }
      }
    },
    "/api/v1/script": {
      "post": {
        "tags": ["scripts"],
        "operationId": "loadScript",
        "summary": "Load or replace an active interception script (requires script feature)",
        "responses": { "200": { "description": "Script loaded" } }
      }
    }
  }
}"##;

/// Build the OpenAPI 3.1.0 document describing the RelayCore HTTP API.
pub fn openapi_document() -> Value {
    let mut doc: Value = serde_json::from_str(OPENAPI_TEMPLATE)
        .expect("embedded OpenAPI 3.1 template is valid JSON");
    if let Some(info) = doc.get_mut("info").and_then(Value::as_object_mut) {
        info.insert("version".to_string(), json!(env!("CARGO_PKG_VERSION")));
    }
    doc
}

async fn handler() -> Json<Value> {
    Json(openapi_document())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn collect_refs<'a>(value: &'a Value, out: &mut Vec<&'a str>) {
        match value {
            Value::Object(map) => {
                if let Some(r) = map.get("$ref").and_then(Value::as_str) {
                    out.push(r);
                }
                for v in map.values() {
                    collect_refs(v, out);
                }
            }
            Value::Array(arr) => {
                for v in arr {
                    collect_refs(v, out);
                }
            }
            _ => {}
        }
    }

    #[test]
    fn openapi_document_has_valid_schemas_and_resolved_refs() {
        let doc = openapi_document();
        assert_eq!(doc["openapi"], "3.1.0");
        assert_eq!(doc["info"]["version"], env!("CARGO_PKG_VERSION"));
        assert!(doc["paths"]["/api/v1/flows/analyze"].is_object());
        assert!(doc["paths"]["/api/v1/flows/import/har"].is_object());

        let schemas = doc["components"]["schemas"]
            .as_object()
            .expect("components.schemas object");
        assert!(schemas.contains_key("TrafficAnalysis"));
        assert!(schemas.contains_key("HarImportSummary"));
        assert!(schemas.contains_key("TlsPolicy"));
        assert!(schemas.contains_key("ListenerStatus"));

        let mut refs = Vec::new();
        collect_refs(&doc, &mut refs);
        assert!(!refs.is_empty());
        for r in refs {
            let name = r
                .strip_prefix("#/components/schemas/")
                .unwrap_or_else(|| panic!("unexpected $ref format: {r}"));
            assert!(
                schemas.contains_key(name),
                "dangling $ref '{r}': schema '{name}' missing"
            );
        }
    }
}
