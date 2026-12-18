//! Persistent application, group, and multi-workspace configuration.
#![allow(dead_code)]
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
    StickyChecklistItem, StickyLineItem, StickyNoteItem, TextSpan, TodoTaskItem, WidgetRecord,
    WidgetType, advance_reading_pos, clamp_widget_span, compute_app_grid_positions,
    compute_grid_columns, find_first_free_rect, find_initial_widget_grid_position,
    generate_widget_entity_id, grid_cell_to_pixel_rect, insert_widget_into_grid_order,
    mark_rect_occupied, now_unix_secs, parse_line_format, pixel_pos_to_grid_cell, pixel_size_to_grid_span,
    registry_entry, resolve_widget_grid_placement, widget_cells_overlap_any,
};

const CONFIG_VERSION: u32 = 4;
static ID_COUNTER: AtomicU64 = AtomicU64::new(1);

pub fn default_grid_coord() -> i32 {
    -1
}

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
    #[serde(default = "default_grid_coord")]
    pub grid_col: i32,
    #[serde(default = "default_grid_coord")]
    pub grid_row: i32,
    #[serde(flatten)]
    pub extra: std::collections::HashMap<String, serde_json::Value>,
}

impl Default for AppRecord {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            target: String::new(),
            arguments: String::new(),
            working_dir: String::new(),
            icon_file: None,
            full_bleed: false,
            group_id: None,
            grid_col: -1,
            grid_row: -1,
            extra: std::collections::HashMap::new(),
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct GroupRecord {
    pub id: String,
    pub name: String,
    #[serde(default = "default_grid_coord")]
    pub grid_col: i32,
    #[serde(default = "default_grid_coord")]
    pub grid_row: i32,
    #[serde(flatten)]
    pub extra: std::collections::HashMap<String, serde_json::Value>,
}

impl AppRecord {
    pub fn new_simple(id: &str, name: &str, target: &str) -> Self {
        Self {
            id: id.to_string(),
            name: name.to_string(),
            target: target.to_string(),
            arguments: String::new(),
            working_dir: String::new(),
            icon_file: None,
            full_bleed: false,
            group_id: None,
            grid_col: -1,
            grid_row: -1,
            extra: std::collections::HashMap::new(),
        }
    }
}

impl Default for GroupRecord {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            grid_col: -1,
            grid_row: -1,
            extra: std::collections::HashMap::new(),
        }
    }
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
    #[serde(flatten)]
    pub extra: std::collections::HashMap<String, serde_json::Value>,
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
        let area = crate::desktop::target_rect();
        let screen_w = (area.right - area.left).max(800);
        let cols = crate::widgets::compute_grid_columns(screen_w);
        self.ensure_consistency_for_grid(cols, screen_w);
    }

    pub fn ensure_consistency_for_grid(&mut self, columns: i32, screen_w: i32) {
        normalize_layout(&mut self.apps, &self.groups, &mut self.order);
        let ws_id = self.id.clone();
        let cols = crate::widgets::clamp_columns(columns);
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

        // Sync resolved non-overlapping positions to apps and groups
        let app_positions = self.compute_app_grid_positions(cols);
        for (tag, &(c, r)) in self.order.iter().zip(app_positions.iter()) {
            if let Some(aid) = tag.strip_prefix("app:") {
                if let Some(app) = self.apps.iter_mut().find(|a| a.id == aid && a.group_id.is_none()) {
                    app.grid_col = c;
                    app.grid_row = r;
                }
            } else if let Some(gid) = tag.strip_prefix("group:") {
                if let Some(group) = self.groups.iter_mut().find(|g| g.id == gid) {
                    group.grid_col = c;
                    group.grid_row = r;
                }
            }
        }
    }

    pub fn compute_app_grid_positions(&self, columns: i32) -> Vec<(i32, i32)> {
        let cols = crate::widgets::clamp_columns(columns);
        let mut occupied = std::collections::HashSet::new();

        // 1. Mark visible widget areas as occupied
        for w in self.widgets.iter().filter(|w| w.visible) {
            let (cs, rs) = clamp_widget_span(w.widget_type, w.col_span, w.row_span, cols);
            let c = w.grid_col.clamp(0, (cols - cs).max(0));
            let r = w.grid_row.max(0);
            mark_rect_occupied(&mut occupied, c, r, cs, rs);
        }

        // 2. Identify explicit valid non-overlapping coordinates for top-level items in self.order
        let mut assigned = std::collections::HashMap::with_capacity(self.order.len());
        for tag in &self.order {
            let (col, row) = if let Some(aid) = tag.strip_prefix("app:") {
                self.apps
                    .iter()
                    .find(|a| a.id == aid && a.group_id.is_none())
                    .map(|a| (a.grid_col, a.grid_row))
                    .unwrap_or((-1, -1))
            } else if let Some(gid) = tag.strip_prefix("group:") {
                self.groups
                    .iter()
                    .find(|g| g.id == gid)
                    .map(|g| (g.grid_col, g.grid_row))
                    .unwrap_or((-1, -1))
            } else {
                (-1, -1)
            };

            if col >= 0 && col < cols && row >= 0 && !occupied.contains(&(col, row)) {
                occupied.insert((col, row));
                assigned.insert(tag.clone(), (col, row));
            }
        }

        // 3. For any unassigned items (legacy -1, out of bounds, or collision), flow into the first free cells
        let mut min_pos = (0i32, 0i32);
        let mut result = Vec::with_capacity(self.order.len());
        for tag in &self.order {
            if let Some(&pos) = assigned.get(tag) {
                result.push(pos);
            } else {
                let (c, r) = find_first_free_rect(&occupied, min_pos, 1, 1, cols);
                occupied.insert((c, r));
                min_pos = advance_reading_pos(r, c, 1, cols);
                result.push((c, r));
            }
        }

        result
    }

    pub fn move_item_free_grid(
        &mut self,
        item_id: &str,
        target_col: i32,
        target_row: i32,
        columns: i32,
    ) -> bool {
        let cols = crate::widgets::clamp_columns(columns);
        if target_col < 0 || target_col >= cols || target_row < 0 {
            return false;
        }

        let item_tag = if self.groups.iter().any(|g| g.id == item_id) {
            format!("group:{item_id}")
        } else {
            format!("app:{item_id}")
        };

        if !self.order.contains(&item_tag) {
            return false;
        }

        if widget_cells_overlap_any(&self.widgets, target_col, target_row, 1, 1, None) {
            return false;
        }

        let cur_positions = self.compute_app_grid_positions(cols);
        for (tag, &pos) in self.order.iter().zip(cur_positions.iter()) {
            if tag != &item_tag && pos == (target_col, target_row) {
                return false;
            }
        }

        if let Some(aid) = item_tag.strip_prefix("app:") {
            if let Some(app) = self.apps.iter_mut().find(|a| a.id == aid && a.group_id.is_none()) {
                app.grid_col = target_col;
                app.grid_row = target_row;
            } else {
                return false;
            }
        } else if let Some(gid) = item_tag.strip_prefix("group:") {
            if let Some(group) = self.groups.iter_mut().find(|g| g.id == gid) {
                group.grid_col = target_col;
                group.grid_row = target_row;
            } else {
                return false;
            }
        } else {
            return false;
        }

        let positions = self.compute_app_grid_positions(cols);
        let mut indexed: Vec<(String, (i32, i32))> = self.order.iter().cloned().zip(positions).collect();
        indexed.sort_by_key(|(_, (c, r))| (*r, *c));
        self.order = indexed.into_iter().map(|(tag, _)| tag).collect();
        normalize_grid_order(&self.order, &self.widgets, &mut self.grid_order, cols);
        true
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
    /// Persistent dock shared by every workspace (not part of any workspace layout).
    #[serde(default)]
    pub dock: DockConfig,
    /// Persistent Dynamic Notch state (alarms, active timer recovery, media/screenshot prefs).
    #[serde(default)]
    pub notch: NotchConfig,
    /// Global Orbit Desktop appearance, glass theme, typography, and grid settings.
    #[serde(default)]
    pub settings: DesktopSettings,
    #[serde(flatten)]
    pub extra: std::collections::HashMap<String, serde_json::Value>,
    #[serde(skip)]
    pub active_columns: i32,
    #[serde(skip)]
    pub active_screen_w: i32,
    #[serde(skip)]
    pub synced_workspace_id: String,
}

/// Screen edge the persistent dock is attached to.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum DockPosition {
    Top,
    #[default]
    Bottom,
    Left,
    Right,
}

