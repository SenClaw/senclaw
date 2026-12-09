//! HTTP endpoints that let the mobile app resolve pending agent interactions
//! (tool-permission requests and ask-question batches) over the relay RPC
//! tunnel. The web UI does this over the WS gateway (`permission:response` /
//! `question:response`); these routes expose the same capability via HTTP so
//! the relay bridge can reach it.

use std::sync::Arc;

use axum::{
    extract::{Path as AxPath, Query, State},
    http::StatusCode,
    response::Json,
};
use serde::Deserialize;

use super::core::{AppError, UiState};

fn agent_api(s: &Arc<UiState>) -> Result<&Arc<dyn super::core::UiApi>, AppError> {
    s.agent_api.as_ref().ok_or_else(|| {
        AppError(
            StatusCode::SERVICE_UNAVAILABLE,
            "agent API unavailable".into(),
        )
    })
}

#[derive(Deserialize)]
pub(crate) struct PermissionRespondBody {
    #[serde(rename = "requestId")]
    request_id: String,
    #[serde(rename = "optionKey")]
    option_key: String,
}

pub(crate) async fn chat_permission_respond(
    State(s): State<Arc<UiState>>,
    Json(b): Json<PermissionRespondBody>,
) -> Result<Json<serde_json::Value>, AppError> {
    if b.request_id.is_empty() || b.option_key.is_empty() {
        return Err(AppError(
            StatusCode::BAD_REQUEST,
            "requestId and optionKey required".into(),
        ));
    }
    agent_api(&s)?.resolve_permission(&b.request_id, &b.option_key);
    Ok(Json(serde_json::json!({ "ok": true })))
}

#[derive(Deserialize)]
pub(crate) struct QuestionRespondBody {
    #[serde(rename = "requestId")]
    request_id: String,
    /// `{ "<questionIndex>": optionIndex | [optionIndex, …] }` (−1 = "Other").
    answers: serde_json::Value,
    #[serde(rename = "otherTexts", default)]
    other_texts: Option<serde_json::Value>,
}

pub(crate) async fn chat_question_respond(
    State(s): State<Arc<UiState>>,
    Json(b): Json<QuestionRespondBody>,
) -> Result<Json<serde_json::Value>, AppError> {
    if b.request_id.is_empty() || b.answers.is_null() {
        return Err(AppError(
            StatusCode::BAD_REQUEST,
            "requestId and answers required".into(),
        ));
    }
    agent_api(&s)?.resolve_ask_question(&b.request_id, &b.answers, b.other_texts.as_ref());
    Ok(Json(serde_json::json!({ "ok": true })))
}

#[derive(Deserialize)]
pub(crate) struct FormRespondBody {
    #[serde(rename = "requestId")]
    request_id: String,
    /// Structured values keyed by field `key`.
    #[serde(default)]
    values: serde_json::Value,
    /// Missing counts as submitted; explicit `false` means the user skipped.
    #[serde(default = "default_submitted")]
    submitted: bool,
}

fn default_submitted() -> bool {
    true
}

pub(crate) async fn chat_form_respond(
    State(s): State<Arc<UiState>>,
    Json(b): Json<FormRespondBody>,
) -> Result<Json<serde_json::Value>, AppError> {
    if b.request_id.is_empty() {
        return Err(AppError(
            StatusCode::BAD_REQUEST,
            "requestId required".into(),
        ));
    }
    let values = if b.values.is_null() {
        serde_json::json!({})
    } else {
        b.values
    };
    agent_api(&s)?.resolve_form(&b.request_id, &values, b.submitted);
    Ok(Json(serde_json::json!({ "ok": true })))
}

#[derive(Deserialize)]
pub(crate) struct PlanRespondBody {
    #[serde(rename = "groupJid")]
    group_jid: String,
    #[serde(rename = "agentId", default = "default_agent_id")]
    agent_id: String,
    /// `startEditing` | `clearContextAndStart` | `cancelled`.
    selected: String,
}

