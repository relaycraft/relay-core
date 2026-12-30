//! OpenAPI 3.1 specification endpoint (`GET /api/v1/openapi.json`, roadmap §17).
//!
//! Machine-readable contract for all `/api/v1/*` routes so SDKs, CLI generators, agents, and
//! external tools can discover RelayCore's HTTP surface without scraping source code.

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
    "summary": "L7 traffic interception, semantic inspection, rules, replay, and managed listener API",
    "license": { "name": "MIT" }
  },
  "servers": [
    { "url": "/", "description": "Current RelayCore daemon instance" }
  ],
  "security": [{ "bearerAuth": [] }],
  "tags": [
    { "name": "meta", "description": "Version, status, metrics, audit, and schema discovery" },
    { "name": "flows", "description": "Flow search, detail, semantic inspection, HAR export, replay, and rule explain/trace" },
    { "name": "rules", "description": "Traffic rules, quick mock, and scoped temporary rule transactions" },
    { "name": "intercepts", "description": "Interactive breakpoints and resume actions" },
    { "name": "listeners", "description": "Managed forward and HTTP/HTTPS reverse proxy listeners" },
    { "name": "policy", "description": "Runtime proxy, TLS passthrough, upstream mTLS, redaction, and retention policy" },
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
      "ClientCertRule": {
        "type": "object",
        "required": ["host", "cert_path", "key_path"],
        "properties": {
          "host": { "type": "string", "description": "Exact host, IP, '*.example.com', or '*'" },
          "cert_path": { "type": "string", "description": "Path to PEM client certificate chain" },
          "key_path": { "type": "string", "description": "Path to PEM client private key" }
        }
      },
      "UpstreamTlsPolicy": {
        "type": "object",
        "properties": {
          "verification": {
            "type": "object",
            "description": "native_roots | custom_ca { path } | insecure { reason }"
          },
          "client_certs": {
            "type": "array",
            "items": { "$ref": "#/components/schemas/ClientCertRule" }
          }
        }
      },
      "ListenerStartRequest": {
        "type": "object",
        "required": ["id", "port", "mode"],
        "properties": {
          "id": { "type": "string" },
          "port": { "type": "integer", "minimum": 0, "maximum": 65535 },
          "mode": {
            "type": "object",
            "description": "{ type: 'forward' } or { type: 'reverse', upstream, preserve_host?, tls?, tls_domain?, tls_cert?, tls_key? }"
          }
        }
      },
      "RuleTransactionBeginRequest": {
        "type": "object",
        "required": ["rules"],
        "properties": {
          "rules": { "type": "array", "items": { "type": "object" } },
          "ttl_secs": { "type": "integer", "minimum": 1 },
          "note": { "type": "string" }
        }
      },
      "ServerReplayRequest": {
        "type": "object",
        "properties": {
          "match_method": { "type": "boolean", "default": true },
          "match_query": { "type": "boolean", "default": false },
          "temporary": { "type": "boolean", "default": true },
          "ttl_secs": { "type": "integer", "default": 300 }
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
        "responses": { "200": { "description": "Version metadata" } }
      }
    },
    "/api/v1/status": {
      "get": {
        "tags": ["meta"],
        "operationId": "getStatus",
        "summary": "Return runtime status snapshot",
        "responses": { "200": { "description": "CoreStatusSnapshot" } }
      }
    },
    "/api/v1/metrics": {
      "get": {
        "tags": ["meta"],
        "operationId": "getMetrics",
        "summary": "Return engine metrics in JSON",
        "responses": { "200": { "description": "CoreMetrics" } }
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
          { "name": "cursor", "in": "query", "schema": { "type": "string" } }
        ],
        "responses": { "200": { "description": "FlowPage" } }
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
          "201": { "description": "HarImportSummary" },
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
          "200": { "description": "FlowMutationDiff" },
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
        "responses": { "201": { "description": "Installed server-replay rule" } }
      }
    },
    "/api/v1/rules": {
      "get": {
        "tags": ["rules"],
        "operationId": "listRules",
        "summary": "List active traffic rules",
        "responses": { "200": { "description": "Rule list" } }
      },
      "put": {
        "tags": ["rules"],
        "operationId": "putRule",
        "summary": "Create or replace a traffic rule",
        "responses": { "200": { "description": "Stored rule" } }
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
        "responses": { "200": { "description": "RuleTransactionList" } }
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
        "responses": { "201": { "description": "RuleTransactionInfo" } }
      }
    },
    "/api/v1/rules/transactions/{id}": {
      "delete": {
        "tags": ["rules"],
        "operationId": "rollbackRuleTransaction",
        "summary": "Roll back a temporary rule transaction immediately",
        "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string" } }],
        "responses": { "200": { "description": "RuleTransactionRollback" } }
      }
    },
    "/api/v1/rules/transactions/{id}/commit": {
      "post": {
        "tags": ["rules"],
        "operationId": "commitRuleTransaction",
        "summary": "Promote a temporary rule transaction to permanent rules",
        "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string" } }],
        "responses": { "200": { "description": "RuleTransactionInfo" } }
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
        "responses": { "200": { "description": "CoreInterceptSnapshot" } }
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
        "responses": { "200": { "description": "ListenerStatus array" } }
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
          "201": { "description": "ListenerStatus" },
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
          "200": { "description": "Stopped ListenerStatus" },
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
        "summary": "Partially update ProxyPolicy (redaction, TLS passthrough, upstream TLS/mTLS, upstream proxy, retention)",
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
