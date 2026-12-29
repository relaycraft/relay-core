//! Managed listener routes (reverse proxy & multi-listener coexistence, decision 0015).

use crate::server::HttpApiContext;
use axum::{
    Json, Router,
    extract::{Path, State},
    http::StatusCode,
    response::IntoResponse,
    routing::{delete, get},
};
use relay_core_runtime::services::{ListenerControlError, ListenerStartRequest};
use serde::Serialize;
use std::sync::Arc;

pub fn router(ctx: Arc<HttpApiContext>) -> Router {
    Router::new()
        .route(
            "/api/v1/listeners",
            get(list_listeners).post(start_listener),
        )
        .route("/api/v1/listeners/{id}", delete(stop_listener))
        .with_state(ctx)
}

#[derive(Debug, Serialize)]
struct ListenerErrorBody {
    error: ListenerErrorDetail,
}

#[derive(Debug, Serialize)]
struct ListenerErrorDetail {
    code: &'static str,
    message: String,
}

fn error_response(error: &ListenerControlError) -> axum::response::Response {
    let status = match error {
        ListenerControlError::InvalidConfig(_) => StatusCode::BAD_REQUEST,
        ListenerControlError::Conflict(_) => StatusCode::CONFLICT,
        ListenerControlError::NotFound(_) => StatusCode::NOT_FOUND,
        ListenerControlError::StartFailed(_) => StatusCode::INTERNAL_SERVER_ERROR,
    };
    (
        status,
        Json(ListenerErrorBody {
            error: ListenerErrorDetail {
                code: error.code(),
                message: error.to_string(),
            },
        }),
    )
        .into_response()
}

/// GET /api/v1/listeners
async fn list_listeners(State(ctx): State<Arc<HttpApiContext>>) -> impl IntoResponse {
    Json(ctx.listeners.list_listeners())
}

/// POST /api/v1/listeners
async fn start_listener(
    State(ctx): State<Arc<HttpApiContext>>,
    Json(request): Json<ListenerStartRequest>,
) -> impl IntoResponse {
    match ctx.listeners.start_listener(request).await {
        Ok(status) => (StatusCode::CREATED, Json(status)).into_response(),
        Err(error) => error_response(&error),
    }
}

/// DELETE /api/v1/listeners/{id}
async fn stop_listener(
    State(ctx): State<Arc<HttpApiContext>>,
    Path(id): Path<String>,
) -> impl IntoResponse {
    match ctx.listeners.stop_listener(&id) {
        Ok(status) => (StatusCode::OK, Json(status)).into_response(),
        Err(error) => error_response(&error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::{Body, to_bytes};
    use axum::http::Request;
    use relay_core_runtime::CoreState;
    use serde_json::{Value, json};
    use tower::ServiceExt;

    fn init_crypto() {
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    }

    async fn call(
        ctx: Arc<HttpApiContext>,
        method: &str,
        uri: &str,
        body: Option<Value>,
    ) -> axum::response::Response {
        let builder = Request::builder().method(method).uri(uri);
        let req = match body {
            Some(v) => builder
                .header("content-type", "application/json")
                .body(Body::from(v.to_string()))
                .expect("request"),
            None => builder.body(Body::empty()).expect("request"),
        };
        router(ctx).oneshot(req).await.expect("response")
    }

    async fn body_json(resp: axum::response::Response) -> Value {
        let bytes = to_bytes(resp.into_body(), 64 * 1024).await.expect("body");
        serde_json::from_slice(&bytes).expect("json")
    }

    #[tokio::test]
    async fn start_list_conflict_and_stop_listener_via_http() {
        init_crypto();
        let dir = tempfile::tempdir().expect("tempdir");
        let state = Arc::new(CoreState::new(None).await);
        let ctx = Arc::new(HttpApiContext::new(state));

        let empty = call(ctx.clone(), "GET", "/api/v1/listeners", None).await;
        assert_eq!(empty.status(), StatusCode::OK);
        assert_eq!(body_json(empty).await, json!([]));

        let created = call(
            ctx.clone(),
            "POST",
            "/api/v1/listeners",
            Some(json!({
                "id": "rev-api",
                "port": 0,
                "mode": {
                    "type": "reverse",
                    "upstream": "http://127.0.0.1:9999",
                    "preserve_host": true
                },
                "ca_cert": dir.path().join("ca_cert.pem"),
                "ca_key": dir.path().join("ca_key.pem")
            })),
        )
        .await;
        assert_eq!(created.status(), StatusCode::CREATED);
        let created_json = body_json(created).await;
        assert_eq!(created_json["id"], "rev-api");
        assert_eq!(created_json["state"], "running");
        assert!(created_json["port"].as_u64().unwrap_or(0) > 0);

        let listed = call(ctx.clone(), "GET", "/api/v1/listeners", None).await;
        assert_eq!(listed.status(), StatusCode::OK);
        let items = body_json(listed).await;
        assert_eq!(items.as_array().map(Vec::len), Some(1));

        // Duplicate id -> 409 Conflict
        let conflict = call(
            ctx.clone(),
            "POST",
            "/api/v1/listeners",
            Some(json!({
                "id": "rev-api",
                "port": 0,
                "mode": { "type": "reverse", "upstream": "http://127.0.0.1:9999" },
                "ca_cert": dir.path().join("ca_cert.pem"),
                "ca_key": dir.path().join("ca_key.pem")
            })),
        )
        .await;
        assert_eq!(conflict.status(), StatusCode::CONFLICT);
        assert_eq!(
            body_json(conflict).await["error"]["code"],
            "listener_conflict"
        );

        // Invalid upstream scheme -> 400 Bad Request
        let bad = call(
            ctx.clone(),
            "POST",
            "/api/v1/listeners",
            Some(json!({
                "id": "bad-rev",
                "port": 0,
                "mode": { "type": "reverse", "upstream": "ftp://example.com" }
            })),
        )
        .await;
        assert_eq!(bad.status(), StatusCode::BAD_REQUEST);
        assert_eq!(body_json(bad).await["error"]["code"], "invalid_config");

        // Stop -> 200 OK
        let stopped = call(ctx.clone(), "DELETE", "/api/v1/listeners/rev-api", None).await;
        assert_eq!(stopped.status(), StatusCode::OK);
        assert_eq!(body_json(stopped).await["state"], "stopped");

        // Stop nonexistent -> 404 Not Found
        let missing = call(ctx, "DELETE", "/api/v1/listeners/does-not-exist", None).await;
        assert_eq!(missing.status(), StatusCode::NOT_FOUND);
        assert_eq!(
            body_json(missing).await["error"]["code"],
            "listener_not_found"
        );
    }
}