fn default_agent_id() -> String {
    "main".to_string()
}

#[derive(Deserialize)]
pub(crate) struct ChatHistoryQuery {
    jid: String,
    /// Epoch-millis cursor — only messages strictly newer are returned.
    /// Optional for backward compatibility (absent = full history, capped).
    #[serde(default)]
    after_ts: Option<i64>,
    #[serde(default)]
    limit: Option<u32>,
    /// `1` also returns the chat's tool executions as `role: "tool"` rows.
    /// Opt-in: an older app reads every row as a user or agent message.
    #[serde(default)]
    include_tools: Option<u8>,
}

/// GET /api/chat/history?jid=…&after_ts=…&limit=…&include_tools=1
///
/// Incremental history for relay clients: returns group messages strictly
/// newer than `after_ts` (epoch ms), oldest → newest, each row carrying a
/// daemon-parsed numeric `ts` so the client can persist a stable sync cursor
/// without re-parsing the mixed-format timestamp strings.
pub(crate) async fn chat_history(
    State(s): State<Arc<UiState>>,
    Query(q): Query<ChatHistoryQuery>,
) -> Result<Json<serde_json::Value>, AppError> {
    if q.jid.is_empty() {
        return Err(AppError(StatusCode::BAD_REQUEST, "jid required".into()));
    }
    let db =
        s.db.as_ref()
            .ok_or_else(|| AppError(StatusCode::SERVICE_UNAVAILABLE, "db unavailable".into()))?;
    let limit = q.limit.unwrap_or(200).min(1000);
    let after_ms = q.after_ts.unwrap_or(-1);
    let messages = db
        .get_group_messages_after_ms(&q.jid, after_ms, limit)
        .map_err(|e| AppError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

    let mut rows: Vec<(i64, serde_json::Value)> = messages
        .iter()
        .map(|(m, ms)| {
            // Keep mobile protocol explicit: only "user" or "agent" (same
            // mapping as the HISTORY_RESP relay control frames).
            let role = if m.is_bot_reply { "agent" } else { "user" };
            (
                *ms,
                serde_json::json!({
                    "id":         m.message_id,
                    "sender":     m.sender_name,
                    "content":    m.content,
                    "timestamp":  m.timestamp,
                    "ts":         ms,
                    "isFromMe":   m.is_from_me,
                    "isBotReply": m.is_bot_reply,
                    "role":       role,
                }),
            )
        })
        .collect();

    if q.include_tools == Some(1) {
        let tools = db
            .get_tool_executions_after_ms(&q.jid, after_ms, limit)
            .map_err(|e| AppError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        for (t, ms) in tools {
            // Same shape as the `tool:execution` frame and the WebSocket
            // `history:load` replay, so the app renders one step either way.
            let content: serde_json::Value = serde_json::from_str(&t.content_json)
                .unwrap_or_else(|_| serde_json::Value::String(t.content_json.clone()));
            rows.push((
                ms,
                serde_json::json!({
                    "id":          format!("tool-{}", t.id),
                    "role":        "tool",
                    "timestamp":   t.timestamp,
                    "ts":          ms,
                    "agentId":     t.agent_id,
                    "toolName":    t.tool_name,
                    "title":       t.title,
                    "summary":     t.summary,
                    "description": t.description,
                    "content":     content,
                    "ok":          t.ok,
                }),
            ));
        }
        // One window under one cursor: both lists already hold the newest
        // `limit` of their kind, so the newest `limit` of the merge is exact.
        rows.sort_by_key(|(ms, _)| *ms);
        if rows.len() > limit as usize {
            rows.drain(..rows.len() - limit as usize);
        }
    }

    let rows: Vec<serde_json::Value> = rows.into_iter().map(|(_, v)| v).collect();
    Ok(Json(serde_json::json!({ "jid": q.jid, "messages": rows })))
}

/// GET /api/chat/states
///
/// Authoritative per-group agent state snapshot (`jid → "processing" | "idle"
/// | …`) from the WS gateway's `last_known_states`. Relay clients call this on
/// (re)connect to reconcile a typing indicator whose `agent:state` events were
/// lost while the relay socket was down.
pub(crate) async fn chat_states(
    State(s): State<Arc<UiState>>,
) -> Result<Json<serde_json::Value>, AppError> {
    let states = match s.agent_states.as_ref() {
        Some(m) => m.lock().await.clone(),
        None => Default::default(),
    };
    Ok(Json(serde_json::json!({ "states": states })))
}

pub(crate) async fn chat_plan_respond(
    State(s): State<Arc<UiState>>,
    Json(b): Json<PlanRespondBody>,
) -> Result<Json<serde_json::Value>, AppError> {
    if b.group_jid.is_empty() || b.selected.is_empty() {
        return Err(AppError(
            StatusCode::BAD_REQUEST,
            "groupJid and selected required".into(),
        ));
    }
    agent_api(&s)?.resolve_plan_exit(&b.group_jid, &b.agent_id, &b.selected);
    Ok(Json(serde_json::json!({ "ok": true })))
}

#[derive(Deserialize)]
pub(crate) struct ChatSendBody {
    text: String,
}

/// POST /api/chats/:jid/message — send `text` into a chat as its owner, the
/// way the web console's composer does: stored, shown to everyone displaying
/// the chat, then queued to its agent. The reply arrives as that chat's live
/// events. A phone reaches it only through the relay bridge, which needs
/// `writeAllChats` for a chat that is not its own.
pub(crate) async fn chat_send(
    State(s): State<Arc<UiState>>,
    AxPath(jid): AxPath<String>,
    Json(body): Json<ChatSendBody>,
) -> Result<Json<serde_json::Value>, AppError> {
    let text = body.text.trim().to_string();
    if text.is_empty() {
        return Err(AppError(StatusCode::BAD_REQUEST, "text is empty".into()));
    }
    let db = s
        .db
        .as_ref()
        .ok_or_else(|| AppError(StatusCode::SERVICE_UNAVAILABLE, "db unavailable".into()))?;
    let gm = s
        .group_manager
        .as_ref()
        .ok_or_else(|| AppError(StatusCode::SERVICE_UNAVAILABLE, "groups unavailable".into()))?;
    let group = gm
        .get(db, &jid)
        .ok_or_else(|| AppError(StatusCode::NOT_FOUND, format!("chat not found: {jid}")))?;
    let api = agent_api(&s)?;

    let timestamp = crate::util::local_time::local_iso_string_now();
    let stored = crate::types::StoredMessage {
        message_id: format!("relay:{}", uuid::Uuid::new_v4()),
        chat_jid: jid.clone(),
        sender_jid: String::new(),
        sender_name: String::new(),
        content: text.clone(),
        timestamp: timestamp.clone(),
        is_from_me: false,
        is_bot_reply: false,
        reply_to_id: None,
        media_type: None,
        attachments: None,
    };
    db.insert_group_message(&stored, s.config.agent.max_messages_per_group)
        .map_err(|e| AppError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    api.notify_incoming(crate::types::IncomingMessage {
        id: stored.message_id.clone(),
        chat_jid: jid.clone(),
        sender_name: String::new(),
        sender_jid: String::new(),
        content: text.clone(),
        timestamp,
        is_from_me: false,
        chat_type: crate::types::ChatType::Private,
        mentions_bot_username: None,
        bot_token: None,
        native_msg_id: None,
        attachments: Vec::new(),
    });
    api.submit_user_message(&group, &text)
        .map_err(|e| AppError(StatusCode::BAD_GATEWAY, e))?;
    Ok(Json(serde_json::json!({ "ok": true, "id": stored.message_id })))
}
