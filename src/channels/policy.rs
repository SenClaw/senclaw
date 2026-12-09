//! What a paired Connect device may do.
//!
//! Every request a phone sends through the relay (`API_REQ`, the session
//! control frames, a chat message) is checked here against its channel's
//! [`ChannelPolicy`] before anything runs. The REST tunnel used to replay every
//! call through the whole router as the operator, so any paired device could
//! add an MCP server, rewrite hooks or read the provider API keys.
//!
//! - [`classify`] maps a method and path to the [`Scope`] it needs. An `/api`
//!   path it does not know needs [`ADMIN_OTHER`], which only the full level has.
//! - [`ChannelPolicy::allows`] answers for one scope.
//! - [`redact_secrets`] blanks credential fields in what goes back to a device
//!   that was not granted `secrets`.
//! - [`Activity`] keeps the last requests of each channel, in memory, so the
//!   owner can see what was refused and grant it.
//!
//! A channel with no stored policy was paired before this existed. It keeps
//! full access ([`ChannelPolicy::legacy`]) until the owner picks a level.

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::sync::{Mutex, OnceLock};

use serde::{Deserialize, Serialize};

use crate::db::Db;
use crate::zen_core::Autonomy;

/// The everyday areas, in the order the UI lists them.
pub const AREAS: &[&str] = &["chat", "space", "code", "cowork", "wiki", "auto", "skills", "usage"];

/// The admin areas. Never implied by write access to an area.
pub const ADMIN: &[&str] = &["plugins", "mcp", "hooks", "llm", "fs", "runtime", "auth"];

