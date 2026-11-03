//! Persistent application, group, and multi-workspace configuration.
#![allow(dead_code)]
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
use crate::widgets::{
    DEFAULT_GRID_COLUMNS, StickyChecklistItem, StickyNoteItem, TodoTaskItem, WidgetRecord,
    WidgetType, clamp_widget_span, compute_app_grid_positions, compute_grid_columns,
    find_initial_widget_grid_position, generate_widget_entity_id, grid_cell_to_pixel_rect,
    insert_widget_into_grid_order, now_unix_secs, pixel_pos_to_grid_cell, pixel_size_to_grid_span,
    registry_entry, resolve_widget_grid_placement, solve_unified_grid_layout,
};

const CONFIG_VERSION: u32 = 4;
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
    #[serde(default)]
    pub widgets: Vec<WidgetRecord>,
    #[serde(default)]
    pub grid_order: Vec<String>, // Unified grid ordering: "app:<id>", "group:<id>", or "widget:<id>"
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct AppDragResolution {
    pub valid: bool,
    pub drag_onto_item: bool,
    pub drag_target_index: i32,
    pub drop_slot: i32,
    pub drop_indicator_visible: bool,
    pub drop_indicator_x: f32,
    pub drop_indicator_y: f32,
    pub drop_indicator_h: f32,
}

impl WorkspaceRecord {
    pub fn ensure_consistency(&mut self) {
        let max_widget_col = self
            .widgets
            .iter()
            .map(|w| w.grid_col + w.col_span.max(1))
            .max()
            .unwrap_or(DEFAULT_GRID_COLUMNS);
        let cols = max_widget_col.clamp(DEFAULT_GRID_COLUMNS, 8);
        let screen_w = if cols > 6 { 1920 } else { 1440 };
        self.ensure_consistency_for_grid(cols, screen_w);
    }

    pub fn ensure_consistency_for_grid(&mut self, columns: i32, screen_w: i32) {
        normalize_layout(&mut self.apps, &self.groups, &mut self.order);
        let ws_id = self.id.clone();
        let cols = columns.clamp(4, 8);
        let mut seen_widget_ids = std::collections::HashSet::new();
        self.widgets.retain_mut(|w| {
            if w.id.trim().is_empty() {
                w.id = generate_widget_entity_id("widget", w.widget_type.as_str());
            }
            w.workspace_id = ws_id.clone();
            w.normalize_for_grid(cols, screen_w);
            seen_widget_ids.insert(w.id.clone())
        });

        // Ensure no two widgets overlap in grid coordinates
        let mut placed: Vec<WidgetRecord> = Vec::with_capacity(self.widgets.len());
        for mut w in self.widgets.drain(..) {
            let (col, row) = resolve_widget_grid_placement(
                &placed,
                w.grid_col,
                w.grid_row,
                w.col_span,
                w.row_span,
                cols,
                Some(&w.id),
            );
            w.grid_col = col;
            w.grid_row = row;
            let (px, py, pw, ph) =
                grid_cell_to_pixel_rect(col, row, w.col_span, w.row_span, screen_w, cols);
            w.x = px;
            w.y = py;
            w.width = pw;
            w.height = ph;
            placed.push(w);
        }
        self.widgets = placed;

        normalize_grid_order(&self.order, &self.widgets, &mut self.grid_order, cols);
        solve_unified_grid_layout(
            &self.order,
            &self.grid_order,
            &mut self.widgets,
            cols,
            screen_w,
            None,
        );
    }

