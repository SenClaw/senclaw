//! Relay → HTTP API bridge.
//!
//! The Flutter mobile app reaches the daemon only through the encrypted relay
//! hub, so it cannot call the `/api/*` HTTP endpoints directly (those bind to
//! `127.0.0.1`). This bridge lets the app tunnel REST calls over the relay
//! control channel: the app sends an `API_REQ` control frame carrying
//! `{requestId, method, path, body}`, the daemon replays it through the very
//! same axum router that serves the web UI via `tower`'s `oneshot`, and sends
//! the result back as an `API_RESP` control frame.
//!
//! This reuses every existing handler (code, space, cowork, …) with zero
//! duplication — the router is the single source of truth.
//!
//! NOTE: control-frame metadata travels in plaintext (TLS to the hub, but not
//! E2E-encrypted), matching the existing AGENT_LIST / HISTORY control frames.
//! Tunnelling responses that include file contents or emails should eventually
//! move to E2E-encrypted envelopes — see the migration notes.

use std::sync::{Arc, OnceLock};

use axum::body::{to_bytes, Body};
use axum::http::{header::CONTENT_TYPE, Request};
use base64::{engine::general_purpose::STANDARD, Engine as _};
use serde::{Deserialize, Serialize};
use tower::ServiceExt;

use super::core::{build_router, UiState};

/// Max response body tunnelled over the relay (32 MiB).
const MAX_BODY_BYTES: usize = 32 * 1024 * 1024;

/// A request decoded from an `API_REQ` control frame's `metadata`.
#[derive(Debug, Deserialize)]
pub struct ApiRequest {
    #[serde(rename = "requestId")]
    pub request_id: String,
    #[serde(default = "default_method")]
    pub method: String,
    /// Path plus optional query string, e.g. `/api/code/sessions?status=active`.
    pub path: String,
    /// JSON body as a string (omitted / null for bodyless requests).
    #[serde(default)]
    pub body: Option<String>,
}

fn default_method() -> String {
    "GET".to_string()
}

/// The payload serialised into an `API_RESP` control frame's `metadata`.
#[derive(Debug, Serialize)]
pub struct ApiResponse {
    #[serde(rename = "requestId")]
    pub request_id: String,
    pub status: u16,
    /// Response body. UTF-8 text verbatim, or base64 of the raw bytes when
    /// `body_base64` is set (binary assets — images/fonts/wasm — would be
    /// corrupted by a lossy UTF-8 conversion, so they ride as base64).
    pub body: String,
    /// The response's `Content-Type`, so a webview can serve assets correctly.
    #[serde(rename = "contentType", skip_serializing_if = "Option::is_none")]
    pub content_type: Option<String>,
    /// True when `body` is base64-encoded binary rather than UTF-8 text.
    #[serde(rename = "bodyBase64", default, skip_serializing_if = "is_false")]
    pub body_base64: bool,
}

fn is_false(b: &bool) -> bool {
    !*b
}

impl ApiResponse {
    /// Build an error response with a JSON text body.
    fn error(request_id: String, status: u16, body: String) -> Self {
        ApiResponse {
            request_id,
            status,
            body,
            content_type: Some("application/json".to_string()),
            body_base64: false,
        }
    }
}

/// Lazily-populated handle to the UI server state.
///
/// Created early during boot (before channels connect) and filled in once
/// `UiState` is constructed. The relay control handler clones this and resolves
/// the state on demand; requests that arrive before the state is ready get a
/// 503 so the client can retry.
#[derive(Default)]
pub struct ApiBridgeState {
    cell: OnceLock<Arc<UiState>>,
}

impl ApiBridgeState {
    pub fn new() -> Self {
        Self {
            cell: OnceLock::new(),
        }
    }

    /// Install the UI state. Idempotent — only the first call wins.
    pub fn set(&self, state: Arc<UiState>) {
        let _ = self.cell.set(state);
    }

    pub fn get(&self) -> Option<Arc<UiState>> {
        self.cell.get().cloned()
    }
}

/// Which paired device a tunnelled request came from.
#[derive(Debug, Clone)]
pub struct RelayCaller {
    /// The `channels` row.
    pub db_channel_id: i64,
    /// The relay's channel id, the middle of `app:<id>:user:<sender>`.
    pub relay_channel_id: String,
}

/// What `GET /api/relay/self` answers: the caller's own level, so the app can
/// hide what it may not use. Answered here, not by the router, because only
/// the bridge knows who is asking.
pub const SELF_PATH: &str = "/api/relay/self";

/// `POST {jid}` (or `{jid: null}`): the other chat this device has open, so
/// its live events reach the phone too (`channels::relay_watch`). Answered
/// here for the same reason as [`SELF_PATH`].
pub const WATCH_PATH: &str = "/api/relay/watch";

fn forbidden(request_id: String, scope: &str) -> ApiResponse {
    ApiResponse::error(
        request_id,
        403,
        serde_json::json!({"error": "forbidden", "scope": scope}).to_string(),
    )
}

