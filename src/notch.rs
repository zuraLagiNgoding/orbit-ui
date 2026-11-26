//! Shared Activity & Event Priority Manager for Orbit Dynamic Notch.
//!
//! Coordinates events from:
//! 1. Quick Information (Clock, Battery, Timer, Alarm)
//! 2. AI Agent Activity & Usage Monitor (reuses `crate::ai_monitor`)
//! 3. Music Activity & Lyrics (reuses `crate::music` + `crate::notch_lyrics`)
//! 4. Screenshot Activity (`crate::notch_screenshot`)
//!
//! Enforces strict priority ordering so lower-priority activity never interrupts
//! or replaces an unresolved higher-priority event (active alarm or AI attention).

use std::time::{Duration, Instant};

use crate::ai_monitor::{self, AgentStatus};
use crate::config::NotchConfig;
use crate::music::MediaTrackInfo;
use crate::notch_quick::QuickInfoEngine;
use crate::notch_screenshot;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum NotchPriority {
    QuickInfo = 1,
    Music = 2,
    Screenshot = 3,
    SystemAlert = 4,
    AiAttention = 5,
    Alarm = 6,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotchTab {
    Home,
    Screenshot,
    Music,
    Ai,
    Quick,
    System,
}

impl NotchTab {
    pub fn as_str(self) -> &'static str {
        match self {
            NotchTab::Home => "home",
            NotchTab::Screenshot => "screenshot",
            NotchTab::Music => "music",
            NotchTab::Ai => "ai",
            NotchTab::Quick => "quick",
            NotchTab::System => "system",
        }
    }

    pub fn from_str(s: &str) -> Self {
        match s {
            "library" | "screenshot" => NotchTab::Screenshot,
            "music" => NotchTab::Music,
            "ai" => NotchTab::Ai,
            "quick" | "alarm" => NotchTab::Quick,
            "system" => NotchTab::System,
            _ => NotchTab::Home,
        }
    }

    pub fn to_index(self) -> i32 {
        match self {
            NotchTab::Home => 0,
            NotchTab::Screenshot => 1,
            NotchTab::Music => 2,
            NotchTab::Ai => 3,
            NotchTab::Quick => 4,
            NotchTab::System => 5,
        }
    }

    pub fn from_index(idx: i32) -> Self {
        match idx.clamp(0, 5) {
            1 => NotchTab::Screenshot,
            2 => NotchTab::Music,
            3 => NotchTab::Ai,
            4 => NotchTab::Quick,
            5 => NotchTab::System,
            _ => NotchTab::Home,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotchVisualMode {
    Hidden,
    Compact,
    Expanded,
    Activity,
    Attention,
}

pub struct NotchController {
    pub quick: QuickInfoEngine,
    pub hidden: bool,
    pub hovered: bool,
    pub cursor_over_notch: bool,
    pub pinned_open: bool,
    pub active_tab: NotchTab,
    pub show_lyrics: bool,
    pub compact_vol_open: bool,
    pub compact_shot_menu_open: bool,
    pub track_toast_until: Option<Instant>,
    pub greeting_until: Option<Instant>,
    pub hover_left_at: Option<Instant>,
    pub suppress_hover_until_leave: bool,
    pub force_collapsed_until: Option<Instant>,
    last_swipe_at: Option<Instant>,

    // Transient activity auto-expand deadline (e.g. screenshot preview / track change)
    pub transient_until: Option<Instant>,
    pub transient_priority: NotchPriority,

    // Deduplication trackers so we only trigger activity expansion on genuine changes
    last_track_sig: String,
    last_screenshot_id: u64,
    last_attention_sig: String,
    acknowledged_attention_sig: String,
}

impl Default for NotchController {
    fn default() -> Self {
        Self {
            quick: QuickInfoEngine::default(),
            hidden: false,
            hovered: false,
            cursor_over_notch: false,
            pinned_open: false,
            active_tab: NotchTab::Home,
            show_lyrics: false,
            compact_vol_open: false,
            compact_shot_menu_open: false,
            track_toast_until: None,
            greeting_until: Some(Instant::now() + Duration::from_millis(4000)),
            hover_left_at: None,
            suppress_hover_until_leave: false,
            force_collapsed_until: None,
            last_swipe_at: None,
            transient_until: None,
            transient_priority: NotchPriority::QuickInfo,
            last_track_sig: String::new(),
            last_screenshot_id: 0,
            last_attention_sig: String::new(),
            acknowledged_attention_sig: String::new(),
        }
    }
}

impl NotchController {
    /// Selects a tab explicitly (pins the notch open on that tab).
    /// Preserves `show_lyrics` state when switching pages.
    pub fn select_tab(&mut self, tab: NotchTab) {
        self.active_tab = tab;
        self.pinned_open = true;
        self.compact_vol_open = false;
        self.compact_shot_menu_open = false;
        self.track_toast_until = None;
        self.greeting_until = None;
        self.suppress_hover_until_leave = false;
        self.force_collapsed_until = None;
    }

    /// Slides to the next (+1) or previous (-1) page.
    /// Applies a short cooldown for touchpad horizontal scroll gestures so one
    /// swipe advances cleanly by a single page.
    pub fn step_tab(&mut self, delta: i32, from_scroll: bool) {
        if delta == 0 {
            return;
        }
        let now = Instant::now();
        if from_scroll {
            if let Some(prev) = self.last_swipe_at {
                if now.duration_since(prev) < Duration::from_millis(280) {
                    return;
                }
            }
        }
        self.last_swipe_at = Some(now);
        let cur = self.active_tab.to_index();
        let next = (cur + delta).clamp(0, 5);
        if next != cur {
            self.select_tab(NotchTab::from_index(next));
        }
    }

    pub fn set_hovered(&mut self, hovered: bool) {
        if hovered {
            if self.suppress_hover_until_leave {
                return;
            }
            if let Some(until) = self.force_collapsed_until {
                if Instant::now() < until {
                    return;
                }
                self.force_collapsed_until = None;
            }
            self.hovered = true;
            self.hover_left_at = None;
        } else {
            self.suppress_hover_until_leave = false;
            if self.hovered {
                self.hovered = false;
                self.hover_left_at = Some(Instant::now());
            }
        }
    }

    /// Reconciles Win32 OS cursor position with Slint hover state so non-activating
    /// overlay windows reliably detect hover (even over child TouchAreas) and never get stuck.
    pub fn sync_cursor_presence(&mut self, cursor_inside: bool) {
        self.cursor_over_notch = cursor_inside;
        if cursor_inside {
            if !self.suppress_hover_until_leave {
                self.hovered = true;
                self.hover_left_at = None;
            }
        } else {
            self.suppress_hover_until_leave = false;
            self.compact_shot_menu_open = false;
            if self.hovered {
                self.hovered = false;
                self.hover_left_at = Some(Instant::now());
            }
        }
    }

    pub fn toggle_pinned(&mut self) {
        if self.pinned_open {
            self.collapse();
        } else {
            self.active_tab = NotchTab::Home;
            self.pinned_open = true;
            self.suppress_hover_until_leave = false;
            self.force_collapsed_until = None;
        }
    }

    pub fn collapse(&mut self) {
        self.pinned_open = false;
        self.hovered = false;
        self.compact_vol_open = false;
        self.compact_shot_menu_open = false;
        self.transient_until = None;
        self.hover_left_at = None;
        self.suppress_hover_until_leave = true;
        self.force_collapsed_until = Some(Instant::now() + Duration::from_millis(650));
        // Acknowledge any active AI attention so clicking × or swiping up always collapses cleanly
        if !self.last_attention_sig.is_empty() {
            self.acknowledged_attention_sig = self.last_attention_sig.clone();
        }
    }

    /// Handles intentional vertical swipe gestures:
    /// - `dir < 0` (Swipe Up): Expanded -> Compact; Compact -> Hidden.
    /// - `dir > 0` (Swipe Down): Hidden -> Compact; Compact -> Expanded.
    pub fn swipe_vertical(&mut self, dir: i32, currently_expanded: bool) {
        if dir < 0 {
            if currently_expanded {
                self.collapse();
            } else {
                // Compact -> Swipe Up: Hide the Dynamic Notch
                self.hidden = true;
                self.pinned_open = false;
                self.hovered = false;
                self.transient_until = None;
                self.hover_left_at = None;
                self.suppress_hover_until_leave = true;
                self.force_collapsed_until = Some(Instant::now() + Duration::from_millis(600));
            }
        } else if dir > 0 {
            self.compact_vol_open = false;
            self.compact_shot_menu_open = false;
            self.track_toast_until = None;
            self.greeting_until = None;
            if self.hidden {
                self.reveal_from_hidden();
            } else if !currently_expanded {
                // Compact -> Swipe Down: Expand the Dynamic Notch (always start on Home)
                self.active_tab = NotchTab::Home;
                self.hidden = false;
                self.pinned_open = true;
                self.suppress_hover_until_leave = false;
                self.force_collapsed_until = None;
            }
        }
    }

    /// Reveals the Dynamic Notch back into Compact state from Hidden state
    /// (e.g. when the cursor touches or swipes down from the top-center edge).
    pub fn reveal_from_hidden(&mut self) {
        if !self.hidden {
            return;
        }
        if let Some(until) = self.force_collapsed_until {
            if Instant::now() < until {
                return;
            }
        }
        self.hidden = false;
        self.pinned_open = false;
        self.hovered = false;
        self.suppress_hover_until_leave = true;
        self.force_collapsed_until = Some(Instant::now() + Duration::from_millis(350));
    }

    /// Evaluates all modules and computes the highest active priority & visual state.
    /// Returns `(visual_mode, config_dirty)`.
    pub fn update(&mut self, cfg: &mut NotchConfig, track: &MediaTrackInfo) -> (NotchVisualMode, bool) {
        let now = Instant::now();
        let config_dirty = self.quick.tick(cfg);

        // 1. Check highest-priority unresolved events
        let has_ringing_alarm = self.quick.ringing.is_some();

        // Check AI attention requests from shared `ai_monitor` service
        let (ai_attention_sig, ai_attention_count) = {
            let svc = ai_monitor::get_service();
            let guard = svc.lock().unwrap();
            let mut attn_ids: Vec<&str> = guard
                .sessions
                .values()
                .filter(|s| s.needs_attention && s.status != AgentStatus::Completed)
                .map(|s| s.id.as_str())
                .collect();
            attn_ids.sort_unstable();
            let count = attn_ids.len();
            (attn_ids.join(","), count)
        };

        let unresolved_ai_attention =
            ai_attention_count > 0 && ai_attention_sig != self.acknowledged_attention_sig;

        if ai_attention_sig != self.last_attention_sig {
            self.last_attention_sig = ai_attention_sig.clone();
            if ai_attention_count == 0 {
                self.acknowledged_attention_sig.clear();
            } else if !has_ringing_alarm {
                // New AI attention request: switch to AI tab and expand!
                self.active_tab = NotchTab::Ai;
            }
        }

        if has_ringing_alarm {
            self.hidden = false;
            self.active_tab = NotchTab::Quick;
            return (NotchVisualMode::Attention, config_dirty);
        }

        if unresolved_ai_attention {
            self.hidden = false;
            if !self.pinned_open {
                self.active_tab = NotchTab::Ai;
            }
            return (NotchVisualMode::Attention, config_dirty);
        }

        // 2. Check Screenshot activity (Priority 3)
        if let Some(shot) = notch_screenshot::latest_result() {
            if shot.id != self.last_screenshot_id && shot.id > 0 {
                self.last_screenshot_id = shot.id;
                self.trigger_transient(NotchPriority::Screenshot, NotchTab::Screenshot, Duration::from_secs(6));
            }
        }

        // 3. Check Music track change activity — show compact "Now Playing" banner
        //    instead of expanding the full notch!
        let track_sig = if track.has_media {
            format!("{}|{}|{}", track.title, track.artist, track.source_app)
        } else {
            String::new()
        };
        if track_sig != self.last_track_sig {
            let was_empty = self.last_track_sig.is_empty();
            self.last_track_sig = track_sig.clone();
            if !track_sig.is_empty() && !was_empty && !self.pinned_open && !self.hidden {
                self.track_toast_until = Some(now + Duration::from_millis(3500));
            }
        }

        // Expire compact "Now Playing" toast if elapsed (pause expiry while hovered so user can click Prev/Next!)
        if let Some(until) = self.track_toast_until {
            if !track.has_media {
                self.track_toast_until = None;
            } else if self.cursor_over_notch {
                let min_keep = now + Duration::from_millis(850);
                if until < min_keep {
                    self.track_toast_until = Some(min_keep);
                }
            } else if now >= until {
                self.track_toast_until = None;
            }
        }

        // Expire startup greeting banner after 4s
        if let Some(until) = self.greeting_until {
            if now >= until || self.pinned_open || self.hidden {
                self.greeting_until = None;
            }
        }

        // Expire transient activity window if elapsed
        if let Some(until) = self.transient_until {
            if now >= until {
                self.transient_until = None;
                self.transient_priority = NotchPriority::QuickInfo;
            }
        }

        if self.hidden {
            return (NotchVisualMode::Hidden, config_dirty);
        }

        // Honor explicit user collapse grace window so cursor resting over × doesn't immediately re-open
        if let Some(until) = self.force_collapsed_until {
            if now < until {
                return (NotchVisualMode::Compact, config_dirty);
            } else {
                self.force_collapsed_until = None;
            }
        }

        // Determine visual mode:
        // Compact pill stays compact on hover/click so inline controls (Stop alarm,
        // Prev/Play-Pause/Next music) work directly from the minimized pill.
        // Expanding is triggered intentionally via Swipe Down or Activity/Attention events.
        if self.pinned_open {
            return (NotchVisualMode::Expanded, config_dirty);
        }

        if self.transient_until.is_some() {
            return (NotchVisualMode::Activity, config_dirty);
        }

        (NotchVisualMode::Compact, config_dirty)
    }

    pub fn acknowledge_ai_attention(&mut self) {
        self.acknowledged_attention_sig = self.last_attention_sig.clone();
    }

    fn trigger_transient(&mut self, priority: NotchPriority, tab: NotchTab, dur: Duration) {
        // Never allow lower-priority transient event to override an active higher-priority transient event
        if self.transient_until.is_some() && priority < self.transient_priority {
            return;
        }
        self.transient_priority = priority;
        self.transient_until = Some(Instant::now() + dur);
        if !self.pinned_open && !self.hovered {
            self.active_tab = tab;
        }
    }

    pub fn track_toast_active(&self) -> bool {
        self.track_toast_until.is_some() && !self.pinned_open && self.quick.ringing.is_none()
    }

    pub fn greeting_active(&self) -> bool {
        self.greeting_until.is_some()
            && !self.pinned_open
            && !self.hidden
            && self.quick.ringing.is_none()
            && !self.track_toast_active()
    }

    /// True while the startup greeting content should be fully visible; turns false ~320ms
    /// before `greeting_until` expires so the icon & greeting text fade out cleanly before
    /// the pill morphs down to the 34px compact bar.
    pub fn greeting_content_visible(&self) -> bool {
        if !self.greeting_active() {
            return false;
        }
        if let Some(until) = self.greeting_until {
            until.saturating_duration_since(Instant::now()) > Duration::from_millis(320)
        } else {
            false
        }
    }

    pub fn compact_pill_width(&self) -> i32 {
        if self.track_toast_active() || self.greeting_active() {
            348
        } else {
            332
        }
    }

    pub fn compact_pill_height(&self, has_media: bool) -> i32 {
        if (self.track_toast_active() && has_media) || self.greeting_active() {
            66
        } else if self.show_lyrics && has_media && self.quick.ringing.is_none() {
            78
        } else {
            34
        }
    }

    pub fn expanded_pill_height(&self, mode: NotchVisualMode, has_screenshot_history: bool) -> i32 {
        let h = match self.active_tab {
            NotchTab::Home => 248,
            NotchTab::Screenshot => {
                if has_screenshot_history {
                    212
                } else {
                    164
                }
            }
            NotchTab::Music => {
                if self.show_lyrics {
                    256
                } else {
                    220
                }
            }
            NotchTab::Ai => 276,
            NotchTab::Quick => 266,
            NotchTab::System => 324,
        };
        let extra = if mode == NotchVisualMode::Attention && self.quick.ringing.is_some() {
            54
        } else {
            0
        };
        h + extra
    }

    /// Computes the logical `(width, height)` for the Dynamic Notch HWND & pill
    /// based on current visual mode, active tab, and content state.
    pub fn desired_logical_size(&self, mode: NotchVisualMode, has_screenshot_history: bool) -> (i32, i32) {
        self.desired_logical_size_with_media(mode, has_screenshot_history, false, false)
    }

    pub fn desired_logical_size_with_media(
        &self,
        mode: NotchVisualMode,
        has_screenshot_history: bool,
        has_media: bool,
        drag_trash_visible: bool,
    ) -> (i32, i32) {
        // Keep HWND width constant (576px) across BOTH Compact and Expanded states so
        // Expand <-> Compact transitions NEVER change HWND x/width or crop the centered
        // pill/side-buttons during Win32 SetWindowPos / FemtoVG swapchain resize!
        match mode {
            NotchVisualMode::Hidden => (124, 12),
            NotchVisualMode::Compact => {
                let base_h = self.compact_pill_height(has_media);
                let mut hwnd_h = if self.compact_vol_open {
                    base_h + 118
                } else if self.compact_shot_menu_open {
                    base_h.max(134)
                } else {
                    // +6px transparent bottom breathing room so 1px borders, DPI rounding,
                    // and side-button spring overshoot are never sliced off at the bottom!
                    base_h + 6
                };
                if drag_trash_visible {
                    hwnd_h = hwnd_h.max(46);
                }
                (576, hwnd_h)
            }
            NotchVisualMode::Expanded | NotchVisualMode::Activity | NotchVisualMode::Attention => {
                let base_h = self.expanded_pill_height(mode, has_screenshot_history);
                (576, base_h + 4)
            }
        }
    }
}
