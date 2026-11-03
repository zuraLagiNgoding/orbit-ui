//! Modular Native Desktop Widget System.
#![allow(dead_code)]
//!
//! Provides:
//! - Widget Registry for the 4 MVP widgets: Image, Sticky Notes, Clock & Date, To-do List.
//! - Persistent widget data models decoupled from UI components.
//! - Grid snapping, boundary clamping, and non-overlapping placement on the home screen.
//! - Local system clock & date formatting via Win32 `GetLocalTime`.
//! - Native Windows `IFileOpenDialog` image picker (`JPG`, `JPEG`, `PNG`, `WebP`, `BMP`, `GIF`).
//! - Cached and downsampled image decoding so full-resolution images are never reloaded repeatedly.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use windows::Win32::Foundation::SIZE;
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, DIB_RGB_COLORS, DeleteDC,
    DeleteObject, GetDIBits, GetObjectW, HBITMAP, HGDIOBJ,
};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::UI::Shell::{
    Common::COMDLG_FILTERSPEC, FOS_ALLOWMULTISELECT, FOS_FILEMUSTEXIST, FOS_PATHMUSTEXIST,
    FileOpenDialog, IFileOpenDialog, IShellItem, IShellItemImageFactory,
    SHCreateItemFromParsingName, SIGDN_FILESYSPATH, SIIGBF_RESIZETOFIT,
};
use windows::core::{HSTRING, Interface, PCWSTR, w};

use crate::apps::{ComGuard, IconData, display_name};
use crate::log;

pub const WIDGET_GRID_SNAP: i32 = 24;
pub const WIDGET_MIN_MARGIN_X: i32 = 48;
pub const WIDGET_MIN_MARGIN_TOP: i32 = 72;
pub const WIDGET_MIN_MARGIN_BOTTOM: i32 = 64;
const MAX_WIDGET_IMAGE_PX: i32 = 720;

// Unified Home Screen Grid metrics (shared between application icons and multi-cell widgets)
pub const GRID_ICON_SIZE: i32 = 88;
pub const GRID_CELL_WIDTH: i32 = 128;
pub const GRID_CELL_HEIGHT: i32 = 122; // 88 + 10 + 24
pub const GRID_H_GAP: i32 = 52;
pub const GRID_V_GAP: i32 = 40;
pub const GRID_SIDE_MARGIN: i32 = 96;
pub const GRID_TOP_MARGIN: i32 = 80;
pub const GRID_BOTTOM_MARGIN: i32 = 80;
pub const DEFAULT_GRID_COLUMNS: i32 = 6;

static WIDGET_ID_COUNTER: AtomicU64 = AtomicU64::new(1);

pub fn generate_widget_entity_id(prefix: &str, seed: &str) -> String {
    let mut h: u64 = 0xcbf29ce484222325;
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let seq = WIDGET_ID_COUNTER.fetch_add(1, Ordering::Relaxed);
    for b in seed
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

pub fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

// ---------------------------------------------------------------------------
// 1. Widget Registry & Types
// ---------------------------------------------------------------------------

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum WidgetType {
    Image,
    StickyNotes,
    Clock,
    TodoList,
}

impl Default for WidgetType {
    fn default() -> Self {
        Self::Clock
    }
}

impl WidgetType {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Image => "image",
            Self::StickyNotes => "sticky_notes",
            Self::Clock => "clock",
            Self::TodoList => "todo_list",
        }
    }

    pub fn from_str(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "image" => Some(Self::Image),
            "sticky_notes" | "stickynotes" | "notes" => Some(Self::StickyNotes),
            "clock" | "clock_date" => Some(Self::Clock),
            "todo_list" | "todolist" | "todo" => Some(Self::TodoList),
            _ => None,
        }
    }
}

#[derive(Clone, Debug)]
#[allow(dead_code)]
pub struct WidgetCatalogEntry {
    pub widget_type: WidgetType,
    pub type_id: &'static str,
    pub display_name: &'static str,
    pub description: &'static str,
    pub default_col_span: i32,
    pub default_row_span: i32,
    pub min_col_span: i32,
    pub min_row_span: i32,
    pub max_col_span: i32,
    pub max_row_span: i32,
    pub default_width: i32,
    pub default_height: i32,
    pub min_width: i32,
    pub min_height: i32,
    pub max_width: i32,
    pub max_height: i32,
}

// Note: 1 col = 128px, 2 cols = 308px, 3 cols = 488px, 4 cols = 668px
//       1 row = 122px, 2 rows = 284px, 3 rows = 446px, 4 rows = 608px
pub const WIDGET_REGISTRY: &[WidgetCatalogEntry] = &[
    WidgetCatalogEntry {
        widget_type: WidgetType::Clock,
        type_id: "clock",
        display_name: "Clock & Date",
        description: "Local time, 12h/24h format, optional seconds, and customizable date.",
        default_col_span: 2,
        default_row_span: 1,
        min_col_span: 1,
        min_row_span: 1,
        max_col_span: 4,
        max_row_span: 3,
        default_width: 308,
        default_height: 122,
        min_width: 128,
        min_height: 122,
        max_width: 668,
        max_height: 446,
    },
    WidgetCatalogEntry {
        widget_type: WidgetType::StickyNotes,
        type_id: "sticky_notes",
        display_name: "Sticky Notes",
        description: "Multi-note pad with colors, bullet lists, checklists, and autosave.",
        default_col_span: 2,
        default_row_span: 2,
        min_col_span: 1,
        min_row_span: 1,
        max_col_span: 4,
        max_row_span: 4,
        default_width: 308,
        default_height: 284,
        min_width: 128,
        min_height: 122,
        max_width: 668,
        max_height: 608,
    },
    WidgetCatalogEntry {
        widget_type: WidgetType::TodoList,
        type_id: "todo_list",
        display_name: "To-do List",
        description: "Task manager with priorities, due dates, reordering, and completion.",
        default_col_span: 2,
        default_row_span: 2,
        min_col_span: 1,
        min_row_span: 1,
        max_col_span: 4,
        max_row_span: 4,
        default_width: 308,
        default_height: 284,
        min_width: 128,
        min_height: 122,
        max_width: 668,
        max_height: 608,
    },
    WidgetCatalogEntry {
        widget_type: WidgetType::Image,
        type_id: "image",
        display_name: "Image",
        description: "Photo frame with Cover/Contain/Stretch modes and optional slideshow.",
        default_col_span: 2,
        default_row_span: 2,
        min_col_span: 1,
        min_row_span: 1,
        max_col_span: 4,
        max_row_span: 4,
        default_width: 308,
        default_height: 284,
        min_width: 128,
        min_height: 122,
        max_width: 668,
        max_height: 608,
    },
];

pub fn registry_entry(widget_type: WidgetType) -> &'static WidgetCatalogEntry {
    WIDGET_REGISTRY
        .iter()
        .find(|e| e.widget_type == widget_type)
        .unwrap_or(&WIDGET_REGISTRY[0])
}

// ---------------------------------------------------------------------------
// 2. Persistent Widget Data Models
// ---------------------------------------------------------------------------

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct ImageWidgetConfig {
    #[serde(default)]
    pub images: Vec<String>,
    #[serde(default)]
    pub active_index: usize,
    #[serde(default = "default_image_display_mode")]
    pub display_mode: String, // "cover", "contain", "stretch"
    #[serde(default)]
    pub slideshow_enabled: bool,
    #[serde(default = "default_slideshow_interval")]
    pub slideshow_interval_secs: u32,
}

fn default_image_display_mode() -> String {
    "cover".to_string()
}

fn default_slideshow_interval() -> u32 {
    10
}

impl Default for ImageWidgetConfig {
    fn default() -> Self {
        Self {
            images: Vec::new(),
            active_index: 0,
            display_mode: default_image_display_mode(),
            slideshow_enabled: false,
            slideshow_interval_secs: default_slideshow_interval(),
        }
    }
}

impl ImageWidgetConfig {
    pub fn normalize(&mut self) {
        self.images.retain(|p| !p.trim().is_empty());
        if self.images.is_empty() {
            self.active_index = 0;
        } else if self.active_index >= self.images.len() {
            self.active_index = self.images.len() - 1;
        }
        match self.display_mode.as_str() {
            "cover" | "contain" | "stretch" => {}
            _ => self.display_mode = "cover".to_string(),
        }
        if ![5, 10, 30, 60].contains(&self.slideshow_interval_secs) {
            self.slideshow_interval_secs = 10;
        }
    }

    pub fn current_image_path(&self) -> Option<&str> {
        self.images.get(self.active_index).map(String::as_str)
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct StickyChecklistItem {
    pub id: String,
    pub text: String,
    #[serde(default)]
    pub checked: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct StickyNoteItem {
    pub id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub content: String,
    #[serde(default = "default_note_color")]
    pub color: String, // "yellow", "blue", "green", "pink", "purple", "slate"
    #[serde(default = "default_note_format_mode")]
    pub format_mode: String, // "text", "bullets", "checklist"
    #[serde(default)]
    pub checklist: Vec<StickyChecklistItem>,
}

fn default_note_color() -> String {
    "yellow".to_string()
}

fn default_note_format_mode() -> String {
    "text".to_string()
}

impl Default for StickyNoteItem {
    fn default() -> Self {
        Self {
            id: generate_widget_entity_id("note", "Note 1"),
            title: "Quick Note".to_string(),
            content: String::new(),
            color: default_note_color(),
            format_mode: default_note_format_mode(),
            checklist: Vec::new(),
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct StickyNotesWidgetConfig {
    #[serde(default)]
    pub notes: Vec<StickyNoteItem>,
    #[serde(default)]
    pub active_note_index: usize,
}

impl Default for StickyNotesWidgetConfig {
    fn default() -> Self {
        Self {
            notes: vec![StickyNoteItem::default()],
            active_note_index: 0,
        }
    }
}

impl StickyNotesWidgetConfig {
    pub fn normalize(&mut self) {
        if self.notes.is_empty() {
            self.notes.push(StickyNoteItem::default());
        }
        for (idx, note) in self.notes.iter_mut().enumerate() {
            if note.id.trim().is_empty() {
                note.id = generate_widget_entity_id("note", &format!("Note {}", idx + 1));
            }
            if note.title.trim().is_empty() {
                note.title = format!("Note {}", idx + 1);
            }
            if !["yellow", "blue", "green", "pink", "purple", "slate"]
                .contains(&note.color.as_str())
            {
                note.color = "yellow".to_string();
            }
            if !["text", "bullets", "checklist"].contains(&note.format_mode.as_str()) {
                note.format_mode = "text".to_string();
            }
        }
        if self.active_note_index >= self.notes.len() {
            self.active_note_index = self.notes.len() - 1;
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct ClockWidgetConfig {
    #[serde(default)]
    pub use_24h: bool,
    #[serde(default)]
    pub show_seconds: bool,
    #[serde(default = "default_true")]
    pub show_weekday: bool,
    #[serde(default = "default_date_format")]
    pub date_format: String, // "long", "short", "iso"
}

fn default_true() -> bool {
    true
}

fn default_date_format() -> String {
    "long".to_string()
}

impl Default for ClockWidgetConfig {
    fn default() -> Self {
        Self {
            use_24h: false,
            show_seconds: false,
            show_weekday: true,
            date_format: default_date_format(),
        }
    }
}

impl ClockWidgetConfig {
    pub fn normalize(&mut self) {
        if !["long", "short", "iso"].contains(&self.date_format.as_str()) {
            self.date_format = "long".to_string();
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct TodoTaskItem {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub completed: bool,
    #[serde(default)]
    pub order: i32,
    #[serde(default)]
    pub created_at: u64,
    #[serde(default)]
    pub due_date: String,
    #[serde(default = "default_priority")]
    pub priority: String, // "none", "low", "medium", "high"
}

fn default_priority() -> String {
    "none".to_string()
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct TodoListWidgetConfig {
    #[serde(default)]
    pub tasks: Vec<TodoTaskItem>,
    #[serde(default = "default_true")]
    pub show_completed: bool,
}

impl Default for TodoListWidgetConfig {
    fn default() -> Self {
        Self {
            tasks: Vec::new(),
            show_completed: true,
        }
    }
}

impl TodoListWidgetConfig {
    pub fn normalize(&mut self) {
        self.tasks.retain(|t| !t.title.trim().is_empty());
        for (idx, t) in self.tasks.iter_mut().enumerate() {
            if t.id.trim().is_empty() {
                t.id = generate_widget_entity_id("task", &t.title);
            }
            if !["none", "low", "medium", "high"].contains(&t.priority.as_str()) {
                t.priority = "none".to_string();
            }
            t.order = idx as i32;
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct WidgetRecord {
    pub id: String,
    pub widget_type: WidgetType,
    pub workspace_id: String,
    #[serde(default)]
    pub grid_col: i32,
    #[serde(default)]
    pub grid_row: i32,
    #[serde(default)]
    pub col_span: i32,
    #[serde(default)]
    pub row_span: i32,
    #[serde(default)]
    pub x: i32,
    #[serde(default)]
    pub y: i32,
    #[serde(default)]
    pub width: i32,
    #[serde(default)]
    pub height: i32,
    #[serde(default = "default_true")]
    pub visible: bool,
    #[serde(default)]
    pub image_config: ImageWidgetConfig,
    #[serde(default)]
    pub sticky_config: StickyNotesWidgetConfig,
    #[serde(default)]
    pub clock_config: ClockWidgetConfig,
    #[serde(default)]
    pub todo_config: TodoListWidgetConfig,
}

impl WidgetRecord {
    pub fn new_at_grid(
        widget_type: WidgetType,
        workspace_id: &str,
        grid_col: i32,
        grid_row: i32,
        col_span: i32,
        row_span: i32,
        screen_w: i32,
        columns: i32,
    ) -> Self {
        let entry = registry_entry(widget_type);
        let id = generate_widget_entity_id("widget", entry.type_id);
        let (cs, rs) = clamp_widget_span(widget_type, col_span, row_span, columns);
        let col = grid_col.clamp(0, (columns.max(1) - cs).max(0));
        let row = grid_row.max(0);
        let (x, y, width, height) = grid_cell_to_pixel_rect(col, row, cs, rs, screen_w, columns);
        let mut record = Self {
            id,
            widget_type,
            workspace_id: workspace_id.to_string(),
            grid_col: col,
            grid_row: row,
            col_span: cs,
            row_span: rs,
            x,
            y,
            width,
            height,
            visible: true,
            image_config: ImageWidgetConfig::default(),
            sticky_config: StickyNotesWidgetConfig::default(),
            clock_config: ClockWidgetConfig::default(),
            todo_config: TodoListWidgetConfig::default(),
        };
        record.normalize_for_grid(columns, screen_w);
        record
    }

    pub fn new(widget_type: WidgetType, workspace_id: &str, x: i32, y: i32) -> Self {
        let entry = registry_entry(widget_type);
        let (col, row) = pixel_pos_to_grid_cell(x, y, 1920, DEFAULT_GRID_COLUMNS);
        Self::new_at_grid(
            widget_type,
            workspace_id,
            col,
            row,
            entry.default_col_span,
            entry.default_row_span,
            1920,
            DEFAULT_GRID_COLUMNS,
        )
    }

    pub fn normalize(&mut self) {
        self.normalize_for_grid(DEFAULT_GRID_COLUMNS, 1920);
    }

    pub fn normalize_for_grid(&mut self, columns: i32, screen_w: i32) {
        let cols = columns.clamp(4, 8);
        let entry = registry_entry(self.widget_type);

        // Backward-compatible migration: if loaded from a config without col_span/row_span,
        // derive grid cell coordinates and spans from legacy pixel x, y, width, height.
        if self.col_span <= 0 || self.row_span <= 0 {
            if self.width > 0 && self.height > 0 {
                let (cs, rs) = pixel_size_to_grid_span(self.widget_type, self.width, self.height, cols);
                let (c, r) = pixel_pos_to_grid_cell(self.x, self.y, screen_w, cols);
                self.col_span = cs;
                self.row_span = rs;
                self.grid_col = c;
                self.grid_row = r;
            } else {
                self.col_span = entry.default_col_span;
                self.row_span = entry.default_row_span;
            }
        }

        let (cs, rs) = clamp_widget_span(self.widget_type, self.col_span, self.row_span, cols);
        self.col_span = cs;
        self.row_span = rs;
        self.grid_col = self.grid_col.clamp(0, (cols - cs).max(0));
        self.grid_row = self.grid_row.max(0);

        let (px, py, pw, ph) = grid_cell_to_pixel_rect(
            self.grid_col,
            self.grid_row,
            self.col_span,
            self.row_span,
            screen_w,
            cols,
        );
        self.x = px;
        self.y = py;
        self.width = pw;
        self.height = ph;

        self.image_config.normalize();
        self.sticky_config.normalize();
        self.clock_config.normalize();
        self.todo_config.normalize();
    }
}

// ---------------------------------------------------------------------------
// 3. Unified Home Screen Grid Layout, Snapping & Overlap Prevention
// ---------------------------------------------------------------------------

pub fn compute_grid_columns(screen_w: i32) -> i32 {
    let pitch_x = GRID_CELL_WIDTH + GRID_H_GAP; // 180
    let raw = (screen_w.max(800) - 2 * GRID_SIDE_MARGIN + GRID_H_GAP) / pitch_x;
    raw.clamp(4, 8)
}

pub fn compute_grid_left(screen_w: i32, columns: i32) -> i32 {
    let cols = columns.clamp(4, 8);
    let grid_width = cols * GRID_CELL_WIDTH + (cols - 1) * GRID_H_GAP;
    ((screen_w.max(grid_width) - grid_width) / 2).max(0)
}

pub fn grid_span_to_pixel_size(col_span: i32, row_span: i32) -> (i32, i32) {
    let cs = col_span.max(1);
    let rs = row_span.max(1);
    let w = cs * GRID_CELL_WIDTH + (cs - 1) * GRID_H_GAP;
    let h = rs * GRID_CELL_HEIGHT + (rs - 1) * GRID_V_GAP;
    (w, h)
}

pub fn grid_cell_to_pixel_rect(
    col: i32,
    row: i32,
    col_span: i32,
    row_span: i32,
    screen_w: i32,
    columns: i32,
) -> (i32, i32, i32, i32) {
    let cols = columns.clamp(4, 8);
    let grid_left = compute_grid_left(screen_w, cols);
    let pitch_x = GRID_CELL_WIDTH + GRID_H_GAP;
    let pitch_y = GRID_CELL_HEIGHT + GRID_V_GAP;
    let x = grid_left + col.max(0) * pitch_x;
    let y = GRID_TOP_MARGIN + row.max(0) * pitch_y;
    let (w, h) = grid_span_to_pixel_size(col_span, row_span);
    (x, y, w, h)
}

pub fn pixel_pos_to_grid_cell(x: i32, y: i32, screen_w: i32, columns: i32) -> (i32, i32) {
    let cols = columns.clamp(4, 8);
    let grid_left = compute_grid_left(screen_w, cols);
    let pitch_x = GRID_CELL_WIDTH + GRID_H_GAP;
    let pitch_y = GRID_CELL_HEIGHT + GRID_V_GAP;
    let raw_col = ((x - grid_left) as f64 / pitch_x as f64).round() as i32;
    let raw_row = ((y - GRID_TOP_MARGIN) as f64 / pitch_y as f64).round() as i32;
    (raw_col.clamp(0, cols - 1), raw_row.max(0))
}

pub fn clamp_widget_span(
    widget_type: WidgetType,
    col_span: i32,
    row_span: i32,
    columns: i32,
) -> (i32, i32) {
    let entry = registry_entry(widget_type);
    let cols = columns.clamp(4, 8);
    let max_cs = entry.max_col_span.min(cols).max(entry.min_col_span);
    let cs = col_span.clamp(entry.min_col_span, max_cs);
    let rs = row_span.clamp(entry.min_row_span, entry.max_row_span);
    (cs, rs)
}

pub fn pixel_size_to_grid_span(
    widget_type: WidgetType,
    width: i32,
    height: i32,
    columns: i32,
) -> (i32, i32) {
    let pitch_x = GRID_CELL_WIDTH + GRID_H_GAP;
    let pitch_y = GRID_CELL_HEIGHT + GRID_V_GAP;
    let raw_cs = ((width + GRID_H_GAP) as f64 / pitch_x as f64).round() as i32;
    let raw_rs = ((height + GRID_V_GAP) as f64 / pitch_y as f64).round() as i32;
    clamp_widget_span(widget_type, raw_cs, raw_rs, columns)
}

pub fn is_valid_widget_grid_position(
    col: i32,
    row: i32,
    col_span: i32,
    row_span: i32,
    columns: i32,
) -> bool {
    let cols = columns.clamp(4, 8);
    col >= 0 && row >= 0 && col_span >= 1 && row_span >= 1 && col + col_span <= cols
}

pub fn cells_overlap(
    a_col: i32,
    a_row: i32,
    a_cs: i32,
    a_rs: i32,
    b_col: i32,
    b_row: i32,
    b_cs: i32,
    b_rs: i32,
) -> bool {
    a_col < b_col + b_cs && a_col + a_cs > b_col && a_row < b_row + b_rs && a_row + a_rs > b_row
}

pub fn widget_cells_overlap_any(
    existing: &[WidgetRecord],
    col: i32,
    row: i32,
    col_span: i32,
    row_span: i32,
    ignore_id: Option<&str>,
) -> bool {
    existing.iter().any(|other| {
        if !other.visible || ignore_id == Some(other.id.as_str()) {
            return false;
        }
        cells_overlap(
            col,
            row,
            col_span,
            row_span,
            other.grid_col,
            other.grid_row,
            other.col_span,
            other.row_span,
        )
    })
}

/// Resolves a valid, non-overlapping grid cell `(col, row)` for a widget of size `(col_span, row_span)`.
pub fn resolve_widget_grid_placement(
    existing: &[WidgetRecord],
    desired_col: i32,
    desired_row: i32,
    col_span: i32,
    row_span: i32,
    columns: i32,
    ignore_id: Option<&str>,
) -> (i32, i32) {
    let cols = columns.clamp(4, 8);
    let cs = col_span.clamp(1, cols);
    let rs = row_span.max(1);
    let max_col = (cols - cs).max(0);
    let c0 = desired_col.clamp(0, max_col);
    let r0 = desired_row.max(0);

    if !widget_cells_overlap_any(existing, c0, r0, cs, rs, ignore_id) {
        return (c0, r0);
    }

    let mut best = (c0, r0);
    let mut best_score = i64::MAX;

    let max_search_row = existing
        .iter()
        .map(|w| w.grid_row + w.row_span)
        .max()
        .unwrap_or(0)
        .max(r0)
        + rs
        + 6;

    for r in 0..=max_search_row {
        for c in 0..=max_col {
            if !widget_cells_overlap_any(existing, c, r, cs, rs, ignore_id) {
                let dc = (c - c0).abs() as i64;
                let dr = (r - r0).abs() as i64;
                let score = (dc * dc + dr * dr) * 1000 + (r as i64) * 10 + (c as i64);
                if score < best_score {
                    best_score = score;
                    best = (c, r);
                }
            }
        }
    }

    best
}

/// Computes the exact `(grid_col, grid_row)` for each of the `app_count` top-level application/group items,
/// flowing sequentially into unoccupied `1x1` cells around all visible multi-cell widgets.
pub fn compute_app_grid_positions(
    app_count: usize,
    widgets: &[WidgetRecord],
    columns: i32,
) -> Vec<(i32, i32)> {
    let cols = columns.clamp(4, 8);
    let mut positions = Vec::with_capacity(app_count);
    let mut row = 0i32;
    while positions.len() < app_count {
        for col in 0..cols {
            if positions.len() >= app_count {
                break;
            }
            if !widget_cells_overlap_any(widgets, col, row, 1, 1, None) {
                positions.push((col, row));
            }
        }
        row += 1;
    }
    positions
}

/// Finds the first available `(grid_col, grid_row)` for a newly added widget of size `(col_span, row_span)`
/// that does not overlap any existing widget OR any currently occupied application cell.
pub fn find_initial_widget_grid_position(
    existing: &[WidgetRecord],
    app_count: usize,
    col_span: i32,
    row_span: i32,
    columns: i32,
) -> (i32, i32) {
    let cols = columns.clamp(4, 8);
    let cs = col_span.clamp(1, cols);
    let rs = row_span.max(1);
    let max_col = (cols - cs).max(0);
    let app_positions = compute_app_grid_positions(app_count, existing, cols);

    let max_search_row = existing
        .iter()
        .map(|w| w.grid_row + w.row_span)
        .chain(app_positions.iter().map(|&(_, r)| r + 1))
        .max()
        .unwrap_or(0)
        + rs
        + 4;

    for r in 0..=max_search_row {
        for c in 0..=max_col {
            if widget_cells_overlap_any(existing, c, r, cs, rs, None) {
                continue;
            }
            let overlaps_app = app_positions
                .iter()
                .any(|&(ac, ar)| cells_overlap(c, r, cs, rs, ac, ar, 1, 1));
            if !overlaps_app {
                return (c, r);
            }
        }
    }

    resolve_widget_grid_placement(existing, 0, 0, cs, rs, cols, None)
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UnifiedGridSolution {
    /// Ordered `(col, row)` positions corresponding 1:1 with the `"app:..."` and `"group:..."` entries in `order`.
    pub app_positions: Vec<(i32, i32)>,
    /// Ordered `(tag, col, row, col_span, row_span)` for every element in `grid_order`.
    pub element_rects: Vec<(String, i32, i32, i32, i32)>,
}

pub fn advance_reading_pos(row: i32, col: i32, col_span: i32, cols: i32) -> (i32, i32) {
    if col + col_span < cols {
        (row, col + col_span)
    } else {
        (row + 1, 0)
    }
}

pub fn rect_overlaps_occupied(
    occupied: &std::collections::HashSet<(i32, i32)>,
    col: i32,
    row: i32,
    col_span: i32,
    row_span: i32,
) -> bool {
    for r in row..(row + row_span.max(1)) {
        for c in col..(col + col_span.max(1)) {
            if occupied.contains(&(c, r)) {
                return true;
            }
        }
    }
    false
}

pub fn mark_rect_occupied(
    occupied: &mut std::collections::HashSet<(i32, i32)>,
    col: i32,
    row: i32,
    col_span: i32,
    row_span: i32,
) {
    for r in row..(row + row_span.max(1)) {
        for c in col..(col + col_span.max(1)) {
            occupied.insert((c, r));
        }
    }
}

pub fn find_first_free_rect(
    occupied: &std::collections::HashSet<(i32, i32)>,
    min_reading_pos: (i32, i32),
    col_span: i32,
    row_span: i32,
    columns: i32,
) -> (i32, i32) {
    let cols = columns.clamp(4, 8);
    let cs = col_span.clamp(1, cols);
    let rs = row_span.max(1);
    let max_col = (cols - cs).max(0);
    let (min_row, min_col) = (min_reading_pos.0.max(0), min_reading_pos.1.max(0));

    let mut r = min_row;
    loop {
        let start_col = if r == min_row { min_col } else { 0 };
        if start_col <= max_col {
            for c in start_col..=max_col {
                if !rect_overlaps_occupied(occupied, c, r, cs, rs) {
                    return (c, r);
                }
            }
        }
        r += 1;
    }
}

/// Identifies which widgets in `grid_order` are currently flush/packed against their preceding items
/// (so that if an item before them is removed or moved after them, they pull back cleanly).
pub fn detect_packed_widgets(
    grid_order: &[String],
    widgets: &[WidgetRecord],
    columns: i32,
) -> std::collections::HashSet<String> {
    let cols = columns.clamp(4, 8);
    let mut occupied = std::collections::HashSet::new();
    let mut min_reading_pos = (0i32, 0i32);
    let mut packed = std::collections::HashSet::new();

    for tag in grid_order {
        if let Some(wid) = tag.strip_prefix("widget:") {
            if let Some(w) = widgets.iter().find(|w| w.id == wid && w.visible) {
                let (cs, rs) = clamp_widget_span(w.widget_type, w.col_span, w.row_span, cols);
                let (expected_col, expected_row) =
                    find_first_free_rect(&occupied, min_reading_pos, cs, rs, cols);
                if (w.grid_col, w.grid_row) == (expected_col, expected_row) {
                    packed.insert(w.id.clone());
                }
                let actual_col = w.grid_col.clamp(0, (cols - cs).max(0));
                let actual_row = w.grid_row.max(0);
                let (placed_col, placed_row) = if (actual_row, actual_col) >= min_reading_pos
                    && !rect_overlaps_occupied(&occupied, actual_col, actual_row, cs, rs)
                {
                    (actual_col, actual_row)
                } else {
                    (expected_col, expected_row)
                };
                mark_rect_occupied(&mut occupied, placed_col, placed_row, cs, rs);
                min_reading_pos = advance_reading_pos(placed_row, placed_col, cs, cols);
            }
        } else if tag.starts_with("app:") || tag.starts_with("group:") {
            let (col, row) = find_first_free_rect(&occupied, min_reading_pos, 1, 1, cols);
            mark_rect_occupied(&mut occupied, col, row, 1, 1);
            min_reading_pos = advance_reading_pos(row, col, 1, cols);
        }
    }

    packed
}

/// Solves the unified grid layout for both `1x1` application/group items and multi-cell widgets
/// according to their unified reading-order sequence `grid_order`.
pub fn solve_unified_grid_layout(
    order: &[String],
    grid_order: &[String],
    widgets: &mut [WidgetRecord],
    columns: i32,
    screen_w: i32,
    reflow_widget_ids: Option<&std::collections::HashSet<String>>,
) -> UnifiedGridSolution {
    let cols = columns.clamp(4, 8);
    let mut occupied = std::collections::HashSet::new();
    let mut min_reading_pos = (0i32, 0i32);
    let mut app_pos_map = std::collections::HashMap::with_capacity(order.len());
    let mut element_rects = Vec::with_capacity(grid_order.len());

    for tag in grid_order {
        if let Some(wid) = tag.strip_prefix("widget:") {
            if let Some(w) = widgets.iter_mut().find(|w| w.id == wid && w.visible) {
                let (cs, rs) = clamp_widget_span(w.widget_type, w.col_span, w.row_span, cols);
                let cur_col = w.grid_col.clamp(0, (cols - cs).max(0));
                let cur_row = w.grid_row.max(0);
                let pull_back = reflow_widget_ids
                    .map(|set| set.contains(&w.id))
                    .unwrap_or(false);

                let (col, row) = if !pull_back
                    && (cur_row, cur_col) >= min_reading_pos
                    && !rect_overlaps_occupied(&occupied, cur_col, cur_row, cs, rs)
                {
                    (cur_col, cur_row)
                } else {
                    find_first_free_rect(&occupied, min_reading_pos, cs, rs, cols)
                };

                let (px, py, pw, ph) = grid_cell_to_pixel_rect(col, row, cs, rs, screen_w, cols);
                w.grid_col = col;
                w.grid_row = row;
                w.col_span = cs;
                w.row_span = rs;
                w.x = px;
                w.y = py;
                w.width = pw;
                w.height = ph;

                mark_rect_occupied(&mut occupied, col, row, cs, rs);
                min_reading_pos = advance_reading_pos(row, col, cs, cols);
                element_rects.push((tag.clone(), col, row, cs, rs));
            }
        } else if tag.starts_with("app:") || tag.starts_with("group:") {
            let (col, row) = find_first_free_rect(&occupied, min_reading_pos, 1, 1, cols);
            mark_rect_occupied(&mut occupied, col, row, 1, 1);
            app_pos_map.insert(tag.clone(), (col, row));
            min_reading_pos = advance_reading_pos(row, col, 1, cols);
            element_rects.push((tag.clone(), col, row, 1, 1));
        }
    }

    let mut app_positions = Vec::with_capacity(order.len());
    for tag in order {
        if let Some(&pos) = app_pos_map.get(tag) {
            app_positions.push(pos);
        } else {
            let (col, row) = find_first_free_rect(&occupied, min_reading_pos, 1, 1, cols);
            mark_rect_occupied(&mut occupied, col, row, 1, 1);
            min_reading_pos = advance_reading_pos(row, col, 1, cols);
            app_positions.push((col, row));
        }
    }

    UnifiedGridSolution {
        app_positions,
        element_rects,
    }
}

/// Updates `grid_order` when a widget `widget_id` is explicitly moved or resized to `(w_col, w_row, w_cs, w_rs)`,
/// preserving the relative order of all other elements while placing `widget:<widget_id>` at its new
/// reading-order position `(w_row, w_col)`.
pub fn insert_widget_into_grid_order(
    grid_order: &mut Vec<String>,
    widgets: &[WidgetRecord],
    widget_id: &str,
    w_col: i32,
    w_row: i32,
    w_cs: i32,
    w_rs: i32,
    columns: i32,
) {
    let cols = columns.clamp(4, 8);
    let w_tag = format!("widget:{widget_id}");
    grid_order.retain(|t| t != &w_tag);

    let mut occupied = std::collections::HashSet::new();
    mark_rect_occupied(&mut occupied, w_col, w_row, w_cs, w_rs);

    let mut min_reading_pos = (0i32, 0i32);
    let mut insert_idx = grid_order.len();

    for (idx, tag) in grid_order.iter().enumerate() {
        let (e_col, e_row, e_cs, e_rs) = if let Some(wid) = tag.strip_prefix("widget:") {
            if let Some(other) = widgets.iter().find(|w| w.id == wid && w.visible) {
                let (cs, rs) = clamp_widget_span(other.widget_type, other.col_span, other.row_span, cols);
                let cur_c = other.grid_col.clamp(0, (cols - cs).max(0));
                let cur_r = other.grid_row.max(0);
                let (c, r) = if (cur_r, cur_c) >= min_reading_pos
                    && !rect_overlaps_occupied(&occupied, cur_c, cur_r, cs, rs)
                {
                    (cur_c, cur_r)
                } else {
                    find_first_free_rect(&occupied, min_reading_pos, cs, rs, cols)
                };
                (c, r, cs, rs)
            } else {
                continue;
            }
        } else {
            let (c, r) = find_first_free_rect(&occupied, min_reading_pos, 1, 1, cols);
            (c, r, 1, 1)
        };

        if insert_idx == grid_order.len() && (e_row, e_col) > (w_row, w_col) {
            insert_idx = idx;
        }

        mark_rect_occupied(&mut occupied, e_col, e_row, e_cs, e_rs);
        min_reading_pos = advance_reading_pos(e_row, e_col, e_cs, cols);
    }

    grid_order.insert(insert_idx, w_tag);
}

pub fn snap_to_grid(val: i32) -> i32 {
    let half = WIDGET_GRID_SNAP / 2;
    if val >= 0 {
        ((val + half) / WIDGET_GRID_SNAP) * WIDGET_GRID_SNAP
    } else {
        ((val - half) / WIDGET_GRID_SNAP) * WIDGET_GRID_SNAP
    }
}

pub fn clamp_widget_size(widget_type: WidgetType, width: i32, height: i32) -> (i32, i32) {
    let (cs, rs) = pixel_size_to_grid_span(widget_type, width, height, DEFAULT_GRID_COLUMNS);
    grid_span_to_pixel_size(cs, rs)
}

pub fn clamp_widget_position(
    x: i32,
    y: i32,
    width: i32,
    _height: i32,
    screen_w: i32,
    _screen_h: i32,
) -> (i32, i32) {
    let cols = compute_grid_columns(screen_w);
    let (col, row) = pixel_pos_to_grid_cell(x, y, screen_w, cols);
    let pitch_x = GRID_CELL_WIDTH + GRID_H_GAP;
    let cs = ((width + GRID_H_GAP) as f64 / pitch_x as f64).round() as i32;
    let clamped_col = col.clamp(0, (cols - cs.max(1)).max(0));
    let (px, py, _, _) = grid_cell_to_pixel_rect(clamped_col, row, cs.max(1), 1, screen_w, cols);
    (px, py)
}

pub fn rects_overlap(
    ax: i32,
    ay: i32,
    aw: i32,
    ah: i32,
    bx: i32,
    by: i32,
    bw: i32,
    bh: i32,
    gap: i32,
) -> bool {
    ax < bx + bw + gap && ax + aw + gap > bx && ay < by + bh + gap && ay + ah + gap > by
}

/// Resolves a valid, grid-cell-aligned, non-overlapping home screen position for a widget from pixel coordinates.
pub fn resolve_widget_placement(
    existing: &[WidgetRecord],
    desired_x: i32,
    desired_y: i32,
    width: i32,
    height: i32,
    screen_w: i32,
    _screen_h: i32,
    ignore_id: Option<&str>,
) -> (i32, i32) {
    let cols = compute_grid_columns(screen_w);
    let pitch_x = GRID_CELL_WIDTH + GRID_H_GAP;
    let pitch_y = GRID_CELL_HEIGHT + GRID_V_GAP;
    let cs = ((width + GRID_H_GAP) as f64 / pitch_x as f64)
        .round()
        .max(1.0) as i32;
    let rs = ((height + GRID_V_GAP) as f64 / pitch_y as f64)
        .round()
        .max(1.0) as i32;
    let (desired_col, desired_row) = pixel_pos_to_grid_cell(desired_x, desired_y, screen_w, cols);
    let (col, row) = resolve_widget_grid_placement(
        existing,
        desired_col,
        desired_row,
        cs,
        rs,
        cols,
        ignore_id,
    );
    let (px, py, _, _) = grid_cell_to_pixel_rect(col, row, cs, rs, screen_w, cols);
    (px, py)
}

pub fn find_initial_widget_position(
    existing: &[WidgetRecord],
    width: i32,
    height: i32,
    screen_w: i32,
    _screen_h: i32,
) -> (i32, i32) {
    let cols = compute_grid_columns(screen_w);
    let pitch_x = GRID_CELL_WIDTH + GRID_H_GAP;
    let pitch_y = GRID_CELL_HEIGHT + GRID_V_GAP;
    let cs = ((width + GRID_H_GAP) as f64 / pitch_x as f64)
        .round()
        .max(1.0) as i32;
    let rs = ((height + GRID_V_GAP) as f64 / pitch_y as f64)
        .round()
        .max(1.0) as i32;
    let (col, row) = find_initial_widget_grid_position(existing, 0, cs, rs, cols);
    let (px, py, _, _) = grid_cell_to_pixel_rect(col, row, cs, rs, screen_w, cols);
    (px, py)
}

// ---------------------------------------------------------------------------
// 4. Local System Clock & Date Formatting
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FormattedClock {
    pub time_text: String,
    pub period_text: String, // "", "AM", or "PM"
    pub date_text: String,
    pub weekday_text: String,
}

const WEEKDAYS_FULL: [&str; 7] = [
    "Sunday",
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
];

const MONTHS_FULL: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

const MONTHS_SHORT: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

pub fn format_clock_and_date(cfg: &ClockWidgetConfig) -> FormattedClock {
    let st = unsafe { GetLocalTime() };
    format_system_time(
        cfg,
        st.wYear,
        st.wMonth,
        st.wDayOfWeek,
        st.wDay,
        st.wHour,
        st.wMinute,
        st.wSecond,
    )
}

pub fn format_system_time(
    cfg: &ClockWidgetConfig,
    year: u16,
    month: u16,
    day_of_week: u16,
    day: u16,
    hour: u16,
    minute: u16,
    second: u16,
) -> FormattedClock {
    let (time_text, period_text) = if cfg.use_24h {
        let t = if cfg.show_seconds {
            format!("{hour:02}:{minute:02}:{second:02}")
        } else {
            format!("{hour:02}:{minute:02}")
        };
        (t, String::new())
    } else {
        let period = if hour >= 12 { "PM" } else { "AM" };
        let h12 = match hour % 12 {
            0 => 12,
            h => h,
        };
        let t = if cfg.show_seconds {
            format!("{h12}:{minute:02}:{second:02}")
        } else {
            format!("{h12}:{minute:02}")
        };
        (t, period.to_string())
    };

    let weekday_idx = (day_of_week as usize).min(6);
    let month_idx = (month.saturating_sub(1) as usize).min(11);
    let weekday_text = if cfg.show_weekday {
        WEEKDAYS_FULL[weekday_idx].to_string()
    } else {
        String::new()
    };

    let date_text = match cfg.date_format.as_str() {
        "iso" => format!("{year:04}-{month:02}-{day:02}"),
        "short" => format!("{} {}, {}", MONTHS_SHORT[month_idx], day, year),
        _ => format!("{} {}, {}", MONTHS_FULL[month_idx], day, year),
    };

    FormattedClock {
        time_text,
        period_text,
        date_text,
        weekday_text,
    }
}

// ---------------------------------------------------------------------------
// 5. Native Windows Image File Picker & Cached Image Decoding
// ---------------------------------------------------------------------------

/// Opens the native Windows `IFileOpenDialog` allowing the user to pick one or more
/// image files (`PNG`, `JPG`, `JPEG`, `WebP`, `BMP`, `GIF`).
pub fn pick_image_files() -> Vec<PathBuf> {
    let _com = ComGuard::init();
    unsafe {
        let Ok(dialog) = CoCreateInstance::<_, IFileOpenDialog>(&FileOpenDialog, None, CLSCTX_INPROC_SERVER) else {
            return Vec::new();
        };

        let filters = [
            COMDLG_FILTERSPEC {
                pszName: w!("Image Files (*.png;*.jpg;*.jpeg;*.webp;*.bmp;*.gif)"),
                pszSpec: w!("*.png;*.jpg;*.jpeg;*.webp;*.bmp;*.gif"),
            },
            COMDLG_FILTERSPEC {
                pszName: w!("All Files (*.*)"),
                pszSpec: w!("*.*"),
            },
        ];
        let _ = dialog.SetFileTypes(&filters);
        let _ = dialog.SetTitle(w!("Select Image for Widget"));
        if let Ok(opts) = dialog.GetOptions() {
            let _ = dialog.SetOptions(
                opts | FOS_FILEMUSTEXIST | FOS_PATHMUSTEXIST | FOS_ALLOWMULTISELECT,
            );
        }

        if dialog.Show(None).is_err() {
            return Vec::new();
        }

        let mut out = Vec::new();
        if let Ok(results) = dialog.GetResults() {
            let count = results.GetCount().unwrap_or(0);
            for i in 0..count {
                if let Ok(item) = results.GetItemAt(i) {
                    if let Ok(p) = display_name(&item, SIGDN_FILESYSPATH) {
                        out.push(PathBuf::from(p));
                    }
                }
            }
        } else if let Ok(item) = dialog.GetResult() {
            if let Ok(p) = display_name(&item, SIGDN_FILESYSPATH) {
                out.push(PathBuf::from(p));
            }
        }
        out
    }
}

/// Computes a deterministic cache key for a user image path + file modification time.
pub fn widget_image_cache_key(path: &Path) -> Option<String> {
    let meta = std::fs::metadata(path).ok()?;
    let len = meta.len();
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0);

    let mut h: u64 = 0xcbf29ce484222325;
    for b in path
        .to_string_lossy()
        .as_bytes()
        .iter()
        .chain(len.to_le_bytes().iter())
        .chain(mtime.to_le_bytes().iter())
    {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    Some(format!("wimg2-{h:016x}.png"))
}

fn widget_image_cache_dir() -> Option<PathBuf> {
    let dir = crate::cache::cache_dir()?.join("widgets");
    let _ = std::fs::create_dir_all(&dir);
    Some(dir)
}

/// Decodes a PNG file into straight-alpha 8-bit RGBA while strictly preserving
/// transparent and semi-transparent alpha values across all PNG color types
/// (RGBA, RGB, Palette + tRNS, Grayscale + Alpha, Grayscale, 16-bit, and sub-8-bit).
pub fn decode_png_preserving_alpha(path: &Path) -> Option<IconData> {
    let file = std::fs::File::open(path).ok()?;
    let mut decoder = png::Decoder::new(std::io::BufReader::new(file));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().ok()?;
    let mut buf = vec![0u8; reader.output_buffer_size()?];
    let info = reader.next_frame(&mut buf).ok()?;
    if info.bit_depth != png::BitDepth::Eight {
        return None;
    }
    buf.truncate(info.buffer_size());

    let pixel_count = (info.width as usize) * (info.height as usize);
    let rgba = match info.color_type {
        png::ColorType::Rgba => {
            if buf.len() < pixel_count * 4 {
                return None;
            }
            buf
        }
        png::ColorType::Rgb => {
            if buf.len() < pixel_count * 3 {
                return None;
            }
            let mut out = Vec::with_capacity(pixel_count * 4);
            for chunk in buf.chunks_exact(3) {
                out.extend_from_slice(&[chunk[0], chunk[1], chunk[2], 255]);
            }
            out
        }
        png::ColorType::GrayscaleAlpha => {
            if buf.len() < pixel_count * 2 {
                return None;
            }
            let mut out = Vec::with_capacity(pixel_count * 4);
            for chunk in buf.chunks_exact(2) {
                let g = chunk[0];
                let a = chunk[1];
                out.extend_from_slice(&[g, g, g, a]);
            }
            out
        }
        png::ColorType::Grayscale => {
            if buf.len() < pixel_count {
                return None;
            }
            let mut out = Vec::with_capacity(pixel_count * 4);
            for &g in &buf[..pixel_count] {
                out.extend_from_slice(&[g, g, g, 255]);
            }
            out
        }
        png::ColorType::Indexed => return None,
    };

    Some(IconData {
        width: info.width,
        height: info.height,
        rgba,
    })
}

/// Loads, downsamples (to at most 720x720), and caches an image from `path`,
/// preserving full alpha transparency.
/// Returns `None` if the file does not exist or cannot be decoded.
pub fn load_widget_image_data(path: &Path) -> Option<IconData> {
    if !path.exists() || !path.is_file() {
        return None;
    }

    let cache_key = widget_image_cache_key(path)?;
    if let Some(cache_dir) = widget_image_cache_dir() {
        let cached_file = cache_dir.join(&cache_key);
        if cached_file.exists() {
            if let Some(data) = decode_png_preserving_alpha(&cached_file) {
                return Some(data);
            }
        }
    }

    // 1. Try direct lossless-alpha PNG decoding if `.png` (or if file header is PNG)
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();

    let decoded = if ext == "png" {
        decode_png_preserving_alpha(path)
            .map(|d| downsample_rgba(d, MAX_WIDGET_IMAGE_PX as u32))
            .or_else(|| decode_via_shell_image_factory(path))
    } else if ext == "bmp" {
        decode_bmp_file(path)
            .map(|d| downsample_rgba(d, MAX_WIDGET_IMAGE_PX as u32))
            .or_else(|| decode_via_shell_image_factory(path))
    } else {
        decode_png_preserving_alpha(path)
            .map(|d| downsample_rgba(d, MAX_WIDGET_IMAGE_PX as u32))
            .or_else(|| decode_via_shell_image_factory(path))
    }?;

    // Save downsampled RGBA to widget thumbnail cache on disk
    if let Some(cache_dir) = widget_image_cache_dir() {
        let cached_file = cache_dir.join(&cache_key);
        let _ = crate::cache::write_png(&cached_file, &decoded);
    }

    Some(decoded)
}

fn downsample_rgba(data: IconData, max_dim: u32) -> IconData {
    if data.width <= max_dim && data.height <= max_dim {
        return data;
    }
    let scale = (max_dim as f64 / data.width.max(data.height) as f64).min(1.0);
    let dst_w = ((data.width as f64 * scale).round() as u32).max(1);
    let dst_h = ((data.height as f64 * scale).round() as u32).max(1);
    let mut out = vec![0u8; (dst_w * dst_h * 4) as usize];

    for y in 0..dst_h {
        let src_y = ((y as u64 * data.height as u64) / dst_h as u64).min((data.height - 1) as u64) as u32;
        for x in 0..dst_w {
            let src_x = ((x as u64 * data.width as u64) / dst_w as u64).min((data.width - 1) as u64) as u32;
            let src_idx = ((src_y * data.width + src_x) * 4) as usize;
            let dst_idx = ((y * dst_w + x) * 4) as usize;
            out[dst_idx..dst_idx + 4].copy_from_slice(&data.rgba[src_idx..src_idx + 4]);
        }
    }

    IconData {
        width: dst_w,
        height: dst_h,
        rgba: out,
    }
}

fn decode_bmp_file(path: &Path) -> Option<IconData> {
    let bytes = std::fs::read(path).ok()?;
    if bytes.len() < 54 || &bytes[0..2] != b"BM" {
        return None;
    }
    let data_offset = u32::from_le_bytes(bytes[10..14].try_into().ok()?) as usize;
    let width = i32::from_le_bytes(bytes[18..22].try_into().ok()?);
    let height = i32::from_le_bytes(bytes[22..26].try_into().ok()?);
    let bpp = u16::from_le_bytes(bytes[28..30].try_into().ok()?);
    let compression = u32::from_le_bytes(bytes[30..34].try_into().ok()?);
    if width <= 0 || height == 0 || (bpp != 24 && bpp != 32) || compression != 0 {
        return None;
    }
    let w = width as usize;
    let h = height.unsigned_abs() as usize;
    let top_down = height < 0;
    let bytes_per_pixel = (bpp / 8) as usize;
    let row_stride = (w * bytes_per_pixel + 3) & !3;
    if data_offset + row_stride * h > bytes.len() {
        return None;
    }

    let mut has_any_alpha = false;
    if bytes_per_pixel == 4 {
        'outer: for row in 0..h {
            let row_start = data_offset + row * row_stride;
            for col in 0..w {
                if bytes[row_start + col * 4 + 3] != 0 {
                    has_any_alpha = true;
                    break 'outer;
                }
            }
        }
    }

    let mut rgba = vec![0u8; w * h * 4];
    for row in 0..h {
        let src_row = if top_down { row } else { h - 1 - row };
        let row_start = data_offset + src_row * row_stride;
        for col in 0..w {
            let p = row_start + col * bytes_per_pixel;
            let b = bytes[p];
            let g = bytes[p + 1];
            let r = bytes[p + 2];
            let a = if bytes_per_pixel == 4 && has_any_alpha {
                bytes[p + 3]
            } else {
                255
            };
            let dst = (row * w + col) * 4;
            rgba[dst] = r;
            rgba[dst + 1] = g;
            rgba[dst + 2] = b;
            rgba[dst + 3] = a;
        }
    }

    Some(IconData {
        width: w as u32,
        height: h as u32,
        rgba,
    })
}

fn decode_via_shell_image_factory(path: &Path) -> Option<IconData> {
    let _com = ComGuard::init();
    unsafe {
        let abs = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        let clean_str = abs
            .to_string_lossy()
            .strip_prefix(r"\\?\")
            .unwrap_or(&abs.to_string_lossy())
            .to_string();
        let wide = HSTRING::from(clean_str);
        let item: IShellItem = SHCreateItemFromParsingName(PCWSTR(wide.as_ptr()), None).ok()?;
        let factory: IShellItemImageFactory = item.cast().ok()?;
        let hbm = factory
            .GetImage(
                SIZE {
                    cx: MAX_WIDGET_IMAGE_PX,
                    cy: MAX_WIDGET_IMAGE_PX,
                },
                SIIGBF_RESIZETOFIT,
            )
            .ok()?;
        let result = hbitmap_to_rgba_image(hbm);
        let _ = DeleteObject(HGDIOBJ(hbm.0));
        if result.is_none() {
            log!("widget_image: failed to extract bitmap for {}", path.display());
        }
        result
    }
}

unsafe fn hbitmap_to_rgba_image(hbm: HBITMAP) -> Option<IconData> {
    unsafe {
        let mut bm = BITMAP::default();
        if GetObjectW(
            HGDIOBJ(hbm.0),
            std::mem::size_of::<BITMAP>() as i32,
            Some(&mut bm as *mut _ as *mut _),
        ) == 0
        {
            return None;
        }
        let (w, h) = (bm.bmWidth, bm.bmHeight.abs());
        if w <= 0 || h <= 0 {
            return None;
        }
        let mut bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut px = vec![0u8; (w * h * 4) as usize];
        let dc = CreateCompatibleDC(None);
        let lines = GetDIBits(
            dc,
            hbm,
            0,
            h as u32,
            Some(px.as_mut_ptr() as *mut _),
            &mut bmi,
            DIB_RGB_COLORS,
        );
        let _ = DeleteDC(dc);
        if lines == 0 {
            return None;
        }
        let has_alpha = px.chunks_exact(4).any(|p| p[3] != 0);
        for p in px.chunks_exact_mut(4) {
            let (b, g, r) = (p[0], p[1], p[2]);
            let a = if has_alpha { p[3] } else { 255 };
            p[0] = r;
            p[1] = g;
            p[2] = b;
            p[3] = a;
        }
        Some(IconData {
            width: w as u32,
            height: h as u32,
            rgba: px,
        })
    }
}