    pub fn compute_app_grid_positions(&self, columns: i32) -> Vec<(i32, i32)> {
        let cols = columns.clamp(4, 8);
        let mut widgets_clone = self.widgets.clone();
        let mut grid_order = self.grid_order.clone();
        normalize_grid_order(&self.order, &widgets_clone, &mut grid_order, cols);
        solve_unified_grid_layout(
            &self.order,
            &grid_order,
            &mut widgets_clone,
            cols,
            1920,
            None,
        )
        .app_positions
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
    #[serde(default)]
    pub widgets: Vec<WidgetRecord>,
    #[serde(default)]
    pub grid_order: Vec<String>, // Unified grid ordering: "app:<id>", "group:<id>", or "widget:<id>"
    #[serde(skip)]
    pub active_columns: i32,
    #[serde(skip)]
    pub active_screen_w: i32,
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

/// Synchronizes `grid_order` (which contains `"app:<id>"`, `"group:<id>"`, and `"widget:<id>"`)
/// with the normalized `order` and visible `widgets`.
fn normalize_grid_order(
    order: &[String],
    widgets: &[WidgetRecord],
    grid_order: &mut Vec<String>,
    columns: i32,
) {
    let cols = columns.clamp(4, 8);
    let valid_items: std::collections::HashSet<&str> = order.iter().map(|s| s.as_str()).collect();
    let valid_widgets: std::collections::HashSet<String> = widgets
        .iter()
        .filter(|w| w.visible)
        .map(|w| format!("widget:{}", w.id))
        .collect();

    if grid_order.is_empty() {
        let app_positions = compute_app_grid_positions(order.len(), widgets, cols);
        let mut combined: Vec<(i32, i32, u8, String)> =
            Vec::with_capacity(order.len() + widgets.len());
        for w in widgets.iter().filter(|w| w.visible) {
            combined.push((w.grid_row, w.grid_col, 0, format!("widget:{}", w.id)));
        }
        for (tag, &(c, r)) in order.iter().zip(app_positions.iter()) {
            combined.push((r, c, 1, tag.clone()));
        }
        combined.sort_by(|a, b| (a.0, a.1, a.2).cmp(&(b.0, b.1, b.2)));
        *grid_order = combined.into_iter().map(|(_, _, _, t)| t).collect();
        return;
    }

    // 1. Retain only valid items and visible widgets, deduplicated
    let mut seen = std::collections::HashSet::new();
    grid_order.retain(|t| {
        let valid = valid_items.contains(t.as_str()) || valid_widgets.contains(t.as_str());
        valid && seen.insert(t.clone())
    });

    // 2. Ensure the relative order of app/group slots in `grid_order` matches `order`,
    //    and append any newly added app/group items from `order`.
    let existing_item_count = grid_order
        .iter()
        .filter(|t| t.starts_with("app:") || t.starts_with("group:"))
        .count();
    let mut order_iter = order.iter();
    for slot in grid_order.iter_mut() {
        if slot.starts_with("app:") || slot.starts_with("group:") {
            if let Some(next_item) = order_iter.next() {
                *slot = next_item.clone();
            }
        }
    }
    if order.len() > existing_item_count {
        for remaining in order_iter {
            grid_order.push(remaining.clone());
        }
    }

    // 3. Insert any newly added visible widgets that are not yet in `grid_order` at their reading-order coordinates
    let present_widgets: std::collections::HashSet<String> = grid_order
        .iter()
        .filter(|t| t.starts_with("widget:"))
        .cloned()
        .collect();
    for w in widgets.iter().filter(|w| w.visible) {
        let w_tag = format!("widget:{}", w.id);
        if !present_widgets.contains(&w_tag) {
            insert_widget_into_grid_order(
                grid_order,
                widgets,
                &w.id,
                w.grid_col,
                w.grid_row,
                w.col_span.max(1),
                w.row_span.max(1),
                cols,
            );
        }
    }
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
    static SAVE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = SAVE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let Some(path) = config_path() else { return };
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let seq = ID_COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp = path.with_extension(format!("json.{seq}.tmp"));
    let result = serde_json::to_vec_pretty(cfg)
        .map_err(std::io::Error::other)
        .and_then(|bytes| fs::write(&tmp, bytes))
        .and_then(|()| {
            let res = fs::rename(&tmp, &path);
            if res.is_err() {
                let _ = fs::remove_file(&tmp);
            }
            res
        });
    if let Err(e) = result {
        log!("config: save failed: {e}");
    }
}

impl LauncherConfig {
    pub fn effective_columns(&self) -> i32 {
        if (4..=8).contains(&self.active_columns) {
            self.active_columns
        } else {
            let max_w_col = self
                .widgets
                .iter()
                .map(|w| w.grid_col + w.col_span.max(1))
                .max()
                .unwrap_or(DEFAULT_GRID_COLUMNS);
            max_w_col.clamp(DEFAULT_GRID_COLUMNS, 8)
        }
    }

    pub fn effective_screen_w(&self) -> i32 {
        if self.active_screen_w >= 800 {
            self.active_screen_w
        } else if self.effective_columns() > 6 {
            1920
        } else {
            1440
        }
    }

    /// Called immediately after deserializing from disk to handle v1/v2 -> v3 migration
    /// and populate active workspace mirror fields.
    pub fn post_deserialize(&mut self) {
        if self.workspaces.is_empty() {
            // Migrate legacy single-page configuration into the initial "Home" workspace
            normalize_layout(&mut self.apps, &self.groups, &mut self.order);
            let default_id = "ws-home".to_string();
            let mut ws = WorkspaceRecord {
                id: default_id.clone(),
                name: "Home".to_string(),
                apps: self.apps.clone(),
                groups: self.groups.clone(),
                order: self.order.clone(),
                widgets: self.widgets.clone(),
                grid_order: self.grid_order.clone(),
            };
            ws.ensure_consistency();
            self.grid_order = ws.grid_order.clone();
            self.widgets = ws.widgets.clone();
            self.workspaces.push(ws);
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
            let mut ws = WorkspaceRecord {
                id: default_id.clone(),
                name: "Home".to_string(),
                apps: self.apps.clone(),
                groups: self.groups.clone(),
                order: self.order.clone(),
                widgets: self.widgets.clone(),
                grid_order: self.grid_order.clone(),
            };
            ws.ensure_consistency();
            self.grid_order = ws.grid_order.clone();
            self.workspaces.push(ws);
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
        let cols = self.effective_columns();
        let screen_w = self.effective_screen_w();
        let active_id = self.active_workspace_id.clone();
        if let Some(ws) = self.workspaces.iter_mut().find(|w| w.id == active_id) {
            ws.apps = self.apps.clone();
            ws.groups = self.groups.clone();
            ws.order = self.order.clone();
            ws.widgets = self.widgets.clone();
            ws.grid_order = self.grid_order.clone();
            ws.ensure_consistency_for_grid(cols, screen_w);
            self.widgets = ws.widgets.clone();
            self.grid_order = ws.grid_order.clone();
        }
    }

    fn load_fields_from_active_workspace(&mut self) {
        self.ensure_workspaces_initialized();
        let active_id = self.active_workspace_id.clone();
        if let Some(ws) = self.workspaces.iter().find(|w| w.id == active_id) {
            self.apps = ws.apps.clone();
            self.groups = ws.groups.clone();
            self.order = ws.order.clone();
            self.widgets = ws.widgets.clone();
            self.grid_order = ws.grid_order.clone();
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
            widgets: Vec::new(),
            grid_order: Vec::new(),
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
        let item_tag = self.order[from_index].clone();
        let target_item_tag = self.order[to_index].clone();

        let item = self.order.remove(from_index);
        let dest = to_index.min(self.order.len());
        self.order.insert(dest, item);

        // Also reflect this reorder inside `grid_order` relative to widgets
        if let Some(grid_from) = self.grid_order.iter().position(|t| t == &item_tag) {
            self.grid_order.remove(grid_from);
            let grid_dest = self
                .grid_order
                .iter()
                .position(|t| t == &target_item_tag)
                .map(|pos| if to_index > from_index { pos + 1 } else { pos })
                .unwrap_or(self.grid_order.len());
            let insert_pos = grid_dest.min(self.grid_order.len());
            self.grid_order.insert(insert_pos, item_tag);
        }

        self.sync_fields_to_active_workspace();
        save(self);
        true
    }

    /// Moves an application/group item relative to a widget in the unified grid order.
    /// If `before` is true, the item is inserted immediately before the widget; otherwise immediately after.
    pub fn move_item_relative_to_widget(&mut self, item_id: &str, widget_id: &str, before: bool) -> bool {
        self.ensure_workspaces_initialized();
        let item_tag = if self.groups.iter().any(|g| g.id == item_id) {
            format!("group:{item_id}")
        } else {
            format!("app:{item_id}")
        };
        let widget_tag = format!("widget:{widget_id}");

        let Some(from_pos) = self.grid_order.iter().position(|t| t == &item_tag) else {
            return false;
        };
        self.grid_order.remove(from_pos);

        let Some(widget_pos) = self.grid_order.iter().position(|t| t == &widget_tag) else {
            self.grid_order.insert(from_pos.min(self.grid_order.len()), item_tag);
            return false;
        };

        let insert_pos = if before {
            widget_pos
        } else {
            widget_pos + 1
        };
        self.grid_order.insert(insert_pos.min(self.grid_order.len()), item_tag.clone());

        // Reconstruct `self.order` from `grid_order` to preserve reading sequence
        self.order = self
            .grid_order
            .iter()
            .filter(|t| t.starts_with("app:") || t.starts_with("group:"))
            .cloned()
            .collect();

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

    // -----------------------------------------------------------------
    // Active Workspace Widget Operations (Unified Home Screen Grid)
    // -----------------------------------------------------------------

    /// Adds a new widget of `widget_type` to the currently active workspace,
    /// placing it at the first available non-overlapping grid cell span alongside application icons.
    pub fn add_widget(
        &mut self,
        widget_type: WidgetType,
        screen_w: i32,
        _screen_h: i32,
    ) -> String {
        self.ensure_workspaces_initialized();
        let cols = compute_grid_columns(screen_w);
        let entry = registry_entry(widget_type);
        let (cs, rs) = clamp_widget_span(
            widget_type,
            entry.default_col_span,
            entry.default_row_span,
            cols,
        );
        let (col, row) = find_initial_widget_grid_position(
            &self.widgets,
            self.order.len(),
            cs,
            rs,
            cols,
        );
        let ws_id = self.active_workspace_id.clone();
        let mut record = WidgetRecord::new_at_grid(
            widget_type,
            &ws_id,
            col,
            row,
            cs,
            rs,
            screen_w,
            cols,
        );
        while self.widgets.iter().any(|w| w.id == record.id) {
            record.id = generate_widget_entity_id("widget", entry.type_id);
        }
        let wid = record.id.clone();
        self.widgets.push(record);
        self.sync_fields_to_active_workspace();
        save(self);
        wid
    }

    /// Removes a widget instance by ID from the active workspace without deleting any external files.
    pub fn remove_widget(&mut self, widget_id: &str) -> bool {
        self.ensure_workspaces_initialized();
        let before = self.widgets.len();
        self.widgets.retain(|w| w.id != widget_id);
        if self.widgets.len() != before {
            self.sync_fields_to_active_workspace();
            save(self);
            true
        } else {
            false
        }
    }

    /// Repositions a widget on the active workspace by grid cell `(desired_col, desired_row)`,
    /// clamping to valid grid bounds and preventing overlap with other widgets.
    /// If `desired_col` or `desired_row` is out-of-bounds (col < 0, row < 0, or col + col_span > columns),
    /// rejects the movement and returns `false`.
    pub fn move_widget_grid(
        &mut self,
        widget_id: &str,
        desired_col: i32,
        desired_row: i32,
        columns: i32,
        screen_w: i32,
    ) -> bool {
        self.ensure_workspaces_initialized();
        let cols = columns.clamp(4, 8);
        let Some(idx) = self.widgets.iter().position(|w| w.id == widget_id) else {
            return false;
        };
        let cs = self.widgets[idx].col_span.clamp(1, cols);
        let rs = self.widgets[idx].row_span.max(1);

        let max_col = (cols - cs).max(0);
        if desired_col < 0 || desired_row < 0 || desired_col > max_col {
            return false;
        }

        let (col, row) = resolve_widget_grid_placement(
            &self.widgets,
            desired_col,
            desired_row,
            cs,
            rs,
            cols,
            Some(widget_id),
        );
        let (px, py, pw, ph) = grid_cell_to_pixel_rect(col, row, cs, rs, screen_w, cols);
        self.widgets[idx].grid_col = col;
        self.widgets[idx].grid_row = row;
        self.widgets[idx].col_span = cs;
        self.widgets[idx].row_span = rs;
        self.widgets[idx].x = px;
        self.widgets[idx].y = py;
        self.widgets[idx].width = pw;
        self.widgets[idx].height = ph;

        // Keep unified `grid_order` in sync with the new widget position
        insert_widget_into_grid_order(
            &mut self.grid_order,
            &self.widgets,
            widget_id,
            col,
            row,
            cs,
            rs,
            cols,
        );

        self.sync_fields_to_active_workspace();
        save(self);
        true
    }

    /// Repositions a widget on the active workspace from pixel coordinates, snapping to the unified home screen grid.
    pub fn move_widget(
        &mut self,
        widget_id: &str,
        desired_x: i32,
        desired_y: i32,
        screen_w: i32,
        _screen_h: i32,
    ) -> bool {
        let cols = compute_grid_columns(screen_w);
        let (col, row) = pixel_pos_to_grid_cell(desired_x, desired_y, screen_w, cols);
        self.move_widget_grid(widget_id, col, row, cols, screen_w)
    }

    /// Resizes a widget on the active workspace by grid cell spans `(desired_col_span, desired_row_span)`,
    /// clamping to valid spans and resolving any overlap.
    pub fn resize_widget_grid(
        &mut self,
        widget_id: &str,
        desired_col_span: i32,
        desired_row_span: i32,
        columns: i32,
        screen_w: i32,
    ) -> bool {
        self.ensure_workspaces_initialized();
        let cols = columns.clamp(4, 8);
        let Some(idx) = self.widgets.iter().position(|w| w.id == widget_id) else {
            return false;
        };
        let wtype = self.widgets[idx].widget_type;
        let cur_col = self.widgets[idx].grid_col;
        let cur_row = self.widgets[idx].grid_row;
        let (cs, rs) = clamp_widget_span(wtype, desired_col_span, desired_row_span, cols);
        let (col, row) = resolve_widget_grid_placement(
            &self.widgets,
            cur_col,
            cur_row,
            cs,
            rs,
            cols,
            Some(widget_id),
        );
        let (px, py, pw, ph) = grid_cell_to_pixel_rect(col, row, cs, rs, screen_w, cols);
        self.widgets[idx].grid_col = col;
        self.widgets[idx].grid_row = row;
        self.widgets[idx].col_span = cs;
        self.widgets[idx].row_span = rs;
        self.widgets[idx].x = px;
        self.widgets[idx].y = py;
        self.widgets[idx].width = pw;
        self.widgets[idx].height = ph;

        insert_widget_into_grid_order(
            &mut self.grid_order,
            &self.widgets,
            widget_id,
            col,
            row,
            cs,
            rs,
            cols,
        );

        self.sync_fields_to_active_workspace();
        save(self);
        true
    }

    /// Resizes a widget on the active workspace from pixel dimensions, snapping to the unified home screen grid.
    pub fn resize_widget(
        &mut self,
        widget_id: &str,
        desired_width: i32,
        desired_height: i32,
        screen_w: i32,
        _screen_h: i32,
    ) -> bool {
        self.ensure_workspaces_initialized();
        let Some(idx) = self.widgets.iter().position(|w| w.id == widget_id) else {
            return false;
        };
        let wtype = self.widgets[idx].widget_type;
        let cols = compute_grid_columns(screen_w);
        let (cs, rs) = pixel_size_to_grid_span(wtype, desired_width, desired_height, cols);
        self.resize_widget_grid(widget_id, cs, rs, cols, screen_w)
    }

    /// Moves a widget from the active workspace to `target_workspace_index` at grid cell `(desired_col, desired_row)`.
    pub fn move_widget_to_workspace_grid(
        &mut self,
        widget_id: &str,
        target_workspace_index: usize,
        desired_col: i32,
        desired_row: i32,
        columns: i32,
        screen_w: i32,
    ) -> bool {
        self.ensure_consistency();
        let cols = columns.clamp(4, 8);
        let src_ws_idx = self.active_workspace_index();
        if target_workspace_index >= self.workspaces.len() || src_ws_idx == target_workspace_index {
            return false;
        }
        let Some(pos) = self.workspaces[src_ws_idx]
            .widgets
            .iter()
            .position(|w| w.id == widget_id)
        else {
            return false;
        };
        let mut moved = self.workspaces[src_ws_idx].widgets.remove(pos);
        let dest_ws = &mut self.workspaces[target_workspace_index];
        let (cs, rs) = clamp_widget_span(moved.widget_type, moved.col_span, moved.row_span, cols);
        let (col, row) = resolve_widget_grid_placement(
            &dest_ws.widgets,
            desired_col,
            desired_row,
            cs,
            rs,
            cols,
            Some(&moved.id),
        );
        let (px, py, pw, ph) = grid_cell_to_pixel_rect(col, row, cs, rs, screen_w, cols);
        moved.workspace_id = dest_ws.id.clone();
        moved.grid_col = col;
        moved.grid_row = row;
        moved.col_span = cs;
        moved.row_span = rs;
        moved.x = px;
        moved.y = py;
        moved.width = pw;
        moved.height = ph;
        dest_ws.widgets.retain(|w| w.id != moved.id);
        dest_ws.widgets.push(moved);
        dest_ws.ensure_consistency_for_grid(cols, screen_w);

        self.active_workspace_id = self.workspaces[target_workspace_index].id.clone();
        self.load_fields_from_active_workspace();
        save(self);
        true
    }

    /// Moves a widget from the active workspace to `target_workspace_index`,
    /// preserving all widget configuration and persistent data.
    pub fn move_widget_to_workspace(
        &mut self,
        widget_id: &str,
        target_workspace_index: usize,
        desired_x: i32,
        desired_y: i32,
        screen_w: i32,
        _screen_h: i32,
    ) -> bool {
        let cols = compute_grid_columns(screen_w);
        let (col, row) = pixel_pos_to_grid_cell(desired_x, desired_y, screen_w, cols);
        self.move_widget_to_workspace_grid(
            widget_id,
            target_workspace_index,
            col,
            row,
            cols,
            screen_w,
        )
    }

    /// Recalculates widget grid placement across all workspaces when the home screen column count
    /// or window width changes (e.g. window resize or DPI change), ensuring all widgets stay
    /// within `[0 .. columns)` without overlapping.
    pub fn recalculate_grid_for_columns(&mut self, columns: i32, screen_w: i32) {
        let cols = columns.clamp(4, 8);
        self.sync_fields_to_active_workspace();
        for ws in &mut self.workspaces {
            ws.ensure_consistency_for_grid(cols, screen_w);
        }
        self.load_fields_from_active_workspace();
    }

    // --- Image Widget Mutations ---

    pub fn set_widget_images(
        &mut self,
        widget_id: &str,
        paths: Vec<String>,
        append: bool,
    ) -> bool {
        self.ensure_workspaces_initialized();
        let Some(w) = self.widgets.iter_mut().find(|w| w.id == widget_id) else {
            return false;
        };
        let clean: Vec<String> = paths
            .into_iter()
            .map(|p| p.trim().to_string())
            .filter(|p| !p.is_empty())
            .collect();
        if clean.is_empty() {
            return false;
        }
        if append {
            for p in clean {
                if !w.image_config.images.iter().any(|existing| existing.eq_ignore_ascii_case(&p)) {
                    w.image_config.images.push(p);
                }
            }
            w.image_config.active_index = w.image_config.images.len().saturating_sub(1);
        } else {
            w.image_config.images = clean;
            w.image_config.active_index = 0;
        }
        w.image_config.normalize();
        self.sync_fields_to_active_workspace();
        save(self);
        true
    }

    pub fn remove_widget_current_image(&mut self, widget_id: &str) -> bool {
        self.ensure_workspaces_initialized();
        let Some(w) = self.widgets.iter_mut().find(|w| w.id == widget_id) else {
            return false;
        };
        if w.image_config.images.is_empty() {
            return false;
        }
        let idx = w.image_config.active_index.min(w.image_config.images.len() - 1);
        w.image_config.images.remove(idx);
        w.image_config.normalize();
        self.sync_fields_to_active_workspace();
        save(self);
        true
    }

    pub fn step_widget_image(&mut self, widget_id: &str, delta: i32) -> bool {
        self.ensure_workspaces_initialized();
        let Some(w) = self.widgets.iter_mut().find(|w| w.id == widget_id) else {
            return false;
        };
        let len = w.image_config.images.len();
        if len <= 1 {
            return false;
        }
        let cur = w.image_config.active_index as i32;
        let next = (cur + delta).rem_euclid(len as i32) as usize;
        w.image_config.active_index = next;
        self.sync_fields_to_active_workspace();
        save(self);
        true
    }

    pub fn set_widget_image_display_mode(&mut self, widget_id: &str, mode: &str) -> bool {
        self.ensure_workspaces_initialized();
        let Some(w) = self.widgets.iter_mut().find(|w| w.id == widget_id) else {
            return false;
        };
        let normalized = match mode.trim().to_ascii_lowercase().as_str() {
            "contain" => "contain",
            "stretch" => "stretch",
            _ => "cover",
        };
        w.image_config.display_mode = normalized.to_string();
        self.sync_fields_to_active_workspace();
        save(self);
        true
    }

    pub fn toggle_widget_slideshow(&mut self, widget_id: &str) -> bool {
        self.ensure_workspaces_initialized();
        let Some(w) = self.widgets.iter_mut().find(|w| w.id == widget_id) else {
            return false;
        };
        w.image_config.slideshow_enabled = !w.image_config.slideshow_enabled;
        self.sync_fields_to_active_workspace();
        save(self);
        true
    }

    pub fn cycle_widget_slideshow_interval(&mut self, widget_id: &str) -> bool {
        self.ensure_workspaces_initialized();
        let Some(w) = self.widgets.iter_mut().find(|w| w.id == widget_id) else {
            return false;
        };
        w.image_config.slideshow_interval_secs = match w.image_config.slideshow_interval_secs {
            5 => 10,
            10 => 30,
            30 => 60,
            _ => 5,
        };
        self.sync_fields_to_active_workspace();
        save(self);
        true
    }

    // --- Sticky Notes Widget Mutations ---

    pub fn add_sticky_note(&mut self, widget_id: &str) -> Option<String> {
        self.ensure_workspaces_initialized();
        let w = self.widgets.iter_mut().find(|w| w.id == widget_id)?;
        let next_num = w.sticky_config.notes.len() + 1;
        let current_color = w
            .sticky_config
            .notes
            .get(w.sticky_config.active_note_index)
            .map(|n| n.color.clone())
            .unwrap_or_else(|| "yellow".to_string());
        let note = StickyNoteItem {
            id: generate_widget_entity_id("note", &format!("Note {next_num}")),
            title: format!("Note {next_num}"),
            content: String::new(),
            color: current_color,
            format_mode: "text".to_string(),
            checklist: Vec::new(),
        };
        let nid = note.id.clone();
        w.sticky_config.notes.push(note);
        w.sticky_config.active_note_index = w.sticky_config.notes.len() - 1;
        self.sync_fields_to_active_workspace();
        save(self);
        Some(nid)
    }

    pub fn delete_sticky_note(&mut self, widget_id: &str, note_index: usize) -> bool {
        self.ensure_workspaces_initialized();
        let Some(w) = self.widgets.iter_mut().find(|w| w.id == widget_id) else {
            return false;
        };
        if note_index >= w.sticky_config.notes.len() {
            return false;
        }
        w.sticky_config.notes.remove(note_index);
        w.sticky_config.normalize();
        self.sync_fields_to_active_workspace();
        save(self);
        true
    }

    pub fn select_sticky_note(&mut self, widget_id: &str, note_index: usize) -> bool {
        self.ensure_workspaces_initialized();
        let Some(w) = self.widgets.iter_mut().find(|w| w.id == widget_id) else {
            return false;
        };
        if note_index >= w.sticky_config.notes.len() {
            return false;
        }
        w.sticky_config.active_note_index = note_index;
        self.sync_fields_to_active_workspace();
        save(self);
        true
    }

    /// Updates the active note's title and content. If `save_now` is false, updates
    /// in-memory state immediately and defers disk write to the debounced flush timer.
    pub fn update_sticky_note_content(
        &mut self,
        widget_id: &str,
        title: &str,
        content: &str,
        save_now: bool,
    ) -> bool {
        self.ensure_workspaces_initialized();
        let Some(w) = self.widgets.iter_mut().find(|w| w.id == widget_id) else {
            return false;
        };
        w.sticky_config.normalize();
        let idx = w.sticky_config.active_note_index;
        if let Some(note) = w.sticky_config.notes.get_mut(idx) {
            if !title.trim().is_empty() {
                note.title = title.trim().to_string();
            }
            note.content = content.to_string();
            self.sync_fields_to_active_workspace();
            if save_now {
                save(self);
            }
            true
        } else {
            false
        }
    }

    pub fn set_sticky_note_color(&mut self, widget_id: &str, color: &str) -> bool {
        self.ensure_workspaces_initialized();
        let Some(w) = self.widgets.iter_mut().find(|w| w.id == widget_id) else {
            return false;
        };
        w.sticky_config.normalize();
        let idx = w.sticky_config.active_note_index;
        if let Some(note) = w.sticky_config.notes.get_mut(idx) {
            note.color = color.trim().to_ascii_lowercase();
            w.sticky_config.normalize();
            self.sync_fields_to_active_workspace();
            save(self);
            true
        } else {
            false
        }
    }

    pub fn set_sticky_note_format_mode(&mut self, widget_id: &str, mode: &str) -> bool {
        self.ensure_workspaces_initialized();
        let Some(w) = self.widgets.iter_mut().find(|w| w.id == widget_id) else {
            return false;
        };
        w.sticky_config.normalize();
        let idx = w.sticky_config.active_note_index;
        if let Some(note) = w.sticky_config.notes.get_mut(idx) {
            let target_mode = match mode.trim().to_ascii_lowercase().as_str() {
                "bullets" => "bullets",
                "checklist" => "checklist",
                _ => "text",
            };
            // When switching to bullets, prefix non-empty lines with "• " if not already prefixed
            if target_mode == "bullets" && !note.content.trim().is_empty() {
                let formatted: Vec<String> = note
                    .content
                    .lines()
                    .map(|line| {
                        let t = line.trim_start();
                        if t.is_empty() || t.starts_with("• ") || t.starts_with("- ") {
                            line.to_string()
                        } else {
                            format!("• {t}")
                        }
                    })
                    .collect();
                note.content = formatted.join("\n");
            }
            note.format_mode = target_mode.to_string();
            self.sync_fields_to_active_workspace();
            save(self);
            true
        } else {
            false
        }
    }

    pub fn add_sticky_checklist_item(&mut self, widget_id: &str, text: &str) -> bool {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return false;
        }
        self.ensure_workspaces_initialized();
        let Some(w) = self.widgets.iter_mut().find(|w| w.id == widget_id) else {
            return false;
        };
        w.sticky_config.normalize();
        let idx = w.sticky_config.active_note_index;
        if let Some(note) = w.sticky_config.notes.get_mut(idx) {
            note.checklist.push(StickyChecklistItem {
                id: generate_widget_entity_id("chk", trimmed),
                text: trimmed.to_string(),
                checked: false,
            });
            self.sync_fields_to_active_workspace();
            save(self);
            true
        } else {
            false
        }
    }

    pub fn toggle_sticky_checklist_item(&mut self, widget_id: &str, item_id: &str) -> bool {
        self.ensure_workspaces_initialized();
        let Some(w) = self.widgets.iter_mut().find(|w| w.id == widget_id) else {
            return false;
        };
        w.sticky_config.normalize();
        let idx = w.sticky_config.active_note_index;
        if let Some(note) = w.sticky_config.notes.get_mut(idx) {
            if let Some(item) = note.checklist.iter_mut().find(|c| c.id == item_id) {
                item.checked = !item.checked;
                self.sync_fields_to_active_workspace();
                save(self);
                return true;
            }
        }
        false
    }

    pub fn delete_sticky_checklist_item(&mut self, widget_id: &str, item_id: &str) -> bool {
        self.ensure_workspaces_initialized();
        let Some(w) = self.widgets.iter_mut().find(|w| w.id == widget_id) else {
            return false;
        };
        w.sticky_config.normalize();
        let idx = w.sticky_config.active_note_index;
        if let Some(note) = w.sticky_config.notes.get_mut(idx) {
            let before = note.checklist.len();
            note.checklist.retain(|c| c.id != item_id);
            if note.checklist.len() != before {
                self.sync_fields_to_active_workspace();
                save(self);
                return true;
            }
        }
        false
    }

    // --- Clock & Date Widget Mutations ---

    pub fn toggle_clock_24h(&mut self, widget_id: &str) -> bool {
        self.ensure_workspaces_initialized();
        let Some(w) = self.widgets.iter_mut().find(|w| w.id == widget_id) else {
            return false;
        };
        w.clock_config.use_24h = !w.clock_config.use_24h;
        self.sync_fields_to_active_workspace();
        save(self);
        true
    }

    pub fn toggle_clock_seconds(&mut self, widget_id: &str) -> bool {
        self.ensure_workspaces_initialized();
        let Some(w) = self.widgets.iter_mut().find(|w| w.id == widget_id) else {
            return false;
        };
        w.clock_config.show_seconds = !w.clock_config.show_seconds;
        self.sync_fields_to_active_workspace();
        save(self);
        true
    }

    pub fn toggle_clock_weekday(&mut self, widget_id: &str) -> bool {
        self.ensure_workspaces_initialized();
        let Some(w) = self.widgets.iter_mut().find(|w| w.id == widget_id) else {
            return false;
        };
        w.clock_config.show_weekday = !w.clock_config.show_weekday;
        self.sync_fields_to_active_workspace();
        save(self);
        true
    }

    pub fn cycle_clock_date_format(&mut self, widget_id: &str) -> bool {
        self.ensure_workspaces_initialized();
        let Some(w) = self.widgets.iter_mut().find(|w| w.id == widget_id) else {
            return false;
        };
        w.clock_config.date_format = match w.clock_config.date_format.as_str() {
            "long" => "short".to_string(),
            "short" => "iso".to_string(),
            _ => "long".to_string(),
        };
        self.sync_fields_to_active_workspace();
        save(self);
        true
    }

    // --- To-do List Widget Mutations ---

    pub fn add_todo_task(
        &mut self,
        widget_id: &str,
        title: &str,
        priority: &str,
        due_date: &str,
    ) -> Option<String> {
        let trimmed = title.trim();
        if trimmed.is_empty() {
            return None;
        }
        self.ensure_workspaces_initialized();
        let w = self.widgets.iter_mut().find(|w| w.id == widget_id)?;
        // Prevent accidental rapid duplicate task creation (same incomplete title added within 2 seconds)
        let now = now_unix_secs();
        if w.todo_config.tasks.iter().any(|t| {
            !t.completed
                && t.title.eq_ignore_ascii_case(trimmed)
                && now.saturating_sub(t.created_at) <= 2
        }) {
            return None;
        }
        let prio = match priority.trim().to_ascii_lowercase().as_str() {
            "high" => "high",
            "medium" => "medium",
            "low" => "low",
            _ => "none",
        };
        let tid = generate_widget_entity_id("task", trimmed);
        let order = w.todo_config.tasks.len() as i32;
        w.todo_config.tasks.push(TodoTaskItem {
            id: tid.clone(),
            title: trimmed.to_string(),
            completed: false,
            order,
            created_at: now,
            due_date: due_date.trim().to_string(),
            priority: prio.to_string(),
        });
        w.todo_config.normalize();
        self.sync_fields_to_active_workspace();
        save(self);
        Some(tid)
    }

    pub fn toggle_todo_task(&mut self, widget_id: &str, task_id: &str) -> bool {
        self.ensure_workspaces_initialized();
        let Some(w) = self.widgets.iter_mut().find(|w| w.id == widget_id) else {
            return false;
        };
        if let Some(t) = w.todo_config.tasks.iter_mut().find(|t| t.id == task_id) {
            t.completed = !t.completed;
            self.sync_fields_to_active_workspace();
            save(self);
            true
        } else {
            false
        }
    }

    pub fn edit_todo_task(&mut self, widget_id: &str, task_id: &str, new_title: &str) -> bool {
        let trimmed = new_title.trim();
        if trimmed.is_empty() {
            return false;
        }
        self.ensure_workspaces_initialized();
        let Some(w) = self.widgets.iter_mut().find(|w| w.id == widget_id) else {
            return false;
        };
        if let Some(t) = w.todo_config.tasks.iter_mut().find(|t| t.id == task_id) {
            t.title = trimmed.to_string();
            self.sync_fields_to_active_workspace();
            save(self);
            true
        } else {
            false
        }
    }

    pub fn delete_todo_task(&mut self, widget_id: &str, task_id: &str) -> bool {
        self.ensure_workspaces_initialized();
        let Some(w) = self.widgets.iter_mut().find(|w| w.id == widget_id) else {
            return false;
        };
        let before = w.todo_config.tasks.len();
        w.todo_config.tasks.retain(|t| t.id != task_id);
        if w.todo_config.tasks.len() != before {
            w.todo_config.normalize();
            self.sync_fields_to_active_workspace();
            save(self);
            true
        } else {
            false
        }
    }

    pub fn reorder_todo_task(&mut self, widget_id: &str, task_id: &str, dir: i32) -> bool {
        self.ensure_workspaces_initialized();
        let Some(w) = self.widgets.iter_mut().find(|w| w.id == widget_id) else {
            return false;
        };
        let len = w.todo_config.tasks.len();
        let Some(idx) = w.todo_config.tasks.iter().position(|t| t.id == task_id) else {
            return false;
        };
        let target_idx = if dir < 0 {
            if idx == 0 {
                return false;
            }
            idx - 1
        } else if dir > 0 {
            if idx + 1 >= len {
                return false;
            }
            idx + 1
        } else {
            return false;
        };
        w.todo_config.tasks.swap(idx, target_idx);
        w.todo_config.normalize();
        self.sync_fields_to_active_workspace();
        save(self);
        true
    }

    pub fn cycle_todo_task_priority(&mut self, widget_id: &str, task_id: &str) -> bool {
        self.ensure_workspaces_initialized();
        let Some(w) = self.widgets.iter_mut().find(|w| w.id == widget_id) else {
            return false;
        };
        if let Some(t) = w.todo_config.tasks.iter_mut().find(|t| t.id == task_id) {
            t.priority = match t.priority.as_str() {
                "none" => "low".to_string(),
                "low" => "medium".to_string(),
                "medium" => "high".to_string(),
                _ => "none".to_string(),
            };
            self.sync_fields_to_active_workspace();
            save(self);
            true
        } else {
            false
        }
    }

    pub fn cycle_todo_task_due_date(&mut self, widget_id: &str, task_id: &str) -> bool {
        self.ensure_workspaces_initialized();
        let Some(w) = self.widgets.iter_mut().find(|w| w.id == widget_id) else {
            return false;
        };
        if let Some(t) = w.todo_config.tasks.iter_mut().find(|t| t.id == task_id) {
            t.due_date = match t.due_date.as_str() {
                "" => "Today".to_string(),
                "Today" => "Tomorrow".to_string(),
                "Tomorrow" => "This Week".to_string(),
                _ => String::new(),
            };
            self.sync_fields_to_active_workspace();
            save(self);
            true
        } else {
            false
        }
    }

    pub fn clear_completed_todo_tasks(&mut self, widget_id: &str) -> bool {
        self.ensure_workspaces_initialized();
        let Some(w) = self.widgets.iter_mut().find(|w| w.id == widget_id) else {
            return false;
        };
        let before = w.todo_config.tasks.len();
        w.todo_config.tasks.retain(|t| !t.completed);
        if w.todo_config.tasks.len() != before {
            w.todo_config.normalize();
            self.sync_fields_to_active_workspace();
            save(self);
            true
        } else {
            false
        }
    }

    pub fn flush_save(&mut self) {
        self.sync_fields_to_active_workspace();
        save(self);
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
        widgets: Vec::new(),
        grid_order: Vec::new(),
        active_columns: 0,
        active_screen_w: 0,
    };
    cfg.ensure_consistency();
    save(&cfg);
    cfg
}
