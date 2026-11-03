//! Persistent application and group configuration.
//!
//! Stores the user's curated home screen layout in
//! `%LOCALAPPDATA%\GridLauncher\config.json`.
//!
//! Features:
//! - Stable identifiers for apps and groups.
//! - Named groups with arbitrary number of member apps.
//! - Atomic saves via temporary files.
//! - Graceful fallback/seeding from cache on initial upgrade.

use std::fs;
use std::path::PathBuf;
use serde::{Deserialize, Serialize};
use crate::log;

const CONFIG_VERSION: u32 = 2;

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct AppRecord {
    pub id: String,
    pub name: String,
    pub target: String,           // Full exe path, .lnk path, or shell:AppsFolder ID
    #[serde(default)]
    pub arguments: String,
    #[serde(default)]
    pub working_dir: String,
    pub icon_file: Option<String>,// Relative to %LOCALAPPDATA%\GridLauncher\cache\icons
    #[serde(default)]
    pub full_bleed: bool,
    #[serde(default)]
    pub group_id: Option<String>, // None = on main home screen, Some = inside a group
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct GroupRecord {
    pub id: String,
    pub name: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct LauncherConfig {
    pub version: u32,
    pub apps: Vec<AppRecord>,
    pub groups: Vec<GroupRecord>,
    #[serde(default)]
    pub order: Vec<String>, // Top-level ordering: "app:<id>" or "group:<id>"
}

pub fn config_path() -> Option<PathBuf> {
    crate::cache::data_dir().map(|d| d.join("config.json"))
}

pub fn load() -> LauncherConfig {
    let Some(path) = config_path() else { return LauncherConfig::default() };
    if path.exists() {
        if let Ok(text) = fs::read_to_string(&path) {
            match serde_json::from_str::<LauncherConfig>(&text) {
                Ok(mut cfg) => {
                    cfg.ensure_consistency();
                    return cfg;
                }
                Err(e) => {
                    log!("config: parse error ({e}), re-seeding");
                }
            }
        }
    }
    // Seed initial configuration from cache or discovery so user starts with a clean home screen
    seed_initial()
}

pub fn save(cfg: &LauncherConfig) {
    let Some(path) = config_path() else { return };
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let tmp = path.with_extension("json.tmp");
    let result = serde_json::to_vec_pretty(cfg)
        .map_err(std::io::Error::other)
        .and_then(|bytes| fs::write(&tmp, bytes))
        .and_then(|()| fs::rename(&tmp, &path));
    if let Err(e) = result {
        log!("config: save failed: {e}");
    }
}

impl LauncherConfig {
    /// Ensure all groups and apps referenced in `order` actually exist,
    /// and all top-level items are present in `order`.
    pub fn ensure_consistency(&mut self) {
        let valid_groups: std::collections::HashSet<_> = self.groups.iter().map(|g| g.id.as_str()).collect();

        // Any apps whose group no longer exists become top-level
        for app in &mut self.apps {
            if let Some(ref gid) = app.group_id {
                if !valid_groups.contains(gid.as_str()) {
                    app.group_id = None;
                }
            }
        }

        // Build expected top-level items
        let mut expected = Vec::new();
        for g in &self.groups {
            expected.push(format!("group:{}", g.id));
        }
        for a in &self.apps {
            if a.group_id.is_none() {
                expected.push(format!("app:{}", a.id));
            }
        }

        let expected_set: std::collections::HashSet<_> = expected.iter().cloned().collect();
        let mut new_order: Vec<String> = self.order.iter().filter(|id| expected_set.contains(*id)).cloned().collect();
        let existing_set: std::collections::HashSet<_> = new_order.iter().cloned().collect();

        for item in expected {
            if !existing_set.contains(&item) {
                new_order.push(item);
            }
        }
        self.order = new_order;
    }

    pub fn add_app(&mut self, record: AppRecord) -> bool {
        // Prevent exact duplicates by target path or id
        if self.apps.iter().any(|a| a.id == record.id || (!record.target.is_empty() && a.target.eq_ignore_ascii_case(&record.target))) {
            return false;
        }
        let tag = if record.group_id.is_none() {
            Some(format!("app:{}", record.id))
        } else {
            None
        };
        self.apps.push(record);
        if let Some(t) = tag {
            self.order.push(t);
        }
        save(self);
        true
    }

    pub fn remove_app(&mut self, app_id: &str) -> bool {
        let before = self.apps.len();
        self.apps.retain(|a| a.id != app_id);
        let tag = format!("app:{app_id}");
        self.order.retain(|id| id != &tag);
        if self.apps.len() != before {
            save(self);
            true
        } else {
            false
        }
    }

    pub fn create_group(&mut self, name: &str) -> String {
        let mut h: u64 = 0xcbf29ce484222325;
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        for b in name.as_bytes().iter().chain(now.to_le_bytes().iter()) {
            h ^= *b as u64;
            h = h.wrapping_mul(0x100000001b3);
        }
        let gid = format!("group-{h:012x}");
        self.groups.push(GroupRecord {
            id: gid.clone(),
            name: name.to_string(),
        });
        self.order.push(format!("group:{gid}"));
        save(self);
        gid
    }

    pub fn rename_group(&mut self, group_id: &str, new_name: &str) -> bool {
        let trimmed = new_name.trim();
        if trimmed.is_empty() {
            return false;
        }
        if let Some(g) = self.groups.iter_mut().find(|g| g.id == group_id) {
            g.name = trimmed.to_string();
            save(self);
            true
        } else {
            false
        }
    }

    pub fn delete_group(&mut self, group_id: &str) -> bool {
        let before = self.groups.len();
        self.groups.retain(|g| g.id != group_id);
        if self.groups.len() == before {
            return false;
        }
        // Ungroup all apps belonging to this group back to the home screen
        for app in &mut self.apps {
            if app.group_id.as_deref() == Some(group_id) {
                app.group_id = None;
            }
        }
        let tag = format!("group:{group_id}");
        self.order.retain(|id| id != &tag);
        self.ensure_consistency();
        save(self);
        true
    }

    pub fn move_app_to_group(&mut self, app_id: &str, target_group_id: Option<String>) -> bool {
        if let Some(app) = self.apps.iter_mut().find(|a| a.id == app_id) {
            app.group_id = target_group_id;
            self.ensure_consistency();
            save(self);
            true
        } else {
            false
        }
    }

    /// Extracts an application from its group and places it at a specific index
    /// on the main home screen grid.
    pub fn extract_app_from_group_to_index(&mut self, app_id: &str, target_home_index: usize) -> bool {
        let Some(app) = self.apps.iter_mut().find(|a| a.id == app_id) else { return false };
        app.group_id = None;
        let tag = format!("app:{app_id}");
        self.order.retain(|t| t != &tag);
        let dest = target_home_index.min(self.order.len());
        self.order.insert(dest, tag);
        self.ensure_consistency();
        save(self);
        true
    }

    /// Reorders applications within a group.
    pub fn reorder_apps_in_group(&mut self, group_id: &str, from_idx: usize, to_idx: usize) -> bool {
        let group_app_indices: Vec<usize> = self.apps.iter().enumerate()
            .filter(|(_, a)| a.group_id.as_deref() == Some(group_id))
            .map(|(i, _)| i)
            .collect();

        if from_idx >= group_app_indices.len() || to_idx >= group_app_indices.len() || from_idx == to_idx {
            return false;
        }

        let real_from = group_app_indices[from_idx];
        let app = self.apps.remove(real_from);

        let new_group_indices: Vec<usize> = self.apps.iter().enumerate()
            .filter(|(_, a)| a.group_id.as_deref() == Some(group_id))
            .map(|(i, _)| i)
            .collect();

        let dest = if to_idx < new_group_indices.len() {
            new_group_indices[to_idx]
        } else {
            self.apps.len()
        };
        self.apps.insert(dest, app);
        save(self);
        true
    }

    /// Reorders items in `self.order` from `from_index` to `to_index`.
    pub fn reorder_items(&mut self, from_index: usize, to_index: usize) -> bool {
        if from_index >= self.order.len() || to_index >= self.order.len() || from_index == to_index {
            return false;
        }
        let item = self.order.remove(from_index);
        let dest = to_index.min(self.order.len());
        self.order.insert(dest, item);
        save(self);
        true
    }

    /// Creates a new group containing both `app1_id` and `app2_id`.
    /// The new group takes the position of `app2_id` in `self.order`.
    pub fn group_two_apps(&mut self, app1_id: &str, app2_id: &str) -> Option<String> {
        if app1_id == app2_id {
            return None;
        }
        // Verify both apps exist
        let app1_exists = self.apps.iter().any(|a| a.id == app1_id);
        let app2_exists = self.apps.iter().any(|a| a.id == app2_id);
        if !app1_exists || !app2_exists {
            return None;
        }

        let count = self.groups.len() + 1;
        let group_name = format!("Folder {count}");
        let gid = self.create_group(&group_name);

        // Assign both apps to the new group
        for app in &mut self.apps {
            if app.id == app1_id || app.id == app2_id {
                app.group_id = Some(gid.clone());
            }
        }

        // Adjust order: put group where app2 was, remove app1 and app2
        let tag1 = format!("app:{app1_id}");
        let tag2 = format!("app:{app2_id}");
        let group_tag = format!("group:{gid}");

        // Find index of app2
        if let Some(pos2) = self.order.iter().position(|t| t == &tag2) {
            self.order[pos2] = group_tag.clone();
            self.order.retain(|t| t != &tag1);
        } else {
            self.order.retain(|t| t != &tag1 && t != &tag2);
            self.order.push(group_tag.clone());
        }

        // In create_group, group_tag was pushed at the end; make sure there are no duplicate group_tags
        let mut seen = false;
        self.order.retain(|t| {
            if t == &group_tag {
                if !seen {
                    seen = true;
                    true
                } else {
                    false
                }
            } else {
                true
            }
        });

        self.ensure_consistency();
        save(self);
        Some(gid)
    }
}

/// Initial seed: loads existing apps from cache, picks a clean set of user-facing apps,
/// and saves as the starting `config.json`.
fn seed_initial() -> LauncherConfig {
    let cached = crate::cache::load();
    let mut apps = Vec::new();

    // Use cached apps (up to 32 to keep home screen clean and uncluttered initially)
    for c in cached.into_iter().take(36) {
        let icon_file = if c.icon.is_some() {
            Some(crate::cache::icon_file_name(&c.id))
        } else {
            None
        };
        apps.push(AppRecord {
            id: c.id.clone(),
            name: c.name,
            target: c.id,
            arguments: String::new(),
            working_dir: String::new(),
            icon_file,
            full_bleed: c.full_bleed,
            group_id: None,
        });
    }

    let mut cfg = LauncherConfig {
        version: CONFIG_VERSION,
        apps,
        groups: Vec::new(),
        order: Vec::new(),
    };
    cfg.ensure_consistency();
    save(&cfg);
    cfg
}