impl DockPosition {
    pub fn as_str(self) -> &'static str {
        match self {
            DockPosition::Top => "top",
            DockPosition::Bottom => "bottom",
            DockPosition::Left => "left",
            DockPosition::Right => "right",
        }
    }

    pub fn from_str(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "top" => Some(DockPosition::Top),
            "bottom" => Some(DockPosition::Bottom),
            "left" => Some(DockPosition::Left),
            "right" => Some(DockPosition::Right),
            _ => None,
        }
    }
}

fn default_true() -> bool {
    true
}

/// Workspace-independent dock of pinned applications.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct DockConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub position: DockPosition,
    /// Pinned apps, in display order. Each is an independent copy of the
    /// grid record it was pinned from (removing the grid tile keeps the dock entry).
    #[serde(default)]
    pub apps: Vec<AppRecord>,
}

impl Default for DockConfig {
    fn default() -> Self {
        Self { enabled: true, position: DockPosition::Bottom, apps: Vec::new() }
    }
}

/// Persistent alarm entry for Orbit Dynamic Notch.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct NotchAlarmRecord {
    pub id: String,
    #[serde(default)]
    pub label: String,
    pub hour: u8,
    pub minute: u8,
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Optional recurring weekday indices: 0 = Sun, 1 = Mon, ..., 6 = Sat.
    /// Empty means a one-shot alarm for the next matching local time (or `target_date`).
    #[serde(default)]
    pub repeat_days: Vec<u8>,
    /// Optional explicit local date "YYYY-MM-DD" for a one-shot alarm.
    #[serde(default)]
    pub target_date: Option<String>,
    /// Epoch seconds until which a snoozed alarm should fire again.
    #[serde(default)]
    pub snooze_until_epoch: Option<u64>,
    /// Epoch seconds of the last time this alarm fired (prevents duplicate firing).
    #[serde(default)]
    pub last_fired_epoch: Option<u64>,
    /// Optional custom WAV sound path (empty = Windows default alarm sound).
    #[serde(default)]
    pub sound_path: String,
    #[serde(flatten)]
    pub extra: std::collections::HashMap<String, serde_json::Value>,
}

/// Persistent countdown timer recovery state for Orbit Dynamic Notch.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct NotchTimerRecord {
    /// Stable identifier used by the UI to control a specific timer.
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub label: String,
    /// Original configured duration in seconds.
    #[serde(default)]
    pub total_secs: u64,
    /// Absolute UNIX epoch timestamp (ms) when the running timer finishes.
    #[serde(default)]
    pub target_epoch_ms: Option<u64>,
    /// Remaining milliseconds when paused.
    #[serde(default)]
    pub remaining_ms_when_paused: Option<u64>,
    #[serde(default)]
    pub running: bool,
    #[serde(default)]
    pub finished: bool,
    #[serde(flatten)]
    pub extra: std::collections::HashMap<String, serde_json::Value>,
}

/// Persistent Dynamic Notch configuration & recoverable state.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct NotchConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_true")]
    pub use_24h: bool,
    #[serde(default = "default_true")]
    pub show_weekday: bool,
    #[serde(default)]
    pub selected_media_session_id: String,
    #[serde(default)]
    pub screenshot_dir: String,
    #[serde(default)]
    pub sound_path: String,
    #[serde(default)]
    pub alarms: Vec<NotchAlarmRecord>,
    /// Legacy single timer slot (migrated into `timers` on startup).
    #[serde(default)]
    pub active_timer: Option<NotchTimerRecord>,
    /// All running / paused / finished countdown timers (newest last).
    #[serde(default)]
    pub timers: Vec<NotchTimerRecord>,
    #[serde(flatten)]
    pub extra: std::collections::HashMap<String, serde_json::Value>,
}

impl Default for NotchConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            use_24h: true,
            show_weekday: true,
            selected_media_session_id: String::new(),
            screenshot_dir: String::new(),
            sound_path: String::new(),
            alarms: Vec::new(),
            active_timer: None,
            timers: Vec::new(),
            extra: std::collections::HashMap::new(),
        }
    }
}

fn default_theme_style() -> String {
    "true_glass".to_string()
}

fn default_accent_color() -> String {
    "cyan".to_string()
}

fn default_glass_opacity() -> i32 {
    22
}

fn default_glass_blur_radius() -> i32 {
    16
}

fn default_app_tile_style() -> String {
    "true_glass".to_string()
}

fn default_app_tile_opacity() -> i32 {
    26
}

fn default_global_font() -> String {
    "Segoe UI".to_string()
}

fn default_app_label_size() -> i32 {
    13
}

fn default_icon_size() -> i32 {
    88
}

fn default_grid_h_gap() -> i32 {
    52
}

fn default_grid_v_gap() -> i32 {
    40
}

/// Persistent Orbit Desktop appearance, true-glass theme, typography, and grid layout settings.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct DesktopSettings {
    /// UI surface theme: "true_glass", "tinted_glass", "frosted_dark", "midnight_solid"
    #[serde(default = "default_theme_style")]
    pub theme_style: String,
    /// Accent & glass tint palette: "cyan", "violet", "emerald", "rose", "amber", "crystal", "blue"
    #[serde(default = "default_accent_color")]
    pub accent_color: String,
    /// Surface glass opacity percentage (10..=95)
    #[serde(default = "default_glass_opacity")]
    pub glass_opacity: i32,
    /// Live Gaussian backdrop blur radius in logical pixels (0 = Off, 6..=36)
    #[serde(default = "default_glass_blur_radius")]
    pub glass_blur_radius: i32,
    /// App & group tile appearance: "true_glass", "tinted_glass", "minimal_clear", "frosted_dark", "full_bleed_all"
    #[serde(default = "default_app_tile_style")]
    pub app_tile_style: String,
    /// App tile glass opacity percentage (10..=95)
    #[serde(default = "default_app_tile_opacity")]
    pub app_tile_opacity: i32,
    /// Whether app & group icon plates also render live Gaussian backdrop blur
    #[serde(default = "default_true")]
    pub app_tile_blur: bool,
    /// Whether widget cards also adopt the True Glass / Theme surface styling
    #[serde(default = "default_true")]
    pub apply_theme_to_widgets: bool,
    /// Global font family applied across the entire launcher, widgets, and Dynamic Notch
    #[serde(default = "default_global_font")]
    pub global_font_family: String,
    /// App & folder label font size in logical pixels (10..=16)
    #[serde(default = "default_app_label_size")]
    pub app_label_size: i32,
    /// Show or hide app and folder text labels on the desktop grid
    #[serde(default = "default_true")]
    pub show_app_labels: bool,
    /// 0 = Auto responsive column count, or 4..=12 explicit column count
    #[serde(default)]
    pub custom_grid_columns: i32,
    /// App & group icon plate size in logical pixels (56..=120, default 88)
    #[serde(default = "default_icon_size")]
    pub icon_size: i32,
    /// Horizontal gap between grid cells in logical pixels (20..=96, default 52)
    #[serde(default = "default_grid_h_gap")]
    pub grid_h_gap: i32,
    /// Vertical gap between grid cells in logical pixels (16..=80, default 40)
    #[serde(default = "default_grid_v_gap")]
    pub grid_v_gap: i32,
    /// Launch Orbit automatically at Windows logon
    #[serde(default = "default_true")]
    pub autostart_enabled: bool,
    #[serde(flatten)]
    pub extra: std::collections::HashMap<String, serde_json::Value>,
}

impl Default for DesktopSettings {
    fn default() -> Self {
        Self {
            theme_style: default_theme_style(),
            accent_color: default_accent_color(),
            glass_opacity: default_glass_opacity(),
            glass_blur_radius: default_glass_blur_radius(),
            app_tile_style: default_app_tile_style(),
            app_tile_opacity: default_app_tile_opacity(),
            app_tile_blur: true,
            apply_theme_to_widgets: true,
            global_font_family: default_global_font(),
            app_label_size: default_app_label_size(),
            show_app_labels: true,
            custom_grid_columns: 0,
            icon_size: default_icon_size(),
            grid_h_gap: default_grid_h_gap(),
            grid_v_gap: default_grid_v_gap(),
            autostart_enabled: true,
            extra: std::collections::HashMap::new(),
        }
    }
}

