//! Channel lifecycle management.
//! Channels represent messaging platform connections (Telegram bot, Feishu app, etc.).

use std::sync::Mutex;

use anyhow::Result;

use crate::db::Db;
use crate::types::Channel;

pub struct ChannelManager {
    on_changed: Mutex<Option<Box<dyn Fn() + Send + 'static>>>,
}

impl ChannelManager {
    pub fn new() -> Self {
        Self {
            on_changed: Mutex::new(None),
        }
    }

    pub fn set_on_changed(&self, cb: Box<dyn Fn() + Send + 'static>) {
        if let Ok(mut guard) = self.on_changed.lock() {
            *guard = Some(cb);
        }
    }

    fn fire_changed(&self) {
        if let Ok(guard) = self.on_changed.lock() {
            if let Some(ref cb) = *guard {
                cb();
            }
        }
    }

    pub fn create(
        &self,
        db: &Db,
        platform_type: &str,
        name: &str,
        credentials_json: &str,
        now: &str,
        policy: Option<crate::channels::policy::ChannelPolicy>,
    ) -> Result<Channel> {
        let id = db.insert_channel(platform_type, name, credentials_json, now)?;
        // A Connect device paired from now on gets a level, standard unless the
        // pairing chose one. Stored before the change fires, so the channel
        // never connects without it.
        if platform_type == "app" || platform_type == "senclaw" {
            use crate::channels::policy::{self, ChannelPolicy, Preset};
            policy::save(db, id, policy.unwrap_or_else(|| ChannelPolicy::preset(Preset::Standard)))?;
            // And the main profile, so the phone has someone to talk to the
            // moment it connects; more can be bound later.
            if let Ok(Some(main)) = db.get_agent_by_folder("main") {
                db.insert_binding(None, main.id, id, None, None, now)?;
            }
        }
        self.fire_changed();
        db.get_channel(id)?
            .ok_or_else(|| anyhow::anyhow!("Channel {id} not found after insert"))
    }

    pub fn get(&self, db: &Db, id: i64) -> Result<Option<Channel>> {
        db.get_channel(id)
    }

    pub fn list(&self, db: &Db) -> Result<Vec<Channel>> {
        db.list_channels()
    }

    pub fn delete(&self, db: &Db, id: i64) -> Result<()> {
        db.delete_channel(id)?;
        self.fire_changed();
        Ok(())
    }

    pub fn update(
        &self,
        db: &Db,
        id: i64,
        name: Option<&str>,
        credentials_json: Option<&str>,
        now: &str,
    ) -> Result<()> {
        db.update_channel(id, name, credentials_json, now)?;
        self.fire_changed();
        Ok(())
    }
}

impl Default for ChannelManager {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::ChannelManager;

    #[test]
    fn a_paired_connect_channel_starts_bound_to_the_main_profile() {
        let cfg = crate::config::Config::from_env();
        let db = crate::db::Db::open_in_memory(&cfg).unwrap();
        let now = "2026-12-09T00:00:00Z";
        db.insert_agent("main", "Main", false, None, None, "", None, now).unwrap();
        let cm = ChannelManager::new();

        let phone = cm.create(&db, "senclaw", "iphone", "{}", now, None).unwrap();
        let bound = db.list_bindings_for_channel(phone.id).unwrap();
        assert_eq!(bound.len(), 1);
        assert_eq!(bound[0].agent.folder, "main");

        // Other platforms bind nothing on their own.
        let tg = cm.create(&db, "telegram", "bot", "{}", now, None).unwrap();
        assert!(db.list_bindings_for_channel(tg.id).unwrap().is_empty());
    }
}
