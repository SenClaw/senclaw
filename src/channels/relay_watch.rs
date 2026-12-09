//! Which other chat each paired phone is looking at.
//!
//! A phone receives the live events (tool steps, state, replies) of its own
//! `app:` sessions only. When it opens someone else's chat — a web or desktop
//! session it may read — it says so through `POST /api/relay/watch`, and the
//! app-event forwarder also mirrors that chat's events to it. One chat per
//! device: opening another replaces it, leaving the screen clears it.
//!
//! In memory only: a restart forgets every watch, and the phone sets it again
//! when it reconnects with the screen open.

use std::collections::HashMap;
use std::sync::{OnceLock, RwLock};

fn table() -> &'static RwLock<HashMap<String, String>> {
    static T: OnceLock<RwLock<HashMap<String, String>>> = OnceLock::new();
    T.get_or_init(|| RwLock::new(HashMap::new()))
}

/// `relay_channel_id` now watches `jid`, or nothing when `None`.
pub fn set(relay_channel_id: &str, jid: Option<&str>) {
    let Ok(mut t) = table().write() else { return };
    match jid {
        Some(j) if !j.is_empty() => {
            t.insert(relay_channel_id.to_string(), j.to_string());
        }
        _ => {
            t.remove(relay_channel_id);
        }
    }
}

/// The relay channels watching `jid`.
pub fn watchers(jid: &str) -> Vec<String> {
    table()
        .read()
        .map(|t| t.iter().filter(|(_, j)| j.as_str() == jid).map(|(r, _)| r.clone()).collect())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_watched_chat_per_device() {
        set("ch_watch_a", Some("web:main:1"));
        set("ch_watch_b", Some("web:main:1"));
        assert_eq!(watchers("web:main:1").len(), 2);
        set("ch_watch_a", Some("web:main:2"));
        assert_eq!(watchers("web:main:1"), vec!["ch_watch_b".to_string()]);
        assert_eq!(watchers("web:main:2"), vec!["ch_watch_a".to_string()]);
        set("ch_watch_a", None);
        set("ch_watch_b", None);
        assert!(watchers("web:main:1").is_empty() && watchers("web:main:2").is_empty());
    }
}
