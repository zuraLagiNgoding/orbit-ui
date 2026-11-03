//! Modular Native Desktop Widget System.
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
    pub default_width: i32,
    pub default_height: i32,
    pub min_width: i32,
    pub min_height: i32,
    pub max_width: i32,
    pub max_height: i32,
}

pub const WIDGET_REGISTRY: &[WidgetCatalogEntry] = &[
    WidgetCatalogEntry {
        widget_type: WidgetType::Clock,
        type_id: "clock",
        display_name: "Clock & Date",
        description: "Local time, 12h/24h format, optional seconds, and customizable date.",
        default_width: 288,
        default_height: 168,
        min_width: 216,
        min_height: 144,
        max_width: 528,
        max_height: 336,
    },
    WidgetCatalogEntry {
        widget_type: WidgetType::StickyNotes,
        type_id: "sticky_notes",
        display_name: "Sticky Notes",
        description: "Multi-note pad with colors, bullet lists, checklists, and autosave.",
        default_width: 312,
        default_height: 288,
        min_width: 240,
        min_height: 216,
        max_width: 600,
        max_height: 552,
    },
    WidgetCatalogEntry {
        widget_type: WidgetType::TodoList,
        type_id: "todo_list",
        display_name: "To-do List",
        description: "Task manager with priorities, due dates, reordering, and completion.",
        default_width: 336,
        default_height: 312,
        min_width: 264,
        min_height: 240,
        max_width: 600,
        max_height: 576,
    },
    WidgetCatalogEntry {
        widget_type: WidgetType::Image,
        type_id: "image",
        display_name: "Image",
        description: "Photo frame with Cover/Contain/Stretch modes and optional slideshow.",
        default_width: 288,
        default_height: 240,
        min_width: 192,
        min_height: 168,
        max_width: 648,
        max_height: 552,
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
    pub x: i32,
    pub y: i32,
    pub width: i32,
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
    pub fn new(widget_type: WidgetType, workspace_id: &str, x: i32, y: i32) -> Self {
        let entry = registry_entry(widget_type);
        let id = generate_widget_entity_id("widget", entry.type_id);
        let mut record = Self {
            id,
            widget_type,
            workspace_id: workspace_id.to_string(),
            x,
            y,
            width: entry.default_width,
            height: entry.default_height,
            visible: true,
            image_config: ImageWidgetConfig::default(),
            sticky_config: StickyNotesWidgetConfig::default(),
            clock_config: ClockWidgetConfig::default(),
            todo_config: TodoListWidgetConfig::default(),
        };
        record.normalize();
        record
    }

    pub fn normalize(&mut self) {
        let (w, h) = clamp_widget_size(self.widget_type, self.width, self.height);
        self.width = w;
        self.height = h;
        self.x = snap_to_grid(self.x.max(WIDGET_MIN_MARGIN_X));
        self.y = snap_to_grid(self.y.max(WIDGET_MIN_MARGIN_TOP));
        self.image_config.normalize();
        self.sticky_config.normalize();
        self.clock_config.normalize();
        self.todo_config.normalize();
    }
}

// ---------------------------------------------------------------------------
// 3. Layout Grid Snapping, Bounds Clamping & Overlap Prevention
// ---------------------------------------------------------------------------

pub fn snap_to_grid(val: i32) -> i32 {
    let half = WIDGET_GRID_SNAP / 2;
    if val >= 0 {
        ((val + half) / WIDGET_GRID_SNAP) * WIDGET_GRID_SNAP
    } else {
        ((val - half) / WIDGET_GRID_SNAP) * WIDGET_GRID_SNAP
    }
}

pub fn clamp_widget_size(widget_type: WidgetType, width: i32, height: i32) -> (i32, i32) {
    let entry = registry_entry(widget_type);
    let snapped_w = snap_to_grid(width).clamp(entry.min_width, entry.max_width);
    let snapped_h = snap_to_grid(height).clamp(entry.min_height, entry.max_height);
    (snapped_w, snapped_h)
}

pub fn clamp_widget_position(
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    screen_w: i32,
    screen_h: i32,
) -> (i32, i32) {
    let safe_w = screen_w.max(width + WIDGET_MIN_MARGIN_X * 2);
    let safe_h = screen_h.max(height + WIDGET_MIN_MARGIN_TOP + WIDGET_MIN_MARGIN_BOTTOM);
    let max_x = (safe_w - WIDGET_MIN_MARGIN_X - width).max(WIDGET_MIN_MARGIN_X);
    let max_y = (safe_h - WIDGET_MIN_MARGIN_BOTTOM - height).max(WIDGET_MIN_MARGIN_TOP);
    let sx = snap_to_grid(x).clamp(WIDGET_MIN_MARGIN_X, max_x);
    let sy = snap_to_grid(y).clamp(WIDGET_MIN_MARGIN_TOP, max_y);
    (sx, sy)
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

fn overlaps_any(
    existing: &[WidgetRecord],
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    ignore_id: Option<&str>,
) -> bool {
    existing.iter().any(|other| {
        if !other.visible || ignore_id == Some(other.id.as_str()) {
            return false;
        }
        rects_overlap(x, y, w, h, other.x, other.y, other.width, other.height, 12)
    })
}

/// Resolves a valid, snapped, non-overlapping home screen position for a widget.
pub fn resolve_widget_placement(
    existing: &[WidgetRecord],
    desired_x: i32,
    desired_y: i32,
    width: i32,
    height: i32,
    screen_w: i32,
    screen_h: i32,
    ignore_id: Option<&str>,
) -> (i32, i32) {
    let (cx, cy) = clamp_widget_position(desired_x, desired_y, width, height, screen_w, screen_h);
    if !overlaps_any(existing, cx, cy, width, height, ignore_id) {
        return (cx, cy);
    }

    // Search outward in 24px grid steps for the closest non-overlapping slot within screen bounds
    let mut best_pos = (cx, cy);
    let mut best_dist_sq = i64::MAX;

    let safe_w = screen_w.max(800);
    let safe_h = screen_h.max(600);
    let max_x = (safe_w - WIDGET_MIN_MARGIN_X - width).max(WIDGET_MIN_MARGIN_X);
    let max_y = (safe_h - WIDGET_MIN_MARGIN_BOTTOM - height).max(WIDGET_MIN_MARGIN_TOP);

    let mut gy = WIDGET_MIN_MARGIN_TOP;
    while gy <= max_y {
        let mut gx = WIDGET_MIN_MARGIN_X;
        while gx <= max_x {
            if !overlaps_any(existing, gx, gy, width, height, ignore_id) {
                let dx = (gx - cx) as i64;
                let dy = (gy - cy) as i64;
                let d2 = dx * dx + dy * dy;
                if d2 < best_dist_sq {
                    best_dist_sq = d2;
                    best_pos = (gx, gy);
                }
            }
            gx += WIDGET_GRID_SNAP;
        }
        gy += WIDGET_GRID_SNAP;
    }

    best_pos
}

/// Finds a sensible initial home-screen position for a newly added widget (preferring top-right / right side
/// so default left-aligned app icons aren't covered unless necessary).
pub fn find_initial_widget_position(
    existing: &[WidgetRecord],
    width: i32,
    height: i32,
    screen_w: i32,
    screen_h: i32,
) -> (i32, i32) {
    let safe_w = screen_w.max(1024);
    let safe_h = screen_h.max(720);
    let preferred_x = snap_to_grid((safe_w - width - 96).max(WIDGET_MIN_MARGIN_X));
    let preferred_y = snap_to_grid(96);
    resolve_widget_placement(
        existing,
        preferred_x,
        preferred_y,
        width,
        height,
        safe_w,
        safe_h,
        None,
    )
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
    Some(format!("wimg-{h:016x}.png"))
}

fn widget_image_cache_dir() -> Option<PathBuf> {
    let dir = crate::cache::cache_dir()?.join("widgets");
    let _ = std::fs::create_dir_all(&dir);
    Some(dir)
}

/// Loads, downsamples (to at most 720x720), and caches an image from `path`.
/// Returns `None` if the file does not exist or cannot be decoded.
pub fn load_widget_image_data(path: &Path) -> Option<IconData> {
    if !path.exists() || !path.is_file() {
        return None;
    }

    let cache_key = widget_image_cache_key(path)?;
    if let Some(cache_dir) = widget_image_cache_dir() {
        let cached_file = cache_dir.join(&cache_key);
        if cached_file.exists() {
            if let Some(data) = crate::cache::read_png(&cached_file) {
                return Some(data);
            }
        }
    }

    // 1. Try direct PNG decoding if `.png`
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();

    let decoded = if ext == "png" {
        crate::cache::read_png(&path.to_path_buf())
            .map(|d| downsample_rgba(d, MAX_WIDGET_IMAGE_PX as u32))
            .or_else(|| decode_via_shell_image_factory(path))
    } else if ext == "bmp" {
        decode_bmp_file(path)
            .map(|d| downsample_rgba(d, MAX_WIDGET_IMAGE_PX as u32))
            .or_else(|| decode_via_shell_image_factory(path))
    } else {
        decode_via_shell_image_factory(path)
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

    let mut rgba = vec![0u8; w * h * 4];
    for row in 0..h {
        let src_row = if top_down { row } else { h - 1 - row };
        let row_start = data_offset + src_row * row_stride;
        for col in 0..w {
            let p = row_start + col * bytes_per_pixel;
            let b = bytes[p];
            let g = bytes[p + 1];
            let r = bytes[p + 2];
            let a = if bytes_per_pixel == 4 { bytes[p + 3] } else { 255 };
            let dst = (row * w + col) * 4;
            rgba[dst] = r;
            rgba[dst + 1] = g;
            rgba[dst + 2] = b;
            rgba[dst + 3] = if a == 0 && bytes_per_pixel == 4 { 255 } else { a };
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
