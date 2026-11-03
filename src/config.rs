//! Persistent application, group, and multi-workspace configuration.
//!
//! Stores the user's curated multi-page home screen layout in
//! `%LOCALAPPDATA%\GridLauncher\config.json`.
//!
//! Features:
//! - Multiple independent home screen workspaces with unique IDs and names.
//! - Stable identifiers for workspaces, apps, and groups.
//! - Named groups with arbitrary number of member apps per workspace.
//! - Backward-compatible migration from legacy single-workspace (v1/v2) configs.
//! - Atomic saves via temporary files.

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use serde::{Deserialize, Serialize};
use crate::log;

const CONFIG_VERSION: u32 = 3;
static ID_COUNTER: AtomicU64 = AtomicU64::new(1);

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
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

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct GroupRecord {
    pub id: String,
    pub name: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct WorkspaceRecord {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub apps: Vec<AppRecord>,
    #[serde(default)]
    pub groups: Vec<GroupRecord>,
    #[serde(default)]
    pub order: Vec<String>, // Top-level ordering in this workspace: "app:<id>" or "group:<id>"
}

impl WorkspaceRecord {
    pub fn ensure_consistency(&mut self) {
        normalize_layout(&mut self.apps, &self.groups, &mut self.order);
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct LauncherConfig {
    pub version: u32,
    #[serde(default)]
    pub workspaces: Vec<WorkspaceRecord>,
    #[serde(default)]
    pub active_workspace_id: String,
    // Mirror of the active workspace's layout (and used for seamless v1/v2 migration)
    #[serde(default)]
    pub apps: Vec<AppRecord>,
    #[serde(default)]
    pub groups: Vec<GroupRecord>,
    #[serde(default)]
    pub order: Vec<String>, // Top-level ordering: "app:<id>" or "group:<id>"
}

fn normalize_layout(apps: &mut [AppRecord], groups: &[GroupRecord], order: &mut Vec<String>) {
    let valid_groups: std::collections::HashSet<_> = groups.iter().map(|g| g.id.as_str()).collect();

    // Any apps whose group no longer exists become top-level; also sanitize legacy titles
    for app in apps.iter_mut() {
        if let Some(ref gid) = app.group_id {
            if !valid_groups.contains(gid.as_str()) {
                app.group_id = None;
            }
        }
        let cleaned = crate::apps::strip_file_extensions_and_shortcut_suffix(&app.name);
        if !cleaned.is_empty() && cleaned != app.name {
            app.name = cleaned;
        }
        if app.target.to_lowercase().ends_with(".lnk") {
            let p = std::path::Path::new(&app.target);
            let stem_name = crate::apps::resolve_shortcut_display_name(p);
            if !stem_name.is_empty() && app.name != stem_name && p.exists() {
                let info = crate::apps::resolve_shortcut(p);
                if !info.description.is_empty() && info.description.trim() == app.name.trim() {
                    app.name = stem_name;
                }
            }
        }
    }

    // Build expected top-level items
    let mut expected = Vec::new();
    for g in groups {
        expected.push(format!("group:{}", g.id));
    }
    for a in apps.iter() {
        if a.group_id.is_none() {
            expected.push(format!("app:{}", a.id));
        }
    }

    let expected_set: std::collections::HashSet<_> = expected.iter().cloned().collect();
    let mut new_order: Vec<String> = order
        .iter()
        .filter(|id| expected_set.contains(*id))
        .cloned()
        .collect();
    // Deduplicate order while preserving sequence
    let mut existing_set = std::collections::HashSet::new();
    new_order.retain(|id| existing_set.insert(id.clone()));

    for item in expected {
        if !existing_set.contains(&item) {
            existing_set.insert(item.clone());
            new_order.push(item);
        }
    }
    *order = new_order;
}

fn generate_unique_id(prefix: &str, seed_name: &str) -> String {
    let mut h: u64 = 0xcbf29ce484222325;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let seq = ID_COUNTER.fetch_add(1, Ordering::Relaxed);
    for b in seed_name
        .as_bytes()
        .iter()
        .chain(now.to_le_bytes().iter())
        .chain(seq.to_le_bytes().iter())
    {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    format!("{prefix}-{h:012x}")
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
                    let migrated = cfg.workspaces.is_empty() || cfg.version < CONFIG_VERSION;
                    cfg.post_deserialize();
                    if migrated {
                        save(&cfg);
                    }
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
    /// Called immediately after deserializing from disk to handle v1/v2 -> v3 migration
    /// and populate active workspace mirror fields.
    pub fn post_deserialize(&mut self) {
        if self.workspaces.is_empty() {
            // Migrate legacy single-page configuration into the initial "Home" workspace
            normalize_layout(&mut self.apps, &self.groups, &mut self.order);
            let default_id = "ws-home".to_string();
            self.workspaces.push(WorkspaceRecord {
                id: default_id.clone(),
                name: "Home".to_string(),
                apps: self.apps.clone(),
                groups: self.groups.clone(),
                order: self.order.clone(),
            });
            self.active_workspace_id = default_id;
        } else {
            for ws in &mut self.workspaces {
                if ws.id.trim().is_empty() {
                    ws.id = generate_unique_id("ws", &ws.name);
                }
                if ws.name.trim().is_empty() {
                    ws.name = "Workspace".to_string();
                }
                ws.ensure_consistency();
            }
            if !self.workspaces.iter().any(|w| w.id == self.active_workspace_id) {
                self.active_workspace_id = self.workspaces[0].id.clone();
            }
            self.load_fields_from_active_workspace();
        }
        self.version = CONFIG_VERSION;
    }

    fn ensure_workspaces_initialized(&mut self) {
        if self.workspaces.is_empty() {
            let default_id = if self.active_workspace_id.trim().is_empty() {
                "ws-home".to_string()
            } else {
                self.active_workspace_id.clone()
            };
            self.workspaces.push(WorkspaceRecord {
                id: default_id.clone(),
                name: "Home".to_string(),
                apps: self.apps.clone(),
                groups: self.groups.clone(),
                order: self.order.clone(),
            });
            self.active_workspace_id = default_id;
        } else if !self.workspaces.iter().any(|w| w.id == self.active_workspace_id) {
            self.active_workspace_id = self.workspaces[0].id.clone();
        }
        if self.version < CONFIG_VERSION {
            self.version = CONFIG_VERSION;
        }
    }

    fn sync_fields_to_active_workspace(&mut self) {
        self.ensure_workspaces_initialized();
        let active_id = self.active_workspace_id.clone();
        if let Some(ws) = self.workspaces.iter_mut().find(|w| w.id == active_id) {
            ws.apps = self.apps.clone();
            ws.groups = self.groups.clone();
            ws.order = self.order.clone();
        }
    }

    fn load_fields_from_active_workspace(&mut self) {
        self.ensure_workspaces_initialized();
        let active_id = self.active_workspace_id.clone();
        if let Some(ws) = self.workspaces.iter().find(|w| w.id == active_id) {
            self.apps = ws.apps.clone();
            self.groups = ws.groups.clone();
            self.order = ws.order.clone();
        }
    }

    /// Ensure all groups and apps referenced in `order` actually exist,
    /// and all top-level items are present in `order`.
    pub fn ensure_consistency(&mut self) {
        normalize_layout(&mut self.apps, &self.groups, &mut self.order);
        self.sync_fields_to_active_workspace();
    }

    // -----------------------------------------------------------------
    // Workspace Management Operations
    // -----------------------------------------------------------------

    pub fn active_workspace_index(&self) -> usize {
        self.workspaces
            .iter()
            .position(|w| w.id == self.active_workspace_id)
            .unwrap_or(0)
    }

    #[allow(dead_code)]
    pub fn active_workspace(&self) -> Option<&WorkspaceRecord> {
        self.workspaces
            .iter()
            .find(|w| w.id == self.active_workspace_id)
            .or_else(|| self.workspaces.first())
    }

    /// Creates a new empty workspace, makes it the active workspace immediately, and persists.
    pub fn create_workspace(&mut self, custom_name: Option<&str>) -> String {
        self.ensure_consistency();

        let name = match custom_name.map(str::trim).filter(|s| !s.is_empty()) {
            Some(n) => n.to_string(),
            None => {
                let mut n = self.workspaces.len() + 1;
                loop {
                    let candidate = format!("Workspace {n}");
                    if !self.workspaces.iter().any(|w| w.name.eq_ignore_ascii_case(&candidate)) {
                        break candidate;
                    }
                    n += 1;
                }
            }
        };

        let mut ws_id = generate_unique_id("ws", &name);
        while self.workspaces.iter().any(|w| w.id == ws_id) {
            ws_id = generate_unique_id("ws", &name);
        }

        self.workspaces.push(WorkspaceRecord {
            id: ws_id.clone(),
            name,
            apps: Vec::new(),
            groups: Vec::new(),
            order: Vec::new(),
        });

        self.active_workspace_id = ws_id.clone();
        self.load_fields_from_active_workspace();
        save(self);
        ws_id
    }

    /// Switches the active workspace by workspace ID.
    pub fn switch_workspace(&mut self, workspace_id: &str) -> bool {
        self.ensure_consistency();
        if !self.workspaces.iter().any(|w| w.id == workspace_id) {
            return false;
        }
        if self.active_workspace_id != workspace_id {
            self.active_workspace_id = workspace_id.to_string();
            self.load_fields_from_active_workspace();
            save(self);
        }
        true
    }

    /// Switches the active workspace by index in `self.workspaces`.
    pub fn switch_workspace_by_index(&mut self, index: usize) -> bool {
        self.ensure_consistency();
        let Some(ws_id) = self.workspaces.get(index).map(|w| w.id.clone()) else {
            return false;
        };
        self.switch_workspace(&ws_id)
    }

    /// Renames a workspace if `new_name` is non-empty after trimming.
    pub fn rename_workspace(&mut self, workspace_id: &str, new_name: &str) -> bool {
        let trimmed = new_name.trim();
        if trimmed.is_empty() {
            return false;
        }
        self.ensure_consistency();
        if let Some(ws) = self.workspaces.iter_mut().find(|w| w.id == workspace_id) {
            ws.name = trimmed.to_string();
            save(self);
            true
        } else {
            false
        }
    }

    /// Deletes a workspace by ID.
    /// Guarantees at least one workspace remains at all times.
    /// Does not delete any application executables or shortcuts on disk.
    pub fn delete_workspace(&mut self, workspace_id: &str) -> bool {
        self.ensure_consistency();
        if self.workspaces.len() <= 1 {
            return false;
        }
        let Some(idx) = self.workspaces.iter().position(|w| w.id == workspace_id) else {
            return false;
        };
        let was_active = self.active_workspace_id == workspace_id;
        self.workspaces.remove(idx);

        if was_active {
            let next_idx = if idx > 0 { idx - 1 } else { 0 };
            self.active_workspace_id = self.workspaces[next_idx].id.clone();
        }
        self.load_fields_from_active_workspace();
        save(self);
        true
    }

    /// Moves an application from the currently active workspace to `target_workspace_index`
    /// at `target_slot`, switching the active workspace to the destination workspace.
    pub fn move_app_to_workspace(
        &mut self,
        app_id: &str,
        target_workspace_index: usize,
        target_slot: usize,
    ) -> bool {
        self.ensure_consistency();
        let src_ws_idx = self.active_workspace_index();
        if target_workspace_index >= self.workspaces.len() || src_ws_idx == target_workspace_index {
            return false;
        }

        let Some(app_pos) = self.workspaces[src_ws_idx]
            .apps
            .iter()
            .position(|a| a.id == app_id)
        else {
            return false;
        };

        let mut moved_app = self.workspaces[src_ws_idx].apps.remove(app_pos);
        let src_tag = format!("app:{app_id}");
        self.workspaces[src_ws_idx].order.retain(|t| t != &src_tag);
        self.workspaces[src_ws_idx].ensure_consistency();

        // Moving to another workspace places the app on the top-level grid of that workspace
        moved_app.group_id = None;

        let dest_ws = &mut self.workspaces[target_workspace_index];
        if let Some(existing) = dest_ws.apps.iter_mut().find(|a| {
            a.id == moved_app.id
                || (!moved_app.target.is_empty()
                    && a.target.eq_ignore_ascii_case(&moved_app.target))
        }) {
            // Avoid creating duplicates in destination workspace; reposition existing entry
            existing.group_id = None;
            let existing_tag = format!("app:{}", existing.id);
            dest_ws.order.retain(|t| t != &existing_tag);
            let slot = target_slot.min(dest_ws.order.len());
            dest_ws.order.insert(slot, existing_tag);
        } else {
            let tag = format!("app:{}", moved_app.id);
            dest_ws.apps.push(moved_app);
            dest_ws.order.retain(|t| t != &tag);
            let slot = target_slot.min(dest_ws.order.len());
            dest_ws.order.insert(slot, tag);
        }
        dest_ws.ensure_consistency();

        self.active_workspace_id = self.workspaces[target_workspace_index].id.clone();
        self.load_fields_from_active_workspace();
        save(self);
        true
    }

    /// Searches across all workspaces for an existing `AppRecord` matching `id`.
    pub fn find_app(&self, app_id: &str) -> Option<&AppRecord> {
        self.apps
            .iter()
            .find(|a| a.id == app_id)
            .or_else(|| {
                self.workspaces
                    .iter()
                    .flat_map(|w| w.apps.iter())
                    .find(|a| a.id == app_id)
            })
    }

    // -----------------------------------------------------------------
    // Active Workspace Item & Group Operations
    // -----------------------------------------------------------------

    pub fn add_app(&mut self, record: AppRecord) -> bool {
        self.ensure_workspaces_initialized();
        // Prevent exact duplicates by id or (target path + arguments) within the active workspace
        if self.apps.iter().any(|a| {
            a.id == record.id
                || (!record.target.is_empty()
                    && a.target.eq_ignore_ascii_case(&record.target)
                    && a.arguments.trim().eq_ignore_ascii_case(record.arguments.trim()))
        }) {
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
        self.sync_fields_to_active_workspace();
        save(self);
        true
    }

    pub fn remove_app(&mut self, app_id: &str) -> bool {
        self.ensure_workspaces_initialized();
        let before = self.apps.len();
        self.apps.retain(|a| a.id != app_id);
        let tag = format!("app:{app_id}");
        self.order.retain(|id| id != &tag);
        if self.apps.len() != before {
            self.sync_fields_to_active_workspace();
            save(self);
            true
        } else {
            false
        }
    }

    pub fn create_group(&mut self, name: &str) -> String {
        self.ensure_workspaces_initialized();
        let gid = generate_unique_id("group", name);
        self.groups.push(GroupRecord {
            id: gid.clone(),
            name: name.to_string(),
        });
        self.order.push(format!("group:{gid}"));
        self.sync_fields_to_active_workspace();
        save(self);
        gid
    }

    pub fn rename_group(&mut self, group_id: &str, new_name: &str) -> bool {
        let trimmed = new_name.trim();
        if trimmed.is_empty() {
            return false;
        }
        self.ensure_workspaces_initialized();
        if let Some(g) = self.groups.iter_mut().find(|g| g.id == group_id) {
            g.name = trimmed.to_string();
            self.sync_fields_to_active_workspace();
            save(self);
            true
        } else {
            false
        }
    }

    pub fn delete_group(&mut self, group_id: &str) -> bool {
        self.ensure_workspaces_initialized();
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
        self.ensure_workspaces_initialized();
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
        self.ensure_workspaces_initialized();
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
        self.ensure_workspaces_initialized();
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
        self.sync_fields_to_active_workspace();
        save(self);
        true
    }

    /// Reorders items in `self.order` from `from_index` to `to_index`.
    pub fn reorder_items(&mut self, from_index: usize, to_index: usize) -> bool {
        self.ensure_workspaces_initialized();
        if from_index >= self.order.len() || to_index >= self.order.len() || from_index == to_index {
            return false;
        }
        let item = self.order.remove(from_index);
        let dest = to_index.min(self.order.len());
        self.order.insert(dest, item);
        self.sync_fields_to_active_workspace();
        save(self);
        true
    }

    /// Creates a new group containing both `app1_id` and `app2_id`.
    /// The new group takes the position of `app2_id` in `self.order`.
    pub fn group_two_apps(&mut self, app1_id: &str, app2_id: &str) -> Option<String> {
        if app1_id == app2_id {
            return None;
        }
        self.ensure_workspaces_initialized();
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

    // Use cached apps (up to 36 to keep home screen clean and uncluttered initially)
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
        workspaces: Vec::new(),
        active_workspace_id: String::new(),
        apps,
        groups: Vec::new(),
        order: Vec::new(),
    };
    cfg.ensure_consistency();
    save(&cfg);
    cfg
}