impl DesktopSettings {
    pub fn normalize(&mut self) {
        if !["true_glass", "tinted_glass", "frosted_dark", "midnight_solid"]
            .contains(&self.theme_style.as_str())
        {
            self.theme_style = default_theme_style();
        }
        if !["cyan", "violet", "emerald", "rose", "amber", "crystal", "blue"]
            .contains(&self.accent_color.as_str())
        {
            self.accent_color = default_accent_color();
        }
        self.glass_opacity = self.glass_opacity.clamp(10, 95);
        self.glass_blur_radius = self.glass_blur_radius.clamp(0, 36);
        if ![
            "true_glass",
            "tinted_glass",
            "minimal_clear",
            "frosted_dark",
            "full_bleed_all",
        ]
        .contains(&self.app_tile_style.as_str())
        {
            self.app_tile_style = default_app_tile_style();
        }
        self.app_tile_opacity = self.app_tile_opacity.clamp(10, 95);
        if self.global_font_family.trim().is_empty() {
            self.global_font_family = default_global_font();
        }
        self.app_label_size = self.app_label_size.clamp(10, 16);
        if self.custom_grid_columns != 0 {
            self.custom_grid_columns = self.custom_grid_columns.clamp(4, 12);
        }
        self.icon_size = self.icon_size.clamp(56, 120);
        self.grid_h_gap = self.grid_h_gap.clamp(20, 96);
        self.grid_v_gap = self.grid_v_gap.clamp(16, 80);
    }
}