/// Dispatch a single decoded API request from a paired device through the UI
/// router, after its channel's policy allows it.
///
/// Returns the response ready to be serialised into an `API_RESP` frame.
pub async fn dispatch(bridge: &ApiBridgeState, req: ApiRequest, caller: &RelayCaller) -> ApiResponse {
    use crate::channels::policy::{self, Activity};
    let request_id = req.request_id.clone();

    let Some(state) = bridge.get() else {
        return ApiResponse::error(
            request_id,
            503,
            r#"{"error":"daemon not ready"}"#.to_string(),
        );
    };
    let Some(db) = state.db.clone() else {
        return ApiResponse::error(request_id, 503, r#"{"error":"db_unset"}"#.to_string());
    };
    let pol = policy::load(&db, caller.db_channel_id);
    let id = caller.db_channel_id;

    if req.path.split('?').next() == Some(SELF_PATH) {
        let body = serde_json::json!({
            "channelId": id,
            "policy": pol,
            "areas": policy::AREAS,
            "admin": policy::ADMIN,
        });
        return ApiResponse::error(request_id, 200, body.to_string());
    }

    if req.path.split('?').next() == Some(WATCH_PATH) {
        let jid = req
            .body
            .as_deref()
            .and_then(|b| serde_json::from_str::<serde_json::Value>(b).ok())
            .and_then(|v| v.get("jid").and_then(|j| j.as_str()).map(str::to_string))
            .filter(|j| !j.is_empty());
        if let Some(j) = &jid {
            if !policy::may_see_chat(&pol, &caller.relay_channel_id, j) {
                Activity::record(id, &req.method, &req.path, "chat:other", false, 0);
                return forbidden(request_id, "chat:other");
            }
        }
        crate::channels::relay_watch::set(&caller.relay_channel_id, jid.as_deref());
        return ApiResponse::error(request_id, 200, serde_json::json!({"ok": true, "jid": jid}).to_string());
    }

    let scope = policy::classify(&req.method, &req.path);
    let label = scope.label();
    if !pol.allows(&scope) {
        Activity::record(id, &req.method, &req.path, &label, false, 0);
        tracing::info!(
            "[AppChannel] refused {} {} for channel {id}: needs {label}",
            req.method, req.path.split('?').next().unwrap_or("")
        );
        return forbidden(request_id, &label);
    }
    // A chat the request names must be one this device may read.
    if let Some(jid) = policy::named_chat(&req.path) {
        if !policy::may_see_chat(&pol, &caller.relay_channel_id, &jid) {
            Activity::record(id, &req.method, &req.path, "chat:other", false, 0);
            return forbidden(request_id, "chat:other");
        }
    }
    // Sending into a chat needs the right to write there, not only to read it.
    if policy::is_chat_message_path(&req.method, &req.path) {
        let jid = policy::named_chat(&req.path).unwrap_or_default();
        if !policy::may_write_chat(&pol, &caller.relay_channel_id, &jid) {
            Activity::record(id, &req.method, &req.path, "chat:other:write", false, 0);
            return forbidden(request_id, "chat:other:write");
        }
    }
    // Saving a form that held a hidden key would store the placeholder.
    if !pol.secrets && req.body.as_deref().is_some_and(policy::sends_redacted) {
        Activity::record(id, &req.method, &req.path, &label, false, 0);
        return ApiResponse::error(
            request_id,
            400,
            r#"{"error":"hidden_secret","message":"This device cannot see API keys; enter the key again or change it on the computer."}"#
                .to_string(),
        );
    }

    let router = build_router(state);
    let (req_method, req_path) = (req.method.clone(), req.path.clone());

    let http_req = match Request::builder()
        .method(req.method.as_str())
        .uri(req.path.as_str())
        .header("content-type", "application/json")
        // A relay frame is already authenticated by relay pairing, and this
        // synthesised request carries none of the marks a browser leaves — so
        // the per-app token middleware would take the phone app for an
        // unidentified process and, under strict mode, refuse it every
        // `/api/space/apps/<id>/…` call. An extension, not a header: nothing on
        // the network can forge one.
        .extension(super::app_auth::TrustedOperator)
        .body(req.body.map(Body::from).unwrap_or_else(Body::empty))
    {
        Ok(r) => r,
        Err(e) => {
            return ApiResponse::error(
                request_id,
                400,
                format!(r#"{{"error":"bad request: {e}"}}"#),
            );
        }
    };

    match router.oneshot(http_req).await {
        Ok(resp) => {
            let status = resp.status().as_u16();
            let content_type = resp
                .headers()
                .get(CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .map(str::to_string);
            let bytes = to_bytes(resp.into_body(), MAX_BODY_BYTES)
                .await
                .unwrap_or_default();
            // Text rides verbatim (JSON, HTML, JS, CSS); binary (images, fonts,
            // wasm) would be mangled by a lossy UTF-8 cast, so base64 it.
            match String::from_utf8(bytes.to_vec()) {
                Ok(text) => {
                    let (body, hidden) = if pol.secrets {
                        (text, 0)
                    } else {
                        policy::redact_secrets(&text)
                    };
                    Activity::record(id, &req_method, &req_path, &label, true, hidden);
                    ApiResponse {
                        request_id,
                        status,
                        body,
                        content_type,
                        body_base64: false,
                    }
                }
                Err(_) => {
                    Activity::record(id, &req_method, &req_path, &label, true, 0);
                    ApiResponse {
                    request_id,
                    status,
                    body: STANDARD.encode(&bytes),
                    content_type,
                    body_base64: true,
                    }
                }
            }
        }
        Err(_) => ApiResponse::error(
            request_id,
            500,
            r#"{"error":"router dispatch failed"}"#.to_string(),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::channels::policy::{self, Activity, ChannelPolicy, Preset, REDACTED};
    use crate::config::Config;

    fn state(dir: &std::path::Path) -> (Arc<UiState>, Arc<crate::db::Db>) {
        let mut cfg = Config::from_env();
        cfg.paths.global_config_path = dir.join("config.json");
        crate::gateway::group_manager::save_llm_config(
            &cfg.paths.global_config_path,
            &crate::gateway::group_manager::LlmConfig {
                id: "a".into(),
                label: "A".into(),
                provider: "custom".into(),
                base_url: "https://example.test/v1".into(),
                api_key: "sk-very-secret".into(),
                model_name: "m".into(),
                adapt: "openai".into(),
                ..Default::default()
            },
        )
        .unwrap();
        let db = Arc::new(crate::db::Db::open_in_memory(&cfg).unwrap());
        let st = Arc::new(UiState {
            config: Arc::new(cfg),
            db: Some(Arc::clone(&db)),
            group_manager: None,
            wiki_manager: None,
            persona_registry: None,
            agent_api: None,
            mcp_manager: None,
            marketplace_manager: None,
            workbench_bridge: None,
            dispatch_bridge: None,
            space_mcp_launcher: None,
            workflow_service: None,
            virtual_worker_pool: None,
            background_scheduler: None,
            agent_states: None,
            usage_recorder: None,
            checkpoints: None,
            runtime_manager: None,
            ws_port: 0,
            ws_token: String::new(),
            api_auth: Arc::new(super::super::auth::ApiAuth::disabled()),
        });
        (st, db)
    }

    fn req(method: &str, path: &str, body: Option<&str>) -> ApiRequest {
        ApiRequest {
            request_id: "r".into(),
            method: method.into(),
            path: path.into(),
            body: body.map(str::to_string),
        }
    }

    #[tokio::test]
    async fn a_paired_device_gets_only_what_its_level_grants() {
        let dir = tempfile::tempdir().unwrap();
        let (st, db) = state(dir.path());
        let id = db
            .insert_channel("app", "Phone", r#"{"channelId":"relay-1"}"#, "2026-12-09T00:00:00Z")
            .unwrap();
        policy::save(&db, id, ChannelPolicy::preset(Preset::Standard)).unwrap();
        let bridge = ApiBridgeState::new();
        bridge.set(st);
        let caller = RelayCaller { db_channel_id: id, relay_channel_id: "relay-1".into() };

        let me = dispatch(&bridge, req("GET", SELF_PATH, None), &caller).await;
        assert_eq!(me.status, 200);
        assert!(me.body.contains(r#""preset":"standard""#), "{}", me.body);

        let mcp = dispatch(&bridge, req("POST", "/api/mcp-servers", Some("{}")), &caller).await;
        assert_eq!(mcp.status, 403);
        assert!(mcp.body.contains("admin:mcp"));

        let other = dispatch(&bridge, req("GET", "/api/chat/history?jid=tg%3A1", None), &caller).await;
        assert_eq!(other.status, 403);

        let keys = dispatch(&bridge, req("GET", "/api/llm-config", None), &caller).await;
        assert_eq!(keys.status, 200, "{}", keys.body);
        assert!(!keys.body.contains("sk-very-secret"), "{}", keys.body);
        assert!(keys.body.contains(REDACTED), "{}", keys.body);

        let back = format!(r#"{{"apiKey":"{REDACTED}"}}"#);
        let put = dispatch(&bridge, req("POST", "/api/space/notes", Some(&back)), &caller).await;
        assert_eq!(put.status, 400);

        let log = Activity::list(id);
        assert!(log.iter().any(|e| !e.allowed && e.scope == "admin:mcp"));
        assert!(log.iter().any(|e| e.allowed && e.path == "/api/llm-config" && e.redacted == 1));

        // With `secrets` the key reaches the device.
        let mut p = ChannelPolicy::preset(Preset::Full);
        p.secrets = true;
        policy::save(&db, id, p).unwrap();
        let keys = dispatch(&bridge, req("GET", "/api/llm-config", None), &caller).await;
        assert!(keys.body.contains("sk-very-secret"));
    }
}
