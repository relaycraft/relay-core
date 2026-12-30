//! HTTP API contract tests for Phase C capabilities:
//! - GET /api/v1/flows/{id}/inspect (read-time semantic body inspector)
//! - POST /api/v1/flows/{id}/explain-rules (dry-run before/after mutation diff)
//! - GET/POST/DELETE /api/v1/rules/transactions (scoped temporary rule transactions)

use relay_core_api::flow::Flow;
use relay_core_http::{HttpApiConfig, HttpApiServer};
use relay_core_runtime::CoreState;
use serde_json::{Value, json};
use std::net::TcpListener;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

fn free_port() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").expect("ephemeral port");
    let port = listener.local_addr().expect("addr").port();
    drop(listener);
    port
}

async fn start_api(state: Arc<CoreState>) -> String {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let port = free_port();
    let server = HttpApiServer::new(HttpApiConfig::new(port), state);
    tokio::spawn(async move {
        let _ = server.run().await;
    });
    let base = format!("http://127.0.0.1:{port}");
    let client = reqwest::Client::new();
    for _ in 0..40 {
        if client.get(format!("{base}/health")).send().await.is_ok() {
            return base;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("HTTP API server did not become ready on {base}");
}

fn sample_graphql_flow(id: Uuid) -> Flow {
    serde_json::from_value(json!({
        "id": id.to_string(),
        "start_time": "2026-12-29T10:00:00Z",
        "end_time": "2026-12-29T10:00:01Z",
        "network": {
            "client_ip": "127.0.0.1",
            "client_port": 55555,
            "server_ip": "127.0.0.1",
            "server_port": 443,
            "server_host": "api.example.com",
            "protocol": "TCP",
            "tls": true,
            "sni": "api.example.com",
            "tls_version": null,
            "alpn": null
        },
        "layer": {
            "type": "Http",
            "data": {
                "request": {
                    "method": "POST",
                    "url": "https://api.example.com/graphql",
                    "version": "HTTP/1.1",
                    "headers": [["Content-Type", "application/json"]],
                    "cookies": [],
                    "query": [],
                    "body": {
                        "encoding": "utf-8",
                        "content": "{\"operationName\":\"ListUsers\",\"query\":\"query ListUsers { users { id } }\"}",
                        "size": 72
                    }
                },
                "response": {
                    "status": 200,
                    "status_text": "OK",
                    "version": "HTTP/1.1",
                    "headers": [["Content-Type", "application/json"]],
                    "cookies": [],
                    "body": {
                        "encoding": "utf-8",
                        "content": "{\"data\":{\"users\":[{\"id\":1}]}}",
                        "size": 29
                    },
                    "timing": {
                        "time_to_first_byte": null,
                        "time_to_last_byte": null,
                        "connect_time_ms": null,
                        "ssl_time_ms": null
                    }
                },
                "error": null
            }
        },
        "tags": [],
        "meta": {}
    }))
    .expect("sample GraphQL flow")
}

#[tokio::test]
async fn inspect_and_explain_rules_endpoints_work_end_to_end() {
    let state = Arc::new(CoreState::new(None).await);
    let flow_id = Uuid::new_v4();
    state.upsert_flow(Box::new(sample_graphql_flow(flow_id)));
    tokio::time::sleep(Duration::from_millis(30)).await;

    let base = start_api(state).await;
    let client = reqwest::Client::new();

    // Missing flow -> 404
    let missing = client
        .get(format!("{base}/api/v1/flows/{}/inspect", Uuid::new_v4()))
        .send()
        .await
        .unwrap();
    assert_eq!(missing.status(), 404);

    // Inspect GraphQL flow
    let resp = client
        .get(format!("{base}/api/v1/flows/{flow_id}/inspect"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let inspected: Value = resp.json().await.unwrap();
    assert_eq!(inspected["request"]["content"]["kind"], "graphql_request");
    assert_eq!(
        inspected["request"]["content"]["operation_name"],
        "ListUsers"
    );
    assert_eq!(inspected["response"]["content"]["kind"], "graphql_response");
    assert_eq!(inspected["response"]["content"]["has_data"], true);

    // Explain candidate rules (dry-run before/after diff)
    let candidate = json!({
        "rules": [{
            "id": "candidate-1",
            "name": "mock 429",
            "active": true,
            "stage": "ResponseHeaders",
            "priority": 100,
            "termination": "Continue",
            "filter": { "type": "All" },
            "actions": [
                { "type": "SetResponseStatus", "config": { "status": 429 } },
                { "type": "AddResponseHeader", "config": { "name": "Retry-After", "value": "30" } }
            ],
            "constraints": null
        }]
    });
    let diff_resp = client
        .post(format!("{base}/api/v1/flows/{flow_id}/explain-rules"))
        .json(&candidate)
        .send()
        .await
        .unwrap();
    assert_eq!(diff_resp.status(), 200);
    let diff: Value = diff_resp.json().await.unwrap();
    assert_eq!(diff["dry_run"], true);
    assert_eq!(diff["has_changes"], true);
    assert_eq!(diff["response"]["status_changed"], json!([200, 429]));
    assert_eq!(
        diff["response"]["headers_added"],
        json!([["Retry-After", "30"]])
    );

    // Server-side response replay (temporary rule transaction)
    let sr_resp = client
        .post(format!("{base}/api/v1/flows/{flow_id}/server-replay"))
        .json(&json!({ "temporary": true, "ttl_secs": 120 }))
        .send()
        .await
        .unwrap();
    assert_eq!(sr_resp.status(), 201);
    let sr: Value = sr_resp.json().await.unwrap();
    assert_eq!(sr["temporary"], true);
    assert_eq!(sr["status"], 200);
    let tx_id = sr["transaction_id"].as_str().unwrap().to_string();

    // Rolling back cleans up the server-replay rule
    let rb = client
        .delete(format!("{base}/api/v1/rules/transactions/{tx_id}"))
        .send()
        .await
        .unwrap();
    assert_eq!(rb.status(), 200);
}

#[tokio::test]
async fn rule_transactions_http_lifecycle_begin_list_rollback_and_commit() {
    let state = Arc::new(CoreState::new(None).await);
    let base = start_api(state).await;
    let client = reqwest::Client::new();

    let rule = json!({
        "id": "http-temp-1",
        "name": "temp rule",
        "active": true,
        "stage": "RequestHeaders",
        "priority": 100,
        "termination": "Continue",
        "filter": { "type": "All" },
        "actions": [{ "type": "AddRequestHeader", "config": { "name": "X-Tx", "value": "1" } }],
        "constraints": null
    });

    // Begin transaction
    let created = client
        .post(format!("{base}/api/v1/rules/transactions"))
        .json(&json!({ "rules": [rule.clone()], "ttl_secs": 120, "note": "http test" }))
        .send()
        .await
        .unwrap();
    assert_eq!(created.status(), 201);
    let tx: Value = created.json().await.unwrap();
    let tx_id = tx["transaction_id"].as_str().unwrap().to_string();

    // List transactions
    let listed: Value = client
        .get(format!("{base}/api/v1/rules/transactions"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(listed["count"], 1);

    // Rollback transaction
    let rolled = client
        .delete(format!("{base}/api/v1/rules/transactions/{tx_id}"))
        .send()
        .await
        .unwrap();
    assert_eq!(rolled.status(), 200);
    let summary: Value = rolled.json().await.unwrap();
    assert_eq!(summary["removed_rule_ids"], json!(["http-temp-1"]));

    // Begin again and commit
    let created2: Value = client
        .post(format!("{base}/api/v1/rules/transactions"))
        .json(&json!({ "rules": [rule], "ttl_secs": 120 }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let tx_id2 = created2["transaction_id"].as_str().unwrap().to_string();

    let committed = client
        .post(format!("{base}/api/v1/rules/transactions/{tx_id2}/commit"))
        .send()
        .await
        .unwrap();
    assert_eq!(committed.status(), 200);

    // Rule persists while active transaction list is empty
    let rules: Value = client
        .get(format!("{base}/api/v1/rules"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(rules.as_array().map(Vec::len), Some(1));
    let listed_after: Value = client
        .get(format!("{base}/api/v1/rules/transactions"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(listed_after["count"], 0);
}

#[tokio::test]
async fn openapi_endpoint_serves_valid_openapi_3_1_document() {
    let state = Arc::new(CoreState::new(None).await);
    let base = start_api(state).await;
    let client = reqwest::Client::new();

    let resp = client
        .get(format!("{base}/api/v1/openapi.json"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let doc: Value = resp.json().await.unwrap();
    assert_eq!(doc["openapi"], "3.1.0");
    assert_eq!(doc["info"]["title"], "RelayCore HTTP API");
    assert_eq!(doc["info"]["version"], env!("CARGO_PKG_VERSION"));

    let paths = doc["paths"].as_object().expect("paths object");
    for required in [
        "/api/v1/openapi.json",
        "/api/v1/flows/import/har",
        "/api/v1/flows/{id}/inspect",
        "/api/v1/flows/{id}/explain-rules",
        "/api/v1/flows/{id}/server-replay",
        "/api/v1/rules/transactions",
        "/api/v1/listeners",
        "/api/v1/policy",
        "/api/v1/events",
    ] {
        assert!(
            paths.contains_key(required),
            "OpenAPI spec missing required path {required}"
        );
    }
    assert!(
        doc["components"]["schemas"]["ClientCertRule"].is_object(),
        "OpenAPI spec should document mTLS ClientCertRule schema"
    );
}

#[tokio::test]
async fn har_import_http_endpoint_unlocks_inspect_and_server_replay() {
    let state = Arc::new(CoreState::new(None).await);
    let base = start_api(state).await;
    let client = reqwest::Client::new();

    // Invalid payload -> 400
    let bad = client
        .post(format!("{base}/api/v1/flows/import/har"))
        .json(&json!({ "not_har": true }))
        .send()
        .await
        .unwrap();
    assert_eq!(bad.status(), 400);

    // Valid HAR 1.2 with GraphQL exchange -> 201
    let har = json!({
        "log": {
            "version": "1.2",
            "entries": [{
                "startedDateTime": "2026-12-30T10:00:00Z",
                "time": 25,
                "request": {
                    "method": "POST",
                    "url": "https://api.example.com/graphql",
                    "httpVersion": "HTTP/1.1",
                    "headers": [{ "name": "Content-Type", "value": "application/json" }],
                    "postData": {
                        "mimeType": "application/json",
                        "text": "{\"operationName\":\"Viewer\",\"query\":\"query Viewer { me { id } }\"}"
                    }
                },
                "response": {
                    "status": 200,
                    "statusText": "OK",
                    "httpVersion": "HTTP/1.1",
                    "headers": [{ "name": "Content-Type", "value": "application/json" }],
                    "content": { "size": 24, "text": "{\"data\":{\"me\":{\"id\":7}}}" }
                },
                "timings": { "wait": 20, "receive": 5 }
            }]
        }
    });

    let imported: Value = client
        .post(format!("{base}/api/v1/flows/import/har"))
        .json(&har)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(imported["imported"], 1);
    let flow_id = imported["flow_ids"][0].as_str().unwrap().to_string();

    // Imported flow is immediately inspectable and eligible for server-replay!
    let inspected: Value = client
        .get(format!("{base}/api/v1/flows/{flow_id}/inspect"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(inspected["request"]["content"]["kind"], "graphql_request");
    assert_eq!(inspected["response"]["content"]["kind"], "graphql_response");

    let sr = client
        .post(format!("{base}/api/v1/flows/{flow_id}/server-replay"))
        .json(&json!({ "temporary": true, "ttl_secs": 60 }))
        .send()
        .await
        .unwrap();
    assert_eq!(sr.status(), 201);
}