impl DockConfig {
    fn contains_target(&self, record: &AppRecord) -> bool {
        self.apps.iter().any(|a| {
            !record.target.is_empty()
                && a.target.eq_ignore_ascii_case(&record.target)
                && a.arguments.trim().eq_ignore_ascii_case(record.arguments.trim())
        })
    }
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
    let cols = crate::widgets::clamp_columns(columns);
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

pub fn config_backup_path() -> Option<PathBuf> {
    crate::cache::data_dir().map(|d| d.join("config.json.bak"))
}

pub fn config_startup_backup_path() -> Option<PathBuf> {
    crate::cache::data_dir().map(|d| d.join("config.json.startup.bak"))
}

fn is_persistence_disabled() -> bool {
    std::env::var("ORBIT_DISABLE_PERSISTENCE").is_ok()
        || std::env::var("ORBIT_TEST_MODE").is_ok()
        || std::env::current_exe()
            .map(|e| {
                let s = e.to_string_lossy().to_ascii_lowercase();
                s.contains("deps") || s.contains("test")
            })
            .unwrap_or(false)
}

fn salvage_launcher_config(val: serde_json::Value) -> LauncherConfig {
    let mut cfg = LauncherConfig::default();
    let obj = match val.as_object() {
        Some(o) => o,
        None => return cfg,
    };

    if let Some(v) = obj.get("version").and_then(|v| v.as_u64()) {
        cfg.version = v as u32;
    }
    if let Some(s) = obj.get("active_workspace_id").and_then(|v| v.as_str()) {
        cfg.active_workspace_id = s.to_string();
    }

    if let Some(ws_arr) = obj.get("workspaces").and_then(|v| v.as_array()) {
        for ws_val in ws_arr {
            if let Ok(ws) = serde_json::from_value::<WorkspaceRecord>(ws_val.clone()) {
                cfg.workspaces.push(ws);
            } else if let Some(ws_obj) = ws_val.as_object() {
                // Partial recovery of individual workspace fields
                let id = ws_obj.get("id").and_then(|v| v.as_str()).unwrap_or("ws-recovered").to_string();
                let name = ws_obj.get("name").and_then(|v| v.as_str()).unwrap_or("Workspace").to_string();
                let mut ws = WorkspaceRecord {
                    id,
                    name,
                    apps: Vec::new(),
                    groups: Vec::new(),
                    order: Vec::new(),
                    widgets: Vec::new(),
                    grid_order: Vec::new(),
                    extra: std::collections::HashMap::new(),
                };
                if let Some(apps_val) = ws_obj.get("apps").and_then(|v| v.as_array()) {
                    for a_val in apps_val {
                        if let Ok(app) = serde_json::from_value::<AppRecord>(a_val.clone()) {
                            ws.apps.push(app);
                        }
                    }
                }
                if let Some(groups_val) = ws_obj.get("groups").and_then(|v| v.as_array()) {
                    for g_val in groups_val {
                        if let Ok(grp) = serde_json::from_value::<GroupRecord>(g_val.clone()) {
                            ws.groups.push(grp);
                        }
                    }
                }
                if let Some(widgets_val) = ws_obj.get("widgets").and_then(|v| v.as_array()) {
                    for w_val in widgets_val {
                        if let Ok(w) = serde_json::from_value::<WidgetRecord>(w_val.clone()) {
                            ws.widgets.push(w);
                        }
                    }
                }
                if let Some(order_val) = ws_obj.get("order").and_then(|v| v.as_array()) {
                    for item in order_val {
                        if let Some(s) = item.as_str() {
                            ws.order.push(s.to_string());
                        }
                    }
                }
                if let Some(grid_order_val) = ws_obj.get("grid_order").and_then(|v| v.as_array()) {
                    for item in grid_order_val {
                        if let Some(s) = item.as_str() {
                            ws.grid_order.push(s.to_string());
                        }
                    }
                }
                cfg.workspaces.push(ws);
            }
        }
    }

    if let Some(dock_val) = obj.get("dock") {
        if let Ok(dock) = serde_json::from_value::<DockConfig>(dock_val.clone()) {
            cfg.dock = dock;
        }
    }

    // If workspaces array was empty or failed, attempt top-level legacy recovery
    if cfg.workspaces.is_empty() {
        if let Some(apps_val) = obj.get("apps").and_then(|v| v.as_array()) {
            for a_val in apps_val {
                if let Ok(app) = serde_json::from_value::<AppRecord>(a_val.clone()) {
                    cfg.apps.push(app);
                }
            }
        }
        if let Some(groups_val) = obj.get("groups").and_then(|v| v.as_array()) {
            for g_val in groups_val {
                if let Ok(grp) = serde_json::from_value::<GroupRecord>(g_val.clone()) {
                    cfg.groups.push(grp);
                }
            }
        }
        if let Some(widgets_val) = obj.get("widgets").and_then(|v| v.as_array()) {
            for w_val in widgets_val {
                if let Ok(w) = serde_json::from_value::<WidgetRecord>(w_val.clone()) {
                    cfg.widgets.push(w);
                }
            }
        }
        if let Some(order_val) = obj.get("order").and_then(|v| v.as_array()) {
            for item in order_val {
                if let Some(s) = item.as_str() {
                    cfg.order.push(s.to_string());
                }
            }
        }
        if let Some(grid_order_val) = obj.get("grid_order").and_then(|v| v.as_array()) {
            for item in grid_order_val {
                if let Some(s) = item.as_str() {
                    cfg.grid_order.push(s.to_string());
                }
            }
        }
    }

    if let Some(dock_val) = obj.get("dock") {
        if let Ok(dock) = serde_json::from_value::<DockConfig>(dock_val.clone()) {
            cfg.dock = dock;
        }
    }
    if let Some(notch_val) = obj.get("notch") {
        if let Ok(notch) = serde_json::from_value::<NotchConfig>(notch_val.clone()) {
            cfg.notch = notch;
        }
    }
    if let Some(settings_val) = obj.get("settings") {
        if let Ok(settings) = serde_json::from_value::<DesktopSettings>(settings_val.clone()) {
            cfg.settings = settings;
        }
    }

    cfg
}

pub fn load() -> LauncherConfig {
    let Some(path) = config_path() else { return LauncherConfig::default() };
    if path.exists() {
        if let Ok(text) = fs::read_to_string(&path) {
            match serde_json::from_str::<LauncherConfig>(&text) {
                Ok(mut cfg) => {
                    // Always back up the valid configuration before any migration, and keep a
                    // once-per-launch snapshot that survives multiple in-session saves.
                    if !is_persistence_disabled() {
                        if let Some(bak) = config_backup_path() {
                            let _ = fs::copy(&path, bak);
                        }
                        if let Some(startup_bak) = config_startup_backup_path() {
                            let _ = fs::copy(&path, startup_bak);
                        }
                    }
                    let migrated = cfg.workspaces.is_empty() || cfg.version < CONFIG_VERSION;
                    cfg.post_deserialize();
                    if migrated {
                        save(&cfg);
                    }
                    return cfg;
                }
                Err(e) => {
                    log!("config: parse error ({e}), attempting backup restoration and resilient salvage");
                    // Backup the unparseable configuration file safely before anything else
                    let now = now_unix_secs();
                    let corrupt_path = path.with_extension(format!("corrupt.{now}.json"));
                    let _ = fs::copy(&path, &corrupt_path);

                    // 1. Try restoring from config.json.bak
                    if let Some(bak) = config_backup_path() {
                        if bak.exists() {
                            if let Ok(bak_text) = fs::read_to_string(&bak) {
                                if let Ok(mut cfg) = serde_json::from_str::<LauncherConfig>(&bak_text) {
                                    log!("config: successfully restored valid layout from config.json.bak");
                                    cfg.post_deserialize();
                                    save(&cfg);
                                    return cfg;
                                }
                            }
                        }
                    }

                    // 2. Resilient partial salvaging from raw JSON value
                    if let Ok(val) = serde_json::from_str::<serde_json::Value>(&text) {
                        let mut salvaged = salvage_launcher_config(val);
                        if !salvaged.workspaces.is_empty() || !salvaged.apps.is_empty() || !salvaged.widgets.is_empty() {
                            log!(
                                "config: salvaged {} workspaces, {} apps, {} widgets from raw JSON",
                                salvaged.workspaces.len(),
                                salvaged.apps.len(),
                                salvaged.widgets.len()
                            );
                            salvaged.post_deserialize();
                            save(&salvaged);
                            return salvaged;
                        }
                    }

                    log!("config: critical corruption; retaining file and returning safe in-memory layout");
                    let mut fallback = LauncherConfig::default();
                    fallback.post_deserialize();
                    return fallback;
                }
            }
        }
    } else if let Some(bak) = config_backup_path() {
        // If config.json doesn't exist but a backup does, restore from backup
        if bak.exists() {
            if let Ok(bak_text) = fs::read_to_string(&bak) {
                if let Ok(mut cfg) = serde_json::from_str::<LauncherConfig>(&bak_text) {
                    log!("config: restored missing config from config.json.bak");
                    cfg.post_deserialize();
                    save(&cfg);
                    return cfg;
                }
            }
        }
    }

    // Only seed initial configuration on a pristine first launch where no config existed
    seed_initial()
}

pub fn save(cfg: &LauncherConfig) {
    static SAVE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = SAVE_LOCK.lock().unwrap_or_else(|e| e.into_inner());

    // Never overwrite actual user configuration when running tests or test harnesses
    if is_persistence_disabled() {
        return;
    }

    let Some(path) = config_path() else { return };

    // Safety guard: refuse to overwrite an existing populated configuration with an empty one
    if path.exists() {
        if let Ok(meta) = fs::metadata(&path) {
            if meta.len() > 10 && cfg.workspaces.is_empty() && cfg.apps.is_empty() {
                log!("config: safety guard triggered: refusing to overwrite populated configuration with empty layout");
                return;
            }
        }
        // Create backup of the previous configuration before overwriting
        if let Some(bak) = config_backup_path() {
            let _ = fs::copy(&path, bak);
        }
    }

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

fn sync_note_legacy(note: &mut StickyNoteItem) {
    let mut text_lines = Vec::new();
    let mut chk_items = Vec::new();
    for l in &note.lines {
        let prefix = match l.line_type.as_str() {
            "checklist" => {
                if l.checked {
                    "[x] "
                } else {
                    "[ ] "
                }
            }
            "bullet" => "â€¢ ",
            "heading" => "# ",
            _ => "",
        };
        text_lines.push(format!("{prefix}{}", l.text));
        if l.line_type == "checklist" {
            chk_items.push(StickyChecklistItem {
                id: l.id.clone(),
                text: l.text.clone(),
                checked: l.checked,
            });
        }
    }
    note.content = text_lines.join("\n");
    note.checklist = chk_items;
}

impl LauncherConfig {
    pub fn effective_columns(&self) -> i32 {
        if self.settings.custom_grid_columns >= 4 && self.settings.custom_grid_columns <= 12 {
            return self.settings.custom_grid_columns;
        }
        if (3..=12).contains(&self.active_columns) {
            self.active_columns
        } else {
            let area = crate::desktop::target_rect();
            let screen_w = (area.right - area.left).max(800);
            crate::widgets::compute_grid_columns(screen_w)
        }
    }

    pub fn sync_active_grid_metrics(&mut self) {
        self.settings.normalize();
        let sw = self.effective_screen_w();
        crate::widgets::set_active_grid_metrics_for_screen(
            self.settings.icon_size,
            self.settings.grid_h_gap,
            self.settings.grid_v_gap,
            self.settings.custom_grid_columns,
            sw,
        );
        self.active_columns = crate::widgets::compute_grid_columns(sw);
    }

    pub fn apply_grid_settings_and_reflow(&mut self) {
        self.sync_active_grid_metrics();
        let cols = self.effective_columns();
        let screen_w = self.effective_screen_w();
        for ws in &mut self.workspaces {
            ws.ensure_consistency_for_grid(cols, screen_w);
        }
        self.load_fields_from_active_workspace();
        self.flush_save();
    }

    pub fn effective_screen_w(&self) -> i32 {
        if self.active_screen_w >= 800 {
            self.active_screen_w
        } else {
            let area = crate::desktop::target_rect();
            (area.right - area.left).max(800)
        }
    }

    /// Called immediately after deserializing from disk to handle v1/v2 -> v3 migration
    /// and populate active workspace mirror fields.
    pub fn post_deserialize(&mut self) {
        self.settings.normalize();
        crate::widgets::set_active_grid_metrics(
            self.settings.icon_size,
            self.settings.grid_h_gap,
            self.settings.grid_v_gap,
            self.settings.custom_grid_columns,
        );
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
                extra: std::collections::HashMap::new(),
            };
            ws.ensure_consistency();
            self.grid_order = ws.grid_order.clone();
            self.widgets = ws.widgets.clone();
            self.workspaces.push(ws);
            self.active_workspace_id = default_id.clone();
            self.synced_workspace_id = default_id;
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

        // Ensure Weekday is enabled on Clock widgets so the day of week is visible
        for ws in &mut self.workspaces {
            for w in &mut ws.widgets {
                if w.widget_type == crate::widgets::WidgetType::Clock && !w.clock_config.show_weekday {
                    w.clock_config.show_weekday = true;
                }
            }
        }
        for w in &mut self.widgets {
            if w.widget_type == crate::widgets::WidgetType::Clock && !w.clock_config.show_weekday {
                w.clock_config.show_weekday = true;
            }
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
                extra: std::collections::HashMap::new(),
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
        if !self.synced_workspace_id.is_empty()
            && self.synced_workspace_id != self.active_workspace_id
        {
            crate::log!(
                "config: prevented workspace overwrite: active='{}' != synced='{}'",
                self.active_workspace_id,
                self.synced_workspace_id
            );
            self.load_fields_from_active_workspace();
            return;
        }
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
            self.apps = ws.apps.clone();
            self.groups = ws.groups.clone();
            self.order = ws.order.clone();
            self.widgets = ws.widgets.clone();
            self.grid_order = ws.grid_order.clone();
            self.synced_workspace_id = active_id;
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
            self.synced_workspace_id = active_id;
        }
    }

    /// Selects the first (leftmost) workspace on startup without saving to disk,
    /// reloading mirror fields so stale data from the previously active workspace
    /// can never overwrite the first workspace.
    pub fn select_first_workspace_on_startup(&mut self) {
        self.ensure_workspaces_initialized();
        if let Some(first_id) = self.workspaces.first().map(|w| w.id.clone()) {
            if self.active_workspace_id != first_id || self.synced_workspace_id != first_id {
                self.active_workspace_id = first_id;
                self.load_fields_from_active_workspace();
            }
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
            extra: std::collections::HashMap::new(),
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
            grid_col: -1,
            grid_row: -1,
            extra: std::collections::HashMap::new(),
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

    /// Extracts an application from its group and places it directly into an empty grid cell.
    pub fn extract_app_from_group_to_cell(
        &mut self,
        app_id: &str,
        target_col: i32,
        target_row: i32,
        columns: i32,
    ) -> bool {
        self.ensure_workspaces_initialized();
        let cols = crate::widgets::clamp_columns(columns);
        if target_col < 0 || target_col >= cols || target_row < 0 {
            return false;
        }

        // Verify cell does not collide with any widget
        if widget_cells_overlap_any(&self.widgets, target_col, target_row, 1, 1, None) {
            return false;
        }

        // Verify cell does not collide with any other top-level app or group
        let active_idx = self.active_workspace_index();
        let cur_positions = self.workspaces[active_idx].compute_app_grid_positions(cols);
        for &pos in &cur_positions {
            if pos == (target_col, target_row) {
                return false;
            }
        }

        let Some(app) = self.apps.iter_mut().find(|a| a.id == app_id) else {
            return false;
        };

        // Extract from group and assign free grid cell coordinates
        app.group_id = None;
        app.grid_col = target_col;
        app.grid_row = target_row;

        let tag = format!("app:{app_id}");
        self.order.retain(|t| t != &tag);
        self.order.push(tag);

        self.sync_fields_to_active_workspace();
        let positions = self.workspaces[active_idx].compute_app_grid_positions(cols);
        let mut indexed: Vec<(String, (i32, i32))> = self.order.iter().cloned().zip(positions).collect();
        indexed.sort_by_key(|(_, (c, r))| (*r, *c));
        self.order = indexed.into_iter().map(|(tag, _)| tag).collect();
        normalize_grid_order(&self.order, &self.widgets, &mut self.grid_order, cols);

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

        // Reflow affected items in the new order around widgets
        let start_idx = from_index.min(to_index);
        for tag in &self.order[start_idx..] {
            if let Some(aid) = tag.strip_prefix("app:") {
                if let Some(app) = self.apps.iter_mut().find(|a| a.id == aid && a.group_id.is_none()) {
                    app.grid_col = -1;
                    app.grid_row = -1;
                }
            } else if let Some(gid) = tag.strip_prefix("group:") {
                if let Some(group) = self.groups.iter_mut().find(|g| g.id == gid) {
                    group.grid_col = -1;
                    group.grid_row = -1;
                }
            }
        }
        self.sync_fields_to_active_workspace();
        let cols = self.effective_columns();
        let screen_w = self.effective_screen_w();
        let active_ws_idx = self.active_workspace_index();
        if let Some(ws) = self.workspaces.get_mut(active_ws_idx) {
            ws.ensure_consistency_for_grid(cols, screen_w);
        }
        self.load_fields_from_active_workspace();
        save(self);
        true
    }

    /// Moves an application item or group folder freely to an unoccupied grid cell `(target_col, target_row)`.
    /// Leaves valid empty grid cells intact and rejects destinations outside grid bounds or overlapping occupied cells.
    pub fn move_item_free_grid(
        &mut self,
        item_id: &str,
        target_col: i32,
        target_row: i32,
        columns: i32,
    ) -> bool {
        self.ensure_workspaces_initialized();
        let active_idx = self.active_workspace_index();
        self.sync_fields_to_active_workspace();
        let ok = self.workspaces[active_idx].move_item_free_grid(item_id, target_col, target_row, columns);
        if ok {
            self.load_fields_from_active_workspace();
            save(self);
        }
        ok
    }

    /// Moves an application item from the active workspace to `target_workspace_index` at a free grid cell `(target_col, target_row)`.
    pub fn move_app_to_workspace_grid(
        &mut self,
        app_id: &str,
        target_workspace_index: usize,
        target_col: i32,
        target_row: i32,
        columns: i32,
    ) -> bool {
        self.ensure_workspaces_initialized();
        let cols = crate::widgets::clamp_columns(columns);
        if target_col < 0 || target_col >= cols || target_row < 0 {
            return false;
        }
        let src_ws_idx = self.active_workspace_index();
        if target_workspace_index >= self.workspaces.len() || src_ws_idx == target_workspace_index {
            return false;
        }

        let target_ws = &self.workspaces[target_workspace_index];
        if widget_cells_overlap_any(&target_ws.widgets, target_col, target_row, 1, 1, None) {
            return false;
        }
        let target_positions = target_ws.compute_app_grid_positions(cols);
        for &pos in &target_positions {
            if pos == (target_col, target_row) {
                return false;
            }
        }

        let app_tag = format!("app:{app_id}");
        let Some(pos) = self.workspaces[src_ws_idx].apps.iter().position(|a| a.id == app_id) else {
            return false;
        };
        let mut app = self.workspaces[src_ws_idx].apps.remove(pos);
        app.group_id = None;
        app.grid_col = target_col;
        app.grid_row = target_row;
        self.workspaces[src_ws_idx].order.retain(|t| t != &app_tag);
        self.workspaces[src_ws_idx].grid_order.retain(|t| t != &app_tag);

        self.workspaces[target_workspace_index].apps.push(app);
        self.workspaces[target_workspace_index].order.push(app_tag);
        let positions = self.workspaces[target_workspace_index].compute_app_grid_positions(cols);
        let mut indexed: Vec<(String, (i32, i32))> = self.workspaces[target_workspace_index].order.iter().cloned().zip(positions).collect();
        indexed.sort_by_key(|(_, (c, r))| (*r, *c));
        self.workspaces[target_workspace_index].order = indexed.into_iter().map(|(tag, _)| tag).collect();
        let target_ws = &mut self.workspaces[target_workspace_index];
        normalize_grid_order(
            &target_ws.order,
            &target_ws.widgets,
            &mut target_ws.grid_order,
            cols,
        );

        self.load_fields_from_active_workspace();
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

        // Reflow coordinates in new order around widgets
        for tag in &self.order {
            if let Some(aid) = tag.strip_prefix("app:") {
                if let Some(app) = self.apps.iter_mut().find(|a| a.id == aid && a.group_id.is_none()) {
                    app.grid_col = -1;
                    app.grid_row = -1;
                }
            } else if let Some(gid) = tag.strip_prefix("group:") {
                if let Some(group) = self.groups.iter_mut().find(|g| g.id == gid) {
                    group.grid_col = -1;
                    group.grid_row = -1;
                }
            }
        }
        self.sync_fields_to_active_workspace();
        let cols = self.effective_columns();
        let screen_w = self.effective_screen_w();
        let active_ws_idx = self.active_workspace_index();
        if let Some(ws) = self.workspaces.get_mut(active_ws_idx) {
            ws.ensure_consistency_for_grid(cols, screen_w);
        }
        self.load_fields_from_active_workspace();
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
        let cols = crate::widgets::clamp_columns(columns);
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
        let cols = crate::widgets::clamp_columns(columns);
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
        let cols = crate::widgets::clamp_columns(columns);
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
        let cols = crate::widgets::clamp_columns(columns);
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



    /// Stores the pan / zoom framing of the current image of an Image widget.
    pub fn set_widget_image_cover_transform(&mut self, widget_id: &str, zoom: f32, offset_x: f32, offset_y: f32) -> bool {
        self.ensure_workspaces_initialized();
        let Some(w) = self.widgets.iter_mut().find(|w| w.id == widget_id) else {
            return false;
        };
        let Some(path) = w.image_config.current_image_path().map(str::to_string) else {
            return false;
        };
        let t = crate::widgets::CoverTransform { zoom, offset_x, offset_y }.normalized();
        if t == crate::widgets::CoverTransform::default() {
            w.image_config.cover_transforms.remove(&path);
        } else {
            w.image_config.cover_transforms.insert(path, t);
        }
        self.sync_fields_to_active_workspace();
        save(self);
        true
    }

    /// Resizes a widget to an explicit grid rectangle (edge / corner resize that
    /// moves the left or top edge). Falls back to a span-only resize when the
    /// rectangle is out of bounds or overlaps another widget.
    pub fn resize_widget_grid_rect(
        &mut self,
        widget_id: &str,
        col: i32,
        row: i32,
        col_span: i32,
        row_span: i32,
        columns: i32,
        screen_w: i32,
    ) -> bool {
        self.ensure_workspaces_initialized();
        let cols = crate::widgets::clamp_columns(columns);
        let Some(idx) = self.widgets.iter().position(|w| w.id == widget_id) else {
            return false;
        };
        let (cs, rs) = crate::widgets::clamp_widget_span(self.widgets[idx].widget_type, col_span, row_span, cols);
        let fits = col >= 0
            && row >= 0
            && col + cs <= cols
            && !crate::widgets::widget_cells_overlap_any(&self.widgets, col, row, cs, rs, Some(widget_id));
        if fits {
            self.widgets[idx].grid_col = col;
            self.widgets[idx].grid_row = row;
        }
        self.resize_widget_grid(widget_id, cs, rs, cols, screen_w)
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
        let mut note = StickyNoteItem {
            id: generate_widget_entity_id("note", &format!("Note {next_num}")),
            title: format!("Note {next_num}"),
            content: String::new(),
            color: current_color,
            format_mode: "text".to_string(),
            checklist: Vec::new(),
            lines: vec![StickyLineItem::default()],
        };
        if let Some(first) = note.lines.first_mut() {
            first.id = generate_widget_entity_id("line", &format!("{}_0", note.id));
        }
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
        if w.sticky_config.notes.len() <= 1 || note_index >= w.sticky_config.notes.len() {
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



    pub fn cycle_sticky_note(&mut self, widget_id: &str, forward: bool) -> bool {
        self.ensure_workspaces_initialized();
        let Some(w) = self.widgets.iter_mut().find(|w| w.id == widget_id) else {
            return false;
        };
        w.sticky_config.normalize();
        let count = w.sticky_config.notes.len();
        if count <= 1 {
            return false;
        }
        let cur = w.sticky_config.active_note_index;
        if forward {
            if cur + 1 < count {
                w.sticky_config.active_note_index = cur + 1;
            } else {
                return false;
            }
        } else {
            if cur > 0 {
                w.sticky_config.active_note_index = cur - 1;
            } else {
                return false;
            }
        }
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
            // Re-sync lines from content
            note.lines.clear();
            for (l_idx, line) in note.content.lines().enumerate() {
                let trimmed = line.trim();
                let (l_type, l_text, chk, b, it, und) = parse_line_format(trimmed);
                let mut item = StickyLineItem {
                    id: generate_widget_entity_id("line", &format!("{}_{}", note.id, l_idx)),
                    line_type: l_type,
                    text: l_text,
                    spans: Vec::new(),
                    checked: chk,
                    bold: b,
                    italic: it,
                    underline: und,
                };
                item.normalize();
                note.lines.push(item);
            }
            if note.lines.is_empty() {
                note.lines.push(StickyLineItem::default());
            }
            sync_note_legacy(note);
            self.sync_fields_to_active_workspace();
            if save_now {
                save(self);
            }
            true
        } else {
            false
        }
    }

    pub fn update_sticky_line_text_structural(
        &mut self,
        widget_id: &str,
        line_id: &str,
        text: &str,
        save_now: bool,
    ) -> Option<bool> {
        self.ensure_workspaces_initialized();
        let Some(w) = self.widgets.iter_mut().find(|w| w.id == widget_id) else {
            return None;
        };
        w.sticky_config.normalize();
        let idx = w.sticky_config.active_note_index;
        if let Some(note) = w.sticky_config.notes.get_mut(idx) {
            if let Some(line) = note.lines.iter_mut().find(|l| l.id == line_id) {
                let prev_type = line.line_type.clone();
                let prev_checked = line.checked;
                let prev_bold = line.bold;

                let trimmed = text.trim();
                if trimmed.starts_with("[ ] ") {
                    line.line_type = "checklist".to_string();
                    line.text = trimmed[4..].to_string();
                    line.checked = false;
                } else if trimmed.starts_with("[x] ") || trimmed.starts_with("[X] ") {
                    line.line_type = "checklist".to_string();
                    line.text = trimmed[4..].to_string();
                    line.checked = true;
                } else if trimmed.starts_with("â€¢ ") {
                    line.line_type = "bullet".to_string();
                    line.text = trimmed[3..].to_string();
                } else if trimmed.starts_with("- ") || trimmed.starts_with("* ") {
                    line.line_type = "bullet".to_string();
                    line.text = trimmed[2..].to_string();
                } else if trimmed.starts_with("# ") {
                    line.line_type = "heading".to_string();
                    line.text = trimmed[2..].to_string();
                    line.bold = true;
                } else if trimmed.len() >= 3
                    && trimmed.chars().next().is_some_and(|c| c.is_ascii_digit())
                    && trimmed.contains(". ")
                {
                    if let Some(pos) = trimmed.find(". ") {
                        if trimmed[..pos].chars().all(|c| c.is_ascii_digit()) {
                            line.line_type = "numbered".to_string();
                            line.text = trimmed[pos + 2..].to_string();
                        } else {
                            line.text = text.to_string();
                        }
                    } else {
                        line.text = text.to_string();
                    }
                } else {
                    line.text = text.to_string();
                }

                if line.spans.len() <= 1 {
                    line.spans = vec![TextSpan {
                        text: line.text.clone(),
                        bold: line.bold,
                        italic: line.italic,
                        underline: line.underline,
                    }];
                } else {
                    line.normalize();
                }

                let structural_change = line.line_type != prev_type
                    || line.checked != prev_checked
                    || line.bold != prev_bold;

                sync_note_legacy(note);
                self.sync_fields_to_active_workspace();
                if save_now {
                    save(self);
                }
                return Some(structural_change);
            }
        }
        None
    }

    pub fn update_sticky_line_text(
        &mut self,
        widget_id: &str,
        line_id: &str,
        text: &str,
        save_now: bool,
    ) -> bool {
        self.update_sticky_line_text_structural(widget_id, line_id, text, save_now).is_some()
    }

    pub fn toggle_sticky_line_check(&mut self, widget_id: &str, line_id: &str) -> bool {
        self.ensure_workspaces_initialized();
        let Some(w) = self.widgets.iter_mut().find(|w| w.id == widget_id) else {
            return false;
        };
        w.sticky_config.normalize();
        let idx = w.sticky_config.active_note_index;
        if let Some(note) = w.sticky_config.notes.get_mut(idx) {
            if let Some(line) = note.lines.iter_mut().find(|l| l.id == line_id) {
                line.checked = !line.checked;
                sync_note_legacy(note);
                self.sync_fields_to_active_workspace();
                save(self);
                return true;
            }
        }
        false
    }

    pub fn insert_sticky_line(
        &mut self,
        widget_id: &str,
        after_line_id: &str,
        line_type: &str,
    ) -> Option<String> {
        self.ensure_workspaces_initialized();
        let w = self.widgets.iter_mut().find(|w| w.id == widget_id)?;
        w.sticky_config.normalize();
        let idx = w.sticky_config.active_note_index;
        let note = w.sticky_config.notes.get_mut(idx)?;
        let new_id = generate_widget_entity_id("line", "line");
        let new_line = StickyLineItem {
            id: new_id.clone(),
            line_type: if line_type.is_empty() {
                "paragraph".to_string()
            } else {
                line_type.to_string()
            },
            text: String::new(),
            spans: Vec::new(),
            checked: false,
            bold: line_type == "heading",
            italic: false,
            underline: false,
        };
        if after_line_id.is_empty() {
            note.lines.push(new_line);
        } else if let Some(pos) = note.lines.iter().position(|l| l.id == after_line_id) {
            note.lines.insert(pos + 1, new_line);
        } else {
            note.lines.push(new_line);
        }
        sync_note_legacy(note);
        self.sync_fields_to_active_workspace();
        save(self);
        Some(new_id)
    }

    pub fn delete_sticky_line_with_prev(&mut self, widget_id: &str, line_id: &str) -> Option<String> {
        self.ensure_workspaces_initialized();
        let w = self.widgets.iter_mut().find(|w| w.id == widget_id)?;
        w.sticky_config.normalize();
        let idx = w.sticky_config.active_note_index;
        let note = w.sticky_config.notes.get_mut(idx)?;
        if note.lines.len() <= 1 {
            let first = note.lines.first_mut()?;
            first.text.clear();
            first.line_type = "paragraph".to_string();
            first.checked = false;
            first.bold = false;
            first.italic = false;
            first.underline = false;
            let id = first.id.clone();
            sync_note_legacy(note);
            self.sync_fields_to_active_workspace();
            save(self);
            return Some(id);
        }
        let pos = note.lines.iter().position(|l| l.id == line_id)?;
        let prev_id = if pos > 0 {
            note.lines.get(pos - 1).map(|l| l.id.clone())
        } else {
            note.lines.get(1).map(|l| l.id.clone())
        };
        note.lines.remove(pos);
        sync_note_legacy(note);
        self.sync_fields_to_active_workspace();
        save(self);
        prev_id
    }

    pub fn delete_sticky_line(&mut self, widget_id: &str, line_id: &str) -> bool {
        self.delete_sticky_line_with_prev(widget_id, line_id).is_some()
    }

    pub fn set_sticky_line_format_range(
        &mut self,
        widget_id: &str,
        line_id: &str,
        format: &str,
        start_byte: i32,
        end_byte: i32,
    ) -> bool {
        self.ensure_workspaces_initialized();
        let Some(w) = self.widgets.iter_mut().find(|w| w.id == widget_id) else {
            return false;
        };
        w.sticky_config.normalize();
        let idx = w.sticky_config.active_note_index;
        let Some(note) = w.sticky_config.notes.get_mut(idx) else {
            return false;
        };
        let line = if !line_id.is_empty() {
            note.lines.iter_mut().find(|l| l.id == line_id)
        } else {
            note.lines.first_mut()
        };
        let Some(line) = line else {
            return false;
        };

        match format {
            "bullet" => {
                line.line_type = if line.line_type == "bullet" {
                    "paragraph".to_string()
                } else {
                    "bullet".to_string()
                };
            }
            "numbered" => {
                line.line_type = if line.line_type == "numbered" {
                    "paragraph".to_string()
                } else {
                    "numbered".to_string()
                };
            }
            "checklist" => {
                line.line_type = if line.line_type == "checklist" {
                    "paragraph".to_string()
                } else {
                    "checklist".to_string()
                };
            }
            "heading" => {
                if line.line_type == "heading" {
                    line.line_type = "paragraph".to_string();
                    line.bold = false;
                } else {
                    line.line_type = "heading".to_string();
                    line.bold = true;
                }
            }
            "paragraph" => {
                line.line_type = "paragraph".to_string();
                line.checked = false;
            }
            "bold" | "italic" | "underline" => {
                let sel_min = start_byte.min(end_byte).max(0) as usize;
                let sel_max = start_byte.max(end_byte).max(0) as usize;
                let text_len = line.text.len();
                let sel_min = sel_min.min(text_len);
                let sel_max = sel_max.min(text_len);

                if sel_min < sel_max {
                    line.apply_inline_format_to_range(format, sel_min, sel_max);
                } else if text_len == 0 {
                    // Empty line: toggles the line inline format attribute for subsequent typing
                    match format {
                        "bold" => line.bold = !line.bold,
                        "italic" => line.italic = !line.italic,
                        "underline" => line.underline = !line.underline,
                        _ => {}
                    }
                } else {
                    // Requirement 2.A: Selection-free formatting must NOT format existing unselected text
                    return false;
                }
            }
            _ => return false,
        }

        sync_note_legacy(note);
        self.sync_fields_to_active_workspace();
        save(self);
        true
    }



    pub fn set_sticky_line_format(
        &mut self,
        widget_id: &str,
        line_id: &str,
        format: &str,
    ) -> bool {
        self.ensure_workspaces_initialized();
        let text_len = self.widgets.iter().find(|w| w.id == widget_id)
            .and_then(|w| w.sticky_config.notes.get(w.sticky_config.active_note_index))
            .and_then(|n| if !line_id.is_empty() { n.lines.iter().find(|l| l.id == line_id) } else { n.lines.first() })
            .map(|l| l.text.len() as i32)
            .unwrap_or(0);
        self.set_sticky_line_format_range(widget_id, line_id, format, 0, text_len)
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
            // When switching to bullets, prefix non-empty lines with "ΓÇó " if not already prefixed
            if target_mode == "bullets" && !note.content.trim().is_empty() {
                let formatted: Vec<String> = note
                    .content
                    .lines()
                    .map(|line| {
                        let t = line.trim_start();
                        if t.is_empty() || t.starts_with("ΓÇó ") || t.starts_with("- ") {
                            line.to_string()
                        } else {
                            format!("ΓÇó {t}")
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



    pub fn toggle_clock_transparent_bg(&mut self, widget_id: &str) -> bool {
        self.ensure_workspaces_initialized();
        let Some(w) = self.widgets.iter_mut().find(|w| w.id == widget_id) else {
            return false;
        };
        w.clock_config.transparent_bg = !w.clock_config.transparent_bg;
        w.clock_config.bg_mode = if w.clock_config.transparent_bg {
            "transparent".to_string()
        } else {
            "solid".to_string()
        };
        self.sync_fields_to_active_workspace();
        save(self);
        true
    }



    pub fn set_clock_alignment(&mut self, widget_id: &str, alignment: &str) -> bool {
        self.ensure_workspaces_initialized();
        let Some(w) = self.widgets.iter_mut().find(|w| w.id == widget_id) else {
            return false;
        };
        if ["left", "center", "right"].contains(&alignment) {
            w.clock_config.alignment = alignment.to_string();
            self.sync_fields_to_active_workspace();
            save(self);
            true
        } else {
            false
        }
    }

    pub fn adjust_clock_size(&mut self, widget_id: &str, delta: i32) -> bool {
        self.ensure_workspaces_initialized();
        let Some(w) = self.widgets.iter_mut().find(|w| w.id == widget_id) else {
            return false;
        };
        w.clock_config.clock_size = (w.clock_config.clock_size + delta).clamp(18, 96);
        self.sync_fields_to_active_workspace();
        save(self);
        true
    }



    pub fn adjust_clock_date_size(&mut self, widget_id: &str, delta: i32) -> bool {
        self.ensure_workspaces_initialized();
        let Some(w) = self.widgets.iter_mut().find(|w| w.id == widget_id) else {
            return false;
        };
        w.clock_config.date_size = (w.clock_config.date_size + delta).clamp(9, 36);
        self.sync_fields_to_active_workspace();
        save(self);
        true
    }



    pub fn adjust_clock_weekday_size(&mut self, widget_id: &str, delta: i32) -> bool {
        self.ensure_workspaces_initialized();
        let Some(w) = self.widgets.iter_mut().find(|w| w.id == widget_id) else {
            return false;
        };
        w.clock_config.weekday_size = (w.clock_config.weekday_size + delta).clamp(9, 32);
        self.sync_fields_to_active_workspace();
        save(self);
        true
    }



    pub fn adjust_clock_line_height(&mut self, widget_id: &str, delta: i32) -> bool {
        self.ensure_workspaces_initialized();
        let Some(w) = self.widgets.iter_mut().find(|w| w.id == widget_id) else {
            return false;
        };
        w.clock_config.line_height = (w.clock_config.line_height + delta).clamp(0, 24);
        self.sync_fields_to_active_workspace();
        save(self);
        true
    }



    pub fn adjust_clock_weight(&mut self, widget_id: &str, delta: i32) -> bool {
        self.ensure_workspaces_initialized();
        let Some(w) = self.widgets.iter_mut().find(|w| w.id == widget_id) else {
            return false;
        };
        w.clock_config.clock_weight = step_font_weight(w.clock_config.clock_weight, delta);
        self.sync_fields_to_active_workspace();
        save(self);
        true
    }



    pub fn adjust_clock_date_weight(&mut self, widget_id: &str, delta: i32) -> bool {
        self.ensure_workspaces_initialized();
        let Some(w) = self.widgets.iter_mut().find(|w| w.id == widget_id) else {
            return false;
        };
        w.clock_config.date_weight = step_font_weight(w.clock_config.date_weight, delta);
        self.sync_fields_to_active_workspace();
        save(self);
        true
    }



    pub fn adjust_clock_weekday_weight(&mut self, widget_id: &str, delta: i32) -> bool {
        self.ensure_workspaces_initialized();
        let Some(w) = self.widgets.iter_mut().find(|w| w.id == widget_id) else {
            return false;
        };
        w.clock_config.weekday_weight = step_font_weight(w.clock_config.weekday_weight, delta);
        self.sync_fields_to_active_workspace();
        save(self);
        true
    }



    pub fn set_clock_bg_mode(&mut self, widget_id: &str, mode: &str) -> bool {
        self.ensure_workspaces_initialized();
        let Some(w) = self.widgets.iter_mut().find(|w| w.id == widget_id) else {
            return false;
        };
        let valid_mode = match mode {
            "transparent" => "transparent",
            _ => "solid",
        };
        w.clock_config.bg_mode = valid_mode.to_string();
        w.clock_config.transparent_bg = valid_mode == "transparent";
        self.sync_fields_to_active_workspace();
        save(self);
        true
    }



    pub fn cycle_clock_font_family(&mut self, widget_id: &str, delta: i32) -> Option<String> {
        self.ensure_workspaces_initialized();
        let w = self.widgets.iter_mut().find(|w| w.id == widget_id)?;
        let next_font = crate::fonts::cycle_font_family(&w.clock_config.font_family, delta);
        w.clock_config.font_family = next_font.clone();
        self.sync_fields_to_active_workspace();
        save(self);
        Some(next_font)
    }

    pub fn set_clock_font_family(&mut self, widget_id: &str, family: &str) -> bool {
        self.ensure_workspaces_initialized();
        let Some(w) = self.widgets.iter_mut().find(|w| w.id == widget_id) else {
            return false;
        };
        w.clock_config.font_family = crate::fonts::resolve_font_family(family);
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

    pub fn toggle_ai_monitor_settings(&mut self, widget_id: &str) -> bool {
        self.ensure_workspaces_initialized();
        let Some(w) = self.widgets.iter_mut().find(|w| w.id == widget_id) else {
            return false;
        };
        w.ai_monitor_config.show_settings = !w.ai_monitor_config.show_settings;
        self.sync_fields_to_active_workspace();
        save(self);
        true
    }

    pub fn toggle_ai_monitor_provider(&mut self, widget_id: &str, provider_id: &str) -> bool {
        self.ensure_workspaces_initialized();
        let is_enabled = {
            let Some(w) = self.widgets.iter_mut().find(|w| w.id == widget_id) else {
                return false;
            };
            w.ai_monitor_config.toggle_provider(provider_id);
            w.ai_monitor_config.is_provider_enabled(provider_id)
        };
        self.sync_fields_to_active_workspace();
        save(self);
        crate::ai_monitor::set_provider_enabled(provider_id, is_enabled);
        true
    }

    pub fn get_all_disabled_providers(&self) -> Vec<String> {
        let mut disabled = Vec::new();
        for w in &self.widgets {
            if w.widget_type == crate::widgets::WidgetType::AiAgentMonitor {
                for p in &w.ai_monitor_config.disabled_providers {
                    if !disabled.iter().any(|d: &String| d.eq_ignore_ascii_case(p)) {
                        disabled.push(p.clone());
                    }
                }
            }
        }
        disabled
    }

    pub fn flush_save(&mut self) {
        self.sync_fields_to_active_workspace();
        save(self);
    }

    // -----------------------------------------------------------------
    // Persistent Dock Operations (shared across all workspaces)
    // -----------------------------------------------------------------

    pub fn find_dock_app(&self, dock_app_id: &str) -> Option<&AppRecord> {
        self.dock.apps.iter().find(|a| a.id == dock_app_id)
    }

    pub fn is_app_pinned_to_dock(&self, app_id: &str) -> bool {
        self.find_app(app_id).is_some_and(|a| self.dock.contains_target(a))
    }

    /// Pins a copy of the grid app `app_id` to the dock, inserted at `index`
    /// (appended when out of range). Returns false when the app is unknown
    /// or the same target is already pinned.
    pub fn pin_app_to_dock(&mut self, app_id: &str, index: i32) -> bool {
        let Some(src) = self.find_app(app_id).cloned() else { return false };
        if self.dock.contains_target(&src) {
            return false;
        }
        let rec = AppRecord {
            id: generate_unique_id("dock", &src.name),
            group_id: None,
            grid_col: -1,
            grid_row: -1,
            ..src
        };
        let len = self.dock.apps.len();
        let at = if index < 0 || index as usize > len { len } else { index as usize };
        self.dock.apps.insert(at, rec);
        self.flush_save();
        true
    }

    /// Unpins the dock entry whose source target matches the grid app `app_id`.
    pub fn unpin_grid_app_from_dock(&mut self, app_id: &str) -> bool {
        let Some(src) = self.find_app(app_id).cloned() else { return false };
        let before = self.dock.apps.len();
        self.dock.apps.retain(|a| {
            !(a.target.eq_ignore_ascii_case(&src.target)
                && a.arguments.trim().eq_ignore_ascii_case(src.arguments.trim()))
        });
        if self.dock.apps.len() != before {
            self.flush_save();
            true
        } else {
            false
        }
    }

    pub fn remove_dock_app(&mut self, dock_app_id: &str) -> bool {
        let before = self.dock.apps.len();
        self.dock.apps.retain(|a| a.id != dock_app_id);
        if self.dock.apps.len() != before {
            self.flush_save();
            true
        } else {
            false
        }
    }

    pub fn reorder_dock_app(&mut self, from: i32, to: i32) -> bool {
        let len = self.dock.apps.len() as i32;
        if from < 0 || from >= len || to < 0 || from == to {
            return false;
        }
        let item = self.dock.apps.remove(from as usize);
        let to = (to.min(len - 1)) as usize;
        self.dock.apps.insert(to, item);
        self.flush_save();
        true
    }

    pub fn set_dock_position(&mut self, position: DockPosition) -> bool {
        if self.dock.position == position && self.dock.enabled {
            return false;
        }
        self.dock.position = position;
        self.dock.enabled = true;
        self.flush_save();
        true
    }

    pub fn set_dock_enabled(&mut self, enabled: bool) -> bool {
        if self.dock.enabled == enabled {
            return false;
        }
        self.dock.enabled = enabled;
        self.flush_save();
        true
    }

    pub fn adjust_sysmon_refresh(&mut self, widget_id: &str, delta: i32) -> bool {
        self.ensure_workspaces_initialized();
        let Some(w) = self.widgets.iter_mut().find(|w| w.id == widget_id) else {
            return false;
        };
        let new_val = (w.system_monitor_config.refresh_interval_secs + delta).clamp(1, 10);
        if new_val == w.system_monitor_config.refresh_interval_secs {
            return false;
        }
        w.system_monitor_config.refresh_interval_secs = new_val;
        self.sync_fields_to_active_workspace();
        save(self);
        true
    }



    pub fn cycle_music_session(&mut self, widget_id: &str, delta: i32) -> bool {
        self.ensure_workspaces_initialized();
        let Some(w) = self.widgets.iter_mut().find(|w| w.id == widget_id) else {
            return false;
        };
        let cur = &w.music_config.selected_session_id;
        let next = crate::music::cycle_media_session(cur, delta);
        if next.is_empty() || next == *cur {
            return false;
        }
        w.music_config.selected_session_id = next;
        self.sync_fields_to_active_workspace();
        save(self);
        true
    }



    pub fn find_widget(&self, widget_id: &str) -> Option<&WidgetRecord> {
        self.widgets.iter().find(|w| w.id == widget_id)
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
            grid_col: -1,
            grid_row: -1,
            extra: std::collections::HashMap::new(),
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
        dock: DockConfig::default(),
        notch: NotchConfig::default(),
        settings: DesktopSettings::default(),
        extra: std::collections::HashMap::new(),
        active_columns: 0,
        active_screen_w: 0,
        synced_workspace_id: String::new(),
    };
    cfg.ensure_consistency();
    save(&cfg);
    cfg
}

fn step_font_weight(current: i32, delta: i32) -> i32 {
    let weights = [300, 400, 500, 600, 700, 800];
    let idx = weights
        .iter()
        .position(|&w| w == current)
        .unwrap_or_else(|| {
            weights
                .iter()
                .enumerate()
                .min_by_key(|(_, w)| (*w - current).abs())
                .map(|(i, _)| i)
                .unwrap_or(3)
        });
    let step = if delta.abs() >= 50 { delta.signum() } else { delta };
    let new_idx = (idx as i32 + step).clamp(0, (weights.len() - 1) as i32) as usize;
    weights[new_idx]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_app(id: &str, name: &str, target: &str) -> AppRecord {
        AppRecord {
            id: id.to_string(),
            name: name.to_string(),
            target: target.to_string(),
            arguments: String::new(),
            working_dir: String::new(),
            icon_file: None,
            full_bleed: false,
            group_id: None,
            grid_col: 0,
            grid_row: 0,
            extra: std::collections::HashMap::new(),
        }
    }

    fn two_workspace_config_on_gaming() -> LauncherConfig {
        let app_a = sample_app("app-home", "App Home", "C:\\Windows\\notepad.exe");
        let app_b = sample_app("app-gaming", "App Gaming", "C:\\Windows\\calc.exe");
        let mut cfg = LauncherConfig {
            version: CONFIG_VERSION,
            workspaces: vec![
                WorkspaceRecord {
                    id: "ws-home".to_string(),
                    name: "Home".to_string(),
                    apps: vec![app_a],
                    groups: Vec::new(),
                    order: vec!["app:app-home".to_string()],
                    widgets: Vec::new(),
                    grid_order: vec!["app:app-home".to_string()],
                    extra: std::collections::HashMap::new(),
                },
                WorkspaceRecord {
                    id: "ws-gaming".to_string(),
                    name: "Gaming".to_string(),
                    apps: vec![app_b],
                    groups: Vec::new(),
                    order: vec!["app:app-gaming".to_string()],
                    widgets: Vec::new(),
                    grid_order: vec!["app:app-gaming".to_string()],
                    extra: std::collections::HashMap::new(),
                },
            ],
            active_workspace_id: "ws-gaming".to_string(),
            ..Default::default()
        };
        cfg.post_deserialize();
        cfg
    }

    #[test]
    fn startup_switch_preserves_distinct_home_and_gaming_workspaces() {
        let mut cfg = two_workspace_config_on_gaming();
        cfg.select_first_workspace_on_startup();
        assert_eq!(cfg.active_workspace_id, "ws-home");
        assert_eq!(cfg.apps.len(), 1);
        assert_eq!(cfg.apps[0].id, "app-home");

        assert!(cfg.switch_workspace("ws-gaming"));
        assert_eq!(cfg.apps[0].id, "app-gaming");

        assert!(cfg.switch_workspace("ws-home"));
        assert_eq!(cfg.apps[0].id, "app-home");
        assert_eq!(cfg.workspaces[0].apps[0].id, "app-home");
        assert_eq!(cfg.workspaces[1].apps[0].id, "app-gaming");
    }

    #[test]
    fn direct_active_workspace_id_mutation_does_not_overwrite_target_workspace() {
        let mut cfg = two_workspace_config_on_gaming();
        assert_eq!(cfg.synced_workspace_id, "ws-gaming");

        // Simulate stale caller changing active_workspace_id without reloading mirror fields
        cfg.active_workspace_id = "ws-home".to_string();
        cfg.ensure_consistency();

        assert_eq!(cfg.apps.len(), 1);
        assert_eq!(cfg.apps[0].id, "app-home");
        assert_eq!(cfg.workspaces[0].apps[0].id, "app-home");
        assert_eq!(cfg.workspaces[1].apps[0].id, "app-gaming");
    }
}