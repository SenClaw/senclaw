//! `/api/channels/:id/policy` and `/activity` — what a paired Connect device
//! may do, and what it asked for. The owner's view; a device reaches neither
//! (`channels::policy::classify` files `/api/channels` under `admin:auth`).

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::Json;
use serde::Deserialize;

use super::core::{AppError, UiState};
use crate::channels::policy::{self, Access, Activity, ChannelPolicy, Preset};

fn db(s: &Arc<UiState>) -> Result<Arc<crate::db::Db>, AppError> {
    s.db.clone()
        .ok_or_else(|| AppError(StatusCode::SERVICE_UNAVAILABLE, "db_unset".into()))
}

/// A Connect channel by id, or 404 — other platforms have no policy.
fn app_channel(d: &crate::db::Db, id: i64) -> Result<(), AppError> {
    match d.get_channel(id) {
        Ok(Some(c)) if c.platform_type == "app" || c.platform_type == "senclaw" => Ok(()),
        Ok(_) => Err(AppError(StatusCode::NOT_FOUND, "no Connect channel with this id".into())),
        Err(e) => Err(AppError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string())),
    }
}

fn view(id: i64, p: &ChannelPolicy) -> serde_json::Value {
    let blocked = Activity::list(id).iter().filter(|e| !e.allowed).count();
    serde_json::json!({
        "channelId": id,
        "policy": p,
        "areas": policy::AREAS,
        "admin": policy::ADMIN,
        "blocked": blocked,
    })
}

/// GET /api/channels/policies — one line per Connect channel, for the list.
pub(crate) async fn policies_list(
    State(s): State<Arc<UiState>>,
) -> Result<Json<serde_json::Value>, AppError> {
    let d = db(&s)?;
    let rows = d
        .list_channels()
        .map_err(|e| AppError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let items: Vec<_> = rows
        .iter()
        .filter(|c| c.platform_type == "app" || c.platform_type == "senclaw")
        .map(|c| view(c.id, &policy::load(&d, c.id)))
        .collect();
    Ok(Json(serde_json::json!({ "items": items })))
}

/// GET /api/channels/:id/policy
pub(crate) async fn policy_get(
    State(s): State<Arc<UiState>>,
    Path(id): Path<i64>,
) -> Result<Json<serde_json::Value>, AppError> {
    let d = db(&s)?;
    app_channel(&d, id)?;
    Ok(Json(view(id, &policy::load(&d, id))))
}

#[derive(Deserialize)]
pub(crate) struct PolicyBody {
    /// A whole policy, as GET returns it.
    #[serde(default)]
    policy: Option<ChannelPolicy>,
    /// Or just a level.
    #[serde(default)]
    preset: Option<Preset>,
}

/// PUT /api/channels/:id/policy — `{policy}` or `{preset}`. Takes effect on
/// the device's next request.
pub(crate) async fn policy_put(
    State(s): State<Arc<UiState>>,
    Path(id): Path<i64>,
    Json(body): Json<PolicyBody>,
) -> Result<Json<serde_json::Value>, AppError> {
    let d = db(&s)?;
    app_channel(&d, id)?;
    let p = match (body.policy, body.preset) {
        (Some(p), _) => p,
        (None, Some(preset)) => ChannelPolicy::preset(preset),
        (None, None) => {
            return Err(AppError(StatusCode::BAD_REQUEST, "policy or preset is required".into()))
        }
    };
    let saved = policy::save(&d, id, p)
        .map_err(|e| AppError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(view(id, &saved)))
}

/// GET /api/channels/:id/activity — the device's last requests, newest first.
pub(crate) async fn activity_list(
    State(s): State<Arc<UiState>>,
    Path(id): Path<i64>,
) -> Result<Json<serde_json::Value>, AppError> {
    let d = db(&s)?;
    app_channel(&d, id)?;
    Ok(Json(serde_json::json!({ "items": Activity::list(id) })))
}

#[derive(Deserialize)]
pub(crate) struct GrantBody {
    /// A label from the activity list: `write:space`, `admin:mcp`.
    scope: String,
}

/// POST /api/channels/:id/grant — add one scope from the activity list to the
/// channel's policy (the level becomes custom).
pub(crate) async fn grant(
    State(s): State<Arc<UiState>>,
    Path(id): Path<i64>,
    Json(body): Json<GrantBody>,
) -> Result<Json<serde_json::Value>, AppError> {
    let d = db(&s)?;
    app_channel(&d, id)?;
    let mut p = policy::load(&d, id);
    let bad = || AppError(StatusCode::BAD_REQUEST, format!("unknown scope '{}'", body.scope));
    let (kind, name) = body.scope.split_once(':').ok_or_else(bad)?;
    match kind {
        "read" | "write" if policy::AREAS.contains(&name) => {
            let want = if kind == "write" { Access::Write } else { Access::Read };
            if p.access(name) < want {
                p.areas.insert(name.to_string(), want);
            }
        }
        "admin" if policy::ADMIN.contains(&name) || name == policy::ADMIN_OTHER => {
            p.admin.insert(name.to_string());
        }
        _ if body.scope == "approve" => {
            p.approve_cards = true;
            if p.access("chat") < Access::Write {
                p.areas.insert("chat".into(), Access::Write);
            }
        }
        _ => return Err(bad()),
    }
    p.preset = Preset::Custom;
    let saved = policy::save(&d, id, p)
        .map_err(|e| AppError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(view(id, &saved)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    fn state() -> (Arc<UiState>, Arc<crate::db::Db>) {
        let cfg = Config::from_env();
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

    #[tokio::test]
    async fn a_new_pairing_is_standard_an_old_one_is_flagged() {
        let (st, db) = state();
        let mgr = crate::gateway::channel_manager::ChannelManager::new();
        let fresh = mgr.create(&db, "senclaw", "New", "{}", "t", None).unwrap();
        let chat = mgr
            .create(&db, "senclaw", "Kid", "{}", "t", Some(ChannelPolicy::preset(Preset::Chat)))
            .unwrap();
        let old = db.insert_channel("senclaw", "Old", "{}", "t").unwrap();
        let tg = mgr.create(&db, "telegram", "TG", "{}", "t", None).unwrap();

        let Json(v) = policy_get(State(st.clone()), Path(fresh.id)).await.ok().unwrap();
        assert_eq!(v["policy"]["preset"], "standard");
        let Json(v) = policy_get(State(st.clone()), Path(chat.id)).await.ok().unwrap();
        assert_eq!(v["policy"]["preset"], "chat");
        let Json(v) = policy_get(State(st.clone()), Path(old)).await.ok().unwrap();
        assert_eq!(v["policy"]["legacy"], true);
        assert!(policy_get(State(st.clone()), Path(tg.id)).await.is_err());

        let Json(list) = policies_list(State(st.clone())).await.ok().unwrap();
        assert_eq!(list["items"].as_array().unwrap().len(), 3);
    }

    #[tokio::test]
    async fn a_level_and_a_grant_are_stored() {
        let (st, db) = state();
        let id = db.insert_channel("senclaw", "P", "{}", "t").unwrap();
        let body = PolicyBody { policy: None, preset: Some(Preset::Read) };
        let Json(v) = policy_put(State(st.clone()), Path(id), Json(body)).await.ok().unwrap();
        assert_eq!(v["policy"]["preset"], "read");
        assert!(v["policy"].get("legacy").is_none());

        let Json(v) = grant(State(st.clone()), Path(id), Json(GrantBody { scope: "write:space".into() }))
            .await
            .ok()
            .unwrap();
        assert_eq!(v["policy"]["preset"], "custom");
        assert_eq!(v["policy"]["areas"]["space"], "write");
        let Json(v) = grant(State(st.clone()), Path(id), Json(GrantBody { scope: "admin:mcp".into() }))
            .await
            .ok()
            .unwrap();
        assert!(v["policy"]["admin"].as_array().unwrap().iter().any(|x| x == "mcp"));
        assert!(grant(State(st), Path(id), Json(GrantBody { scope: "admin:root".into() })).await.is_err());
        assert!(policy::load(&db, id).allows(&policy::classify("POST", "/api/mcp-servers")));
    }
}