/// Routes no table entry names. Only the full level grants it.
pub const ADMIN_OTHER: &str = "other";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Access {
    #[default]
    None,
    Read,
    Write,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Preset {
    Full,
    Standard,
    Chat,
    Read,
    Custom,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChannelPolicy {
    pub preset: Preset,
    /// Area → access. A missing area is no access.
    #[serde(default)]
    pub areas: BTreeMap<String, Access>,
    /// Granted admin areas (and [`ADMIN_OTHER`] for the full level).
    #[serde(default)]
    pub admin: BTreeSet<String>,
    /// Whether credential fields reach the device.
    #[serde(default)]
    pub secrets: bool,
    /// The most a chat from this device may run without asking.
    #[serde(default)]
    pub autonomy_cap: Autonomy,
    /// Whether the device may answer permission cards and approve plans.
    #[serde(default = "yes")]
    pub approve_cards: bool,
    /// Whether the device may read every chat — web and desktop chats, other
    /// phones', Telegram's — not only its own. A row stored before this
    /// field existed follows the full level's `admin:other`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub all_chats: Option<bool>,
    /// Whether the device may also write into those chats — a web or desktop
    /// session continued from the phone. Needs `all_chats` and write on chat.
    /// A row stored before this field existed follows `admin:other`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub write_all_chats: Option<bool>,
    /// Set on the policy served for a channel with no stored row.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub legacy: bool,
}

fn yes() -> bool {
    true
}

impl ChannelPolicy {
    pub fn preset(preset: Preset) -> Self {
        let mut areas = BTreeMap::new();
        let mut admin = BTreeSet::new();
        for a in AREAS {
            let access = match preset {
                Preset::Full | Preset::Custom => Access::Write,
                Preset::Standard => match *a {
                    "skills" | "usage" => Access::Read,
                    _ => Access::Write,
                },
                Preset::Chat => {
                    if *a == "chat" {
                        Access::Write
                    } else {
                        Access::None
                    }
                }
                Preset::Read => Access::Read,
            };
            if access != Access::None {
                areas.insert(a.to_string(), access);
            }
        }
        let autonomy_cap = match preset {
            Preset::Full => {
                for m in ADMIN {
                    admin.insert(m.to_string());
                }
                admin.insert(ADMIN_OTHER.to_string());
                Autonomy::Full
            }
            Preset::Standard => Autonomy::Auto,
            _ => Autonomy::Ask,
        };
        ChannelPolicy {
            preset,
            areas,
            admin,
            secrets: false,
            autonomy_cap,
            approve_cards: preset != Preset::Read,
            all_chats: Some(preset == Preset::Full),
            write_all_chats: Some(preset == Preset::Full),
            legacy: false,
        }
    }

    /// What a channel paired before policies existed keeps: full access, as
    /// it had, marked so the UI asks for a level. Secrets stay hidden: the
    /// control frames are not end-to-end encrypted, so the hub would see them.
    pub fn legacy() -> Self {
        ChannelPolicy {
            legacy: true,
            ..Self::preset(Preset::Full)
        }
    }

    /// See [`ChannelPolicy::all_chats`].
    pub fn sees_all_chats(&self) -> bool {
        self.all_chats.unwrap_or_else(|| self.admin.contains(ADMIN_OTHER))
    }

    /// See [`ChannelPolicy::write_all_chats`].
    pub fn writes_all_chats(&self) -> bool {
        self.sees_all_chats()
            && self.access("chat") >= Access::Write
            && self
                .write_all_chats
                .unwrap_or_else(|| self.admin.contains(ADMIN_OTHER))
    }

    pub fn access(&self, area: &str) -> Access {
        self.areas.get(area).copied().unwrap_or_default()
    }

    pub fn allows(&self, scope: &Scope) -> bool {
        match scope {
            Scope::Area { area, write } => {
                let need = if *write { Access::Write } else { Access::Read };
                self.access(area) >= need
            }
            Scope::Admin(name) => self.admin.contains(*name),
            Scope::Approve => self.approve_cards && self.access("chat") >= Access::Write,
        }
    }

    /// Drop unknown names so a stored policy only ever holds what the
    /// classifier can ask for.
    pub fn normalized(mut self) -> Self {
        self.areas.retain(|k, v| AREAS.contains(&k.as_str()) && *v != Access::None);
        self.admin
            .retain(|k| ADMIN.contains(&k.as_str()) || k == ADMIN_OTHER);
        self.legacy = false;
        self
    }

    /// Lower `level` to this channel's cap.
    pub fn cap_autonomy(&self, level: Autonomy) -> Autonomy {
        fn rank(a: Autonomy) -> u8 {
            match a {
                Autonomy::Ask => 0,
                Autonomy::Auto => 1,
                Autonomy::Full => 2,
            }
        }
        if rank(level) <= rank(self.autonomy_cap) {
            level
        } else {
            self.autonomy_cap
        }
    }
}

/// What one request needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Scope {
    Area { area: &'static str, write: bool },
    Admin(&'static str),
    /// Answering a permission card or approving a plan.
    Approve,
}

impl Scope {
    /// The name the UI and the 403 body use: `write:space`, `admin:hooks`.
    pub fn label(&self) -> String {
        match self {
            Scope::Area { area, write } => {
                format!("{}:{area}", if *write { "write" } else { "read" })
            }
            Scope::Admin(a) => format!("admin:{a}"),
            Scope::Approve => "approve".to_string(),
        }
    }
}

/// The scope a relay request needs. Fails closed: an `/api` path the table
/// does not name, and anything outside `/api`, needs [`ADMIN_OTHER`].
pub fn classify(method: &str, path_and_query: &str) -> Scope {
    let path = path_and_query.split('?').next().unwrap_or("");
    let m = method.to_ascii_uppercase();
    // A search is a read even when it is a POST.
    let write = !(m == "GET" || m == "HEAD" || m == "OPTIONS" || path.ends_with("/search"));
    let seg: Vec<&str> = path.trim_start_matches('/').split('/').collect();
    if seg.first() != Some(&"api") || seg.len() < 2 {
        return Scope::Admin(ADMIN_OTHER);
    }
    let area = |a: &'static str| Scope::Area { area: a, write };
    let read = |a: &'static str| Scope::Area { area: a, write: false };
    match seg[1] {
        "chat" => match seg.get(2).copied() {
            Some("permission") | Some("plan") => Scope::Approve,
            _ => area("chat"),
        },
        "chats" | "watches" | "bg-tasks" | "thinking" | "widgets" | "workbench" | "subagents"
        | "traces" | "user-profile" => area("chat"),
        // The model picker reads the list; changing it is admin.
        "llm-config" | "provider-catalog" if !write => read("chat"),
        "llm-config" | "provider-catalog" | "oauth" | "embedding" | "embedding-config"
        | "cognitive-config" | "decision" | "local-models" => Scope::Admin("llm"),
        "space" => classify_space(&seg, write),
        "quicknotes" => area("space"),
        "code" | "worktrees" | "projects" | "workspace" | "lsp" => area("code"),
        "cowork" | "kanban" => area("cowork"),
        "wiki" | "cognitive" | "memory" => area("wiki"),
        "workflows" | "background" | "dispatch" | "datagen" => area("auto"),
        "skills" | "patterns" | "skill-usage" => area("skills"),
        "kits" if !write => read("skills"),
        "usage" | "failures" | "system" | "openapi.json" => read("usage"),
        "plugins" | "marketplace" | "kits" | "tool-aliases" => Scope::Admin("plugins"),
        "mcp-servers" => Scope::Admin("mcp"),
        "hooks" | "agents-rules" | "admin-permissions" => Scope::Admin("hooks"),
        "fs" | "ui" | "browser" | "browser-agent" | "ws" => Scope::Admin("fs"),
        "runtimes" | "sandbox" | "control-plane" | "config" | "defaults" | "agent-behavior"
        | "dispatch-config" | "tools-notes" | "agents" => Scope::Admin("runtime"),
        "auth" | "pairings" | "channels" => Scope::Admin("auth"),
        _ => Scope::Admin(ADMIN_OTHER),
    }
}

/// `/api/space/...`: notes, calendar and opening apps are everyday; installing
/// apps, their config (API keys), sandbox and tokens are admin.
fn classify_space(seg: &[&str], write: bool) -> Scope {
    let area = Scope::Area { area: "space", write };
    match seg.get(2).copied() {
        Some("app-token-mode") => Scope::Admin("auth"),
        Some("apps") => match (seg.get(3).copied(), seg.get(4).copied()) {
            (None, _) if !write => area,
            (None, _) => Scope::Admin("plugins"),
            (Some("install-zip" | "register" | "register-local" | "updates"), _) => {
                Scope::Admin("plugins")
            }
            (Some("sandbox-overview"), _) => Scope::Admin("runtime"),
            (Some("status"), _) => area,
            (Some(_), None) if !write => area,
            (Some(_), None) => Scope::Admin("plugins"),
            (Some(_), Some(sub)) => match sub {
                "config" | "env" | "token" | "sqlite" | "mcp" | "update" => {
                    Scope::Admin("plugins")
                }
                "sandbox" | "logs" | "runtime" => Scope::Admin("runtime"),
                _ => area,
            },
        },
        _ => area,
    }
}

/// The chat a request names, when it names one: `?jid=` / `?chatJid=` or the
/// `{jid}` of `/api/chats/{jid}/…`.
pub fn named_chat(path_and_query: &str) -> Option<String> {
    let (path, query) = path_and_query.split_once('?').unwrap_or((path_and_query, ""));
    if let Some(rest) = path.strip_prefix("/api/chats/") {
        let jid = rest.split('/').next().unwrap_or("");
        if !jid.is_empty() {
            return Some(percent_decode(jid));
        }
    }
    if path.starts_with("/api/chat/") || path.starts_with("/api/chats") {
        for pair in query.split('&') {
            if let Some((k, v)) = pair.split_once('=') {
                if k == "jid" || k == "chatJid" || k == "chat_jid" {
                    return Some(percent_decode(v));
                }
            }
        }
    }
    None
}

/// Whether this channel may read a chat it did not open: its own sessions
/// always, a team's or a code session's with that area, anything else only
/// when the level may read every chat.
pub fn may_see_chat(policy: &ChannelPolicy, relay_channel_id: &str, jid: &str) -> bool {
    if jid.starts_with(&format!("app:{relay_channel_id}:")) {
        return true;
    }
    if jid.starts_with("cowork:") {
        return policy.access("cowork") >= Access::Read;
    }
    if jid.starts_with("code:") {
        return policy.access("code") >= Access::Read;
    }
    policy.sees_all_chats()
}

/// Whether the session list should offer `jid` to this channel as someone
/// else's chat: a web or desktop chat, another phone's or an earlier pairing's,
/// a Telegram or other channel chat. Listed read-only — a reply goes back
/// through the device's own session, never into another chat. Schedules,
/// teams, code sessions and virtual workers have their own screens.
pub fn is_other_chat_listed(policy: &ChannelPolicy, relay_channel_id: &str, jid: &str) -> bool {
    const OWN_SCREENS: &[&str] = &["schedule:", "virtual:", "cowork:", "code:"];
    !jid.starts_with(&format!("app:{relay_channel_id}:"))
        && !OWN_SCREENS.iter().any(|p| jid.starts_with(p))
        && may_see_chat(policy, relay_channel_id, jid)
}

/// Whether this channel may send a message into `jid`: its own sessions with
/// write on chat, someone else's listed chat only with `write_all_chats`.
pub fn may_write_chat(policy: &ChannelPolicy, relay_channel_id: &str, jid: &str) -> bool {
    if jid.starts_with(&format!("app:{relay_channel_id}:")) {
        return policy.access("chat") >= Access::Write;
    }
    policy.writes_all_chats() && is_other_chat_listed(policy, relay_channel_id, jid)
}

/// The path a device posts a message into a chat with: `/api/chats/{jid}/message`.
pub fn is_chat_message_path(method: &str, path_and_query: &str) -> bool {
    let path = path_and_query.split('?').next().unwrap_or("");
    method.eq_ignore_ascii_case("POST")
        && path.starts_with("/api/chats/")
        && path.ends_with("/message")
        && path.matches('/').count() == 4
}

/// Where a chat came from, for the session list: `app` (a Connect phone),
/// `web` (the web console or desktop), or `channel` (Telegram and the rest).
pub fn chat_source(jid: &str) -> &'static str {
    if jid.starts_with("app:") {
        "app"
    } else if jid.starts_with("web:") {
        "web"
    } else {
        "channel"
    }
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(if b[i] == b'+' { b' ' } else { b[i] });
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

// ── Credentials in responses ───────────────────────────────────────────────

/// Field names whose values are credentials, compared case-insensitively.
const SECRET_KEYS: &[&str] = &[
    "apikey", "api_key", "secret", "clientsecret", "client_secret", "appsecret", "app_secret",
    "accesstoken", "access_token", "refreshtoken", "refresh_token", "password", "bottoken",
    "bot_token", "encryptionkey", "encryption_key", "token",
];

/// What a hidden credential is replaced with. A device that saves a config
/// back with this value keeps the stored one ([`restore_redacted`]).
pub const REDACTED: &str = "••••••";

/// Blank every credential string in a JSON body. Returns how many were
/// hidden; the body is unchanged when it is not JSON or holds none.
pub fn redact_secrets(body: &str) -> (String, usize) {
    let Ok(mut v) = serde_json::from_str::<serde_json::Value>(body) else {
        return (body.to_string(), 0);
    };
    let n = redact_value(&mut v);
    if n == 0 {
        return (body.to_string(), 0);
    }
    (serde_json::to_string(&v).unwrap_or_else(|_| body.to_string()), n)
}

fn redact_value(v: &mut serde_json::Value) -> usize {
    match v {
        serde_json::Value::Object(map) => {
            let mut n = 0;
            for (k, val) in map.iter_mut() {
                let lk = k.to_ascii_lowercase();
                if SECRET_KEYS.contains(&lk.as_str()) {
                    if let serde_json::Value::String(s) = val {
                        if !s.is_empty() {
                            *s = REDACTED.to_string();
                            n += 1;
                        }
                    }
                } else {
                    n += redact_value(val);
                }
            }
            n
        }
        serde_json::Value::Array(a) => a.iter_mut().map(redact_value).sum(),
        _ => 0,
    }
}

/// Whether a request body sends a hidden credential back as if it were the
/// real one. Such a write is refused: saving it would replace the stored key
/// with the placeholder.
pub fn sends_redacted(body: &str) -> bool {
    body.contains(REDACTED)
}

// ── Stored policy ──────────────────────────────────────────────────────────

/// The policy of DB channel `channel_id`.
pub fn load(db: &Db, channel_id: i64) -> ChannelPolicy {
    match db.get_channel_policy(channel_id) {
        Ok(Some(json)) => serde_json::from_str::<ChannelPolicy>(&json)
            .map(ChannelPolicy::normalized)
            // A row that does not parse grants nothing rather than everything.
            .unwrap_or_else(|_| ChannelPolicy::preset(Preset::Chat)),
        _ => ChannelPolicy::legacy(),
    }
}

pub fn save(db: &Db, channel_id: i64, policy: ChannelPolicy) -> anyhow::Result<ChannelPolicy> {
    let policy = policy.normalized();
    let json = serde_json::to_string(&policy)?;
    db.set_channel_policy(channel_id, &json, &chrono::Utc::now().to_rfc3339())?;
    Ok(policy)
}

/// The profiles a Connect device on DB channel `channel_id` may chat with, as
/// `(folder, name)`: the ones bound to the channel, or every profile when none
/// is bound and the level lets the device write to chat. A channel paired with
/// no profile listed nothing, so a phone with full access saw an empty picker.
pub fn selectable_agents(db: &Db, channel_id: i64) -> Vec<(String, String)> {
    let bound: Vec<(String, String)> = db
        .list_bindings_for_channel(channel_id)
        .unwrap_or_default()
        .into_iter()
        .map(|b| (b.agent.folder, b.agent.name))
        .collect();
    if !bound.is_empty() || load(db, channel_id).access("chat") < Access::Write {
        return bound;
    }
    db.list_agents()
        .unwrap_or_default()
        .into_iter()
        .map(|a| (a.folder, a.name))
        .collect()
}

/// The DB channel whose relay channel id is `relay_id`, for code that only
/// has a chat jid (`app:<relay id>:user:<sender>`).
pub fn db_channel_for_relay(db: &Db, relay_id: &str) -> Option<i64> {
    db.list_channels().ok()?.into_iter().find_map(|c| {
        if c.platform_type != "app" && c.platform_type != "senclaw" {
            return None;
        }
        let creds: serde_json::Value = serde_json::from_str(&c.credentials_json).ok()?;
        (creds["channelId"].as_str() == Some(relay_id)).then_some(c.id)
    })
}

/// The policy that governs an `app:` chat jid, if it is one.
pub fn for_app_jid(db: &Db, jid: &str) -> Option<ChannelPolicy> {
    let relay_id = jid.strip_prefix("app:")?.split(':').next()?;
    let id = db_channel_for_relay(db, relay_id)?;
    Some(load(db, id))
}

// ── Tools an app chat's agent may call ─────────────────────────────────────

fn global_db() -> &'static OnceLock<std::sync::Arc<Db>> {
    static D: OnceLock<std::sync::Arc<Db>> = OnceLock::new();
    &D
}

/// Give the tool check its database (once, at boot). Without it no tool is
/// refused, as before policies existed.
pub fn install_db(db: std::sync::Arc<Db>) {
    let _ = global_db().set(db);
}

/// The scope a tool needs when the agent works for a paired device, `None`
/// for tools every chat has (reading, searching the web, memory, asking).
///
/// The device cannot reach the admin REST routes, so the agent must not be
/// the way around them: a chat-only phone could otherwise ask the agent to
/// add an MCP server or run a shell command.
pub fn tool_scope(name: &str) -> Option<Scope> {
    let w = |area: &'static str, write: bool| Some(Scope::Area { area, write });
    match name {
        "Bash" | "Write" | "Edit" | "MultiEdit" | "NotebookEdit" | "KillShell" | "StopBgJob" => {
            return w("code", true)
        }
        _ => {}
    }
    let tool = name.rsplit("__").next().unwrap_or(name);
    let is_mcp = name.starts_with("mcp__");
    let read_verb = ["_list", "_search", "_get", "_read", "_status", "_stats", "_tree", "_today", "_show"]
        .iter()
        .any(|v| tool.ends_with(v) || tool.contains(&format!("{v}_")));
    let head = tool.split('_').next().unwrap_or("");
    match head {
        "space" => w("space", !read_verb),
        "wiki" | "cog" => w("wiki", !read_verb),
        "schedule" | "background" | "dispatch" | "datagen" => w("auto", !read_verb),
        "kanban" => w("cowork", !read_verb),
        "browser" => Some(Scope::Admin("fs")),
        "sbx" | "js" => w("code", true),
        "link" => Some(Scope::Admin("auth")),
        _ if matches!(
            tool,
            "create_parent" | "create_parent_and_run" | "dispatch_task" | "dispatch_all_tasks"
        ) =>
        {
            w("auto", true)
        }
        // A Space App's own tools act on that app's data.
        _ if is_mcp && !name.starts_with("mcp__core__") && !name.starts_with("mcp__senclaw-") => {
            w("space", !read_verb)
        }
        _ => None,
    }
}

/// Why `tool` is refused in chat `jid`, or `None` when it may run. Only
/// `app:` chats of a channel with a stored policy are limited.
pub fn tool_refusal(jid: &str, tool: &str) -> Option<String> {
    if !jid.starts_with("app:") {
        return None;
    }
    let scope = tool_scope(tool)?;
    let db = global_db().get()?;
    let policy = for_app_jid(db, jid)?;
    if policy.allows(&scope) {
        return None;
    }
    let label = scope.label();
    if let Some(id) = jid
        .strip_prefix("app:")
        .and_then(|r| r.split(':').next())
        .and_then(|relay| db_channel_for_relay(db, relay))
    {
        Activity::record(id, "TOOL", tool, &label, false, 0);
    }
    Some(format!(
        "Error: [channel] This chat comes from a paired phone whose access level does not include `{label}`, so `{tool}` was not run. Tell the person it needs that permission on the computer (Settings → Channels), or do the task without it."
    ))
}

// ── Activity ───────────────────────────────────────────────────────────────

/// Requests kept per channel.
const ACTIVITY_CAP: usize = 200;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ActivityEntry {
    pub at: String,
    pub method: String,
    /// Path without the query string (queries can carry search text).
    pub path: String,
    pub scope: String,
    pub allowed: bool,
    /// Credentials hidden from the response.
    #[serde(skip_serializing_if = "is_zero")]
    pub redacted: usize,
}

fn is_zero(n: &usize) -> bool {
    *n == 0
}

/// The last requests of every channel, in memory only.
pub struct Activity;

fn activity() -> &'static Mutex<HashMap<i64, VecDeque<ActivityEntry>>> {
    static A: OnceLock<Mutex<HashMap<i64, VecDeque<ActivityEntry>>>> = OnceLock::new();
    A.get_or_init(|| Mutex::new(HashMap::new()))
}

impl Activity {
    pub fn record(channel_id: i64, method: &str, path: &str, scope: &str, allowed: bool, redacted: usize) {
        let entry = ActivityEntry {
            at: chrono::Utc::now().to_rfc3339(),
            method: method.to_ascii_uppercase(),
            path: path.split('?').next().unwrap_or("").to_string(),
            scope: scope.to_string(),
            allowed,
            redacted,
        };
        let mut all = activity().lock().unwrap();
        let q = all.entry(channel_id).or_default();
        q.push_front(entry);
        q.truncate(ACTIVITY_CAP);
    }

    /// Newest first.
    pub fn list(channel_id: i64) -> Vec<ActivityEntry> {
        activity()
            .lock()
            .unwrap()
            .get(&channel_id)
            .map(|q| q.iter().cloned().collect())
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn std() -> ChannelPolicy {
        ChannelPolicy::preset(Preset::Standard)
    }

    #[test]
    fn standard_runs_the_day_but_not_the_machine() {
        let p = std();
        assert!(p.allows(&classify("GET", "/api/space/notes")));
        assert!(p.allows(&classify("PUT", "/api/space/notes/3")));
        assert!(p.allows(&classify("POST", "/api/code/sessions")));
        assert!(p.allows(&classify("GET", "/api/llm-config")));
        assert!(!p.allows(&classify("PUT", "/api/llm-config/active")));
        assert!(!p.allows(&classify("POST", "/api/mcp-servers")));
        assert!(!p.allows(&classify("PUT", "/api/hooks")));
        assert!(!p.allows(&classify("GET", "/api/fs/ls?path=/")));
        assert!(!p.allows(&classify("PUT", "/api/auth/mode")));
        assert!(!p.allows(&classify("POST", "/api/skills/install")));
    }

    #[test]
    fn unknown_routes_need_full_access() {
        assert_eq!(classify("GET", "/api/new-thing"), Scope::Admin(ADMIN_OTHER));
        assert_eq!(classify("GET", "/index.html"), Scope::Admin(ADMIN_OTHER));
        assert!(!std().allows(&classify("GET", "/api/new-thing")));
        assert!(ChannelPolicy::preset(Preset::Full).allows(&classify("GET", "/api/new-thing")));
    }

    #[test]
    fn space_apps_split_use_from_install() {
        let p = std();
        assert!(p.allows(&classify("GET", "/api/space/apps")));
        assert!(p.allows(&classify("POST", "/api/space/apps/kaen/start")));
        assert!(p.allows(&classify("GET", "/api/space/apps/kaen/proxy/index.html")));
        assert!(!p.allows(&classify("GET", "/api/space/apps/kaen/config")));
        assert!(!p.allows(&classify("POST", "/api/space/apps/install-zip")));
        assert!(!p.allows(&classify("DELETE", "/api/space/apps/kaen")));
        assert!(!p.allows(&classify("PUT", "/api/space/apps/kaen/sandbox")));
    }

    #[test]
    fn read_only_reads_and_answers_nothing() {
        let p = ChannelPolicy::preset(Preset::Read);
        assert!(p.allows(&classify("GET", "/api/wiki/pages")));
        assert!(p.allows(&classify("POST", "/api/wiki/search")));
        assert!(!p.allows(&classify("POST", "/api/space/notes")));
        assert!(!p.allows(&classify("POST", "/api/chat/permission/respond")));
    }

    #[test]
    fn answering_cards_follows_its_switch() {
        let mut p = std();
        assert!(p.allows(&Scope::Approve));
        p.approve_cards = false;
        assert!(!p.allows(&classify("POST", "/api/chat/permission/respond")));
        assert!(!p.allows(&classify("POST", "/api/chat/plan/respond")));
        assert!(p.allows(&classify("POST", "/api/chat/question/respond")));
    }

    #[test]
    fn a_channel_sees_its_own_chats_and_granted_areas() {
        let p = ChannelPolicy::preset(Preset::Chat);
        assert!(may_see_chat(&p, "c1", "app:c1:user:u"));
        assert!(may_see_chat(&p, "c1", "app:c1:user:u:s-2"));
        assert!(!may_see_chat(&p, "c1", "app:c2:user:u"));
        assert!(!may_see_chat(&p, "c1", "tg:123"));
        assert!(!may_see_chat(&p, "c1", "cowork:t1"));
        assert!(may_see_chat(&std(), "c1", "cowork:t1"));
        assert!(may_see_chat(&ChannelPolicy::legacy(), "c1", "tg:123"));
        assert_eq!(
            named_chat("/api/chat/history?jid=app%3Ac2%3Auser%3Au&limit=5").as_deref(),
            Some("app:c2:user:u")
        );
        assert_eq!(named_chat("/api/chats/tg%3A1/checkpoints").as_deref(), Some("tg:1"));
        assert_eq!(named_chat("/api/chat/states"), None);
    }

    #[test]
    fn credentials_are_hidden_and_counted() {
        let body = r#"{"configs":[{"id":"a","apiKey":"sk-1","model":"m"},{"id":"b","apiKey":""}],"tokens":12}"#;
        let (out, n) = redact_secrets(body);
        assert_eq!(n, 1);
        assert!(!out.contains("sk-1"));
        assert!(out.contains(REDACTED));
        assert!(out.contains("\"tokens\":12"));
        assert_eq!(redact_secrets("not json").1, 0);
        assert!(sends_redacted(&out));
    }

    #[test]
    fn legacy_keeps_full_access_but_not_secrets() {
        let p = ChannelPolicy::legacy();
        assert!(p.legacy && !p.secrets);
        assert!(p.allows(&classify("POST", "/api/mcp-servers")));
        // Saving drops the legacy mark and unknown names.
        let mut q = p.clone();
        q.areas.insert("nope".into(), Access::Write);
        q.admin.insert("nope".into());
        let q = q.normalized();
        assert!(!q.legacy && !q.areas.contains_key("nope") && !q.admin.contains("nope"));
    }

    #[test]
    fn the_cap_only_lowers() {
        let p = ChannelPolicy::preset(Preset::Chat);
        assert_eq!(p.cap_autonomy(Autonomy::Full), Autonomy::Ask);
        let p = std();
        assert_eq!(p.cap_autonomy(Autonomy::Full), Autonomy::Auto);
        assert_eq!(p.cap_autonomy(Autonomy::Ask), Autonomy::Ask);
    }

    #[test]
    fn tools_follow_the_areas() {
        assert_eq!(tool_scope("Bash"), Some(Scope::Area { area: "code", write: true }));
        assert_eq!(tool_scope("Read"), None);
        assert_eq!(tool_scope("mcp__core__space_note_list"), Some(Scope::Area { area: "space", write: false }));
        assert_eq!(tool_scope("mcp__core__space_note_create"), Some(Scope::Area { area: "space", write: true }));
        assert_eq!(tool_scope("mcp__core__wiki_write"), Some(Scope::Area { area: "wiki", write: true }));
        assert_eq!(tool_scope("mcp__core__browser_search"), Some(Scope::Admin("fs")));
        assert_eq!(tool_scope("mcp__core__memory_search"), None);
        assert_eq!(tool_scope("mcp__ssh-manager-mcp__ssh_execute_command"), Some(Scope::Area { area: "space", write: true }));
        let chat = ChannelPolicy::preset(Preset::Chat);
        assert!(!chat.allows(&tool_scope("Bash").unwrap()));
        assert!(std().allows(&tool_scope("Bash").unwrap()));
        assert!(!std().allows(&tool_scope("mcp__core__browser_search").unwrap()));
    }

    /// Every route the daemon serves lands in a named area: a new route
    /// prefix must be added to `classify`, or full access is the only way to
    /// reach it from a phone.
    #[test]
    fn every_documented_route_is_classified() {
        let spec = include_str!("../../docs/openapi-daemon.yaml");
        let mut missing = Vec::new();
        for line in spec.lines() {
            let Some(rest) = line.strip_prefix("  /api") else { continue };
            let path = format!("/api{}", rest.trim_end_matches(':'));
            for m in ["GET", "POST"] {
                if classify(m, &path) == Scope::Admin(ADMIN_OTHER) {
                    missing.push(path.clone());
                }
            }
        }
        missing.dedup();
        assert!(missing.is_empty(), "unclassified routes: {missing:?}");
    }
    #[test]
    fn a_channel_with_no_bound_profile_offers_every_profile_when_it_may_chat() {
        let cfg = crate::config::Config::from_env();
        let db = Db::open_in_memory(&cfg).unwrap();
        let now = "2026-12-09T00:00:00Z";
        let main = db.insert_agent("main", "Main", false, None, None, "", None, now).unwrap();
        db.insert_agent("ssh", "SSH", false, None, None, "", None, now).unwrap();
        let ch = db.insert_channel("senclaw", "iphone", "{}", now).unwrap();

        let folders = |db: &Db| -> Vec<String> {
            selectable_agents(db, ch).into_iter().map(|(f, _)| f).collect()
        };
        save(&db, ch, ChannelPolicy::preset(Preset::Full)).unwrap();
        assert_eq!(folders(&db), vec!["main", "ssh"]);
        save(&db, ch, ChannelPolicy::preset(Preset::Read)).unwrap();
        assert!(folders(&db).is_empty(), "a read-only device picks no profile");

        // A bound profile narrows the list, whatever the level.
        save(&db, ch, ChannelPolicy::preset(Preset::Full)).unwrap();
        db.insert_binding(None, main, ch, None, None, now).unwrap();
        assert_eq!(folders(&db), vec!["main"]);
    }
    #[test]
    fn other_chats_are_offered_only_to_a_level_that_reads_every_chat() {
        let me = "ch_12a01ee1bbc8722c";
        let full = ChannelPolicy::preset(Preset::Full);
        let std = ChannelPolicy::preset(Preset::Standard);
        for jid in ["app:ch_20d27e6fb350e8cc:user:mobile-app", "web:main:mqjccptn", "tg:8782092920:user:1"] {
            assert!(is_other_chat_listed(&full, me, jid), "{jid}");
            assert!(!is_other_chat_listed(&std, me, jid), "{jid}");
        }
        // Its own chats are not "other", and some chats have screens of their own.
        assert!(!is_other_chat_listed(&full, me, &format!("app:{me}:user:mobile-app")));
        assert!(!is_other_chat_listed(&full, me, "schedule:779903fe"));
        assert!(!is_other_chat_listed(&full, me, "cowork:bf887819"));

        // The switch is its own: standard plus every chat, or full without.
        let mut std_all = std.clone();
        std_all.all_chats = Some(true);
        assert!(is_other_chat_listed(&std_all, me, "web:main:x"));
        let mut full_own = full.clone();
        full_own.all_chats = Some(false);
        assert!(!is_other_chat_listed(&full_own, me, "web:main:x"));

        assert_eq!(chat_source("app:ch_x:user:y"), "app");
        assert_eq!(chat_source("web:main:x"), "web");
        assert_eq!(chat_source("tg:1:user:2"), "channel");
    }

    #[test]
    fn writing_into_another_chat_needs_its_own_switch() {
        let me = "ch_12a01ee1bbc8722c";
        let full = ChannelPolicy::preset(Preset::Full);
        assert!(may_write_chat(&full, me, "web:main:x"));
        assert!(!may_write_chat(&full, me, "schedule:1"));
        let mut read_only = full.clone();
        read_only.write_all_chats = Some(false);
        assert!(!may_write_chat(&read_only, me, "web:main:x"));
        assert!(may_write_chat(&read_only, me, &format!("app:{me}:user:u")));
        // Writing needs reading: the switch alone does nothing.
        let mut std = ChannelPolicy::preset(Preset::Standard);
        std.write_all_chats = Some(true);
        assert!(!may_write_chat(&std, me, "web:main:x"));
        std.all_chats = Some(true);
        assert!(may_write_chat(&std, me, "web:main:x"));
        // A level that cannot write chat writes nowhere.
        let mut read = ChannelPolicy::preset(Preset::Read);
        read.all_chats = Some(true);
        read.write_all_chats = Some(true);
        assert!(!may_write_chat(&read, me, "web:main:x"));

        assert!(is_chat_message_path("POST", "/api/chats/web%3Amain%3Ax/message"));
        assert!(!is_chat_message_path("GET", "/api/chats/web%3Amain%3Ax/message"));
        assert!(!is_chat_message_path("POST", "/api/chats/web%3Amain%3Ax/checkpoints"));
    }

    #[test]
    fn a_full_row_stored_before_the_switch_still_reads_every_chat() {
        let json = r#"{"preset":"full","areas":{"chat":"write"},"admin":["other"],"secrets":false,"autonomyCap":"full","approveCards":true}"#;
        let p: ChannelPolicy = serde_json::from_str(json).unwrap();
        assert!(p.sees_all_chats());
        assert!(p.writes_all_chats());
        let json = r#"{"preset":"standard","areas":{"chat":"write"},"admin":[],"secrets":false,"autonomyCap":"auto","approveCards":true}"#;
        let p: ChannelPolicy = serde_json::from_str(json).unwrap();
        assert!(!p.sees_all_chats());
    }
}
