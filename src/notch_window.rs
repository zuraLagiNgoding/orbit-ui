//! Native Win32 overlay lifecycle for Orbit Dynamic Notch.
//!
//! Creates a persistent, pill-shaped top-center overlay window that:
//! - uses per-pixel DWM alpha transparency (transparent outside the pill),
//! - never appears in the taskbar or Alt+Tab (`WS_EX_TOOLWINDOW`),
//! - never steals keyboard focus when appearing, expanding, or clicked (`WS_EX_NOACTIVATE` + `MA_NOACTIVATE`),
//! - dynamically resizes its HWND between compact and expanded bounds so surrounding desktop/apps remain unobstructed,
//! - automatically hides behind fullscreen games/videos/presentations unless overridden by a critical alarm,
//! - tracks DPI changes, display changes, sleep/resume, and system time changes.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, TRUE, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DWMNCRP_DISABLED, DWMWA_BORDER_COLOR, DWMWA_COLOR_NONE, DWMWA_NCRENDERING_POLICY,
    DWMWA_TRANSITIONS_FORCEDISABLED, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DONOTROUND,
    DwmExtendFrameIntoClientArea, DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::{
    CreateRectRgn, DeleteObject, GetMonitorInfoW, MONITOR_DEFAULTTONEAREST,
    MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MonitorFromPoint, SetWindowRgn,
};
use windows::Win32::System::DataExchange::AddClipboardFormatListener;
use windows::Win32::UI::Controls::MARGINS;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, RegisterHotKey, VK_LBUTTON, VK_RBUTTON,
};
use windows::Win32::UI::Shell::{
    DefSubclassProc, QUNS_PRESENTATION_MODE, QUNS_RUNNING_D3D_FULL_SCREEN,
    SHQueryUserNotificationState, SetWindowSubclass,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GWL_EXSTYLE, GWL_STYLE, GetClassNameW, GetCursorPos, GetForegroundWindow, GetWindowLongPtrW,
    GetWindowRect, HWND_TOPMOST, IsWindow, IsWindowVisible, MA_NOACTIVATE, SW_HIDE,
    SW_SHOWNOACTIVATE, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOOWNERZORDER, SWP_SHOWWINDOW,
    SetForegroundWindow, SetWindowDisplayAffinity, SetWindowLongPtrW, SetWindowPos, ShowWindow,
    WDA_NONE, WM_DISPLAYCHANGE, WM_DPICHANGED, WM_HOTKEY, WM_MOUSEACTIVATE, WM_POWERBROADCAST,
    WM_TIMECHANGE, WS_BORDER, WS_CAPTION, WS_DLGFRAME, WS_EX_APPWINDOW, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP, WS_THICKFRAME,
};
use windows::core::BOOL;

use crate::log;

static NOTCH_HWND: AtomicUsize = AtomicUsize::new(0);
static LOGICAL_W: AtomicI32 = AtomicI32::new(0);
static LOGICAL_H: AtomicI32 = AtomicI32::new(0);
static ACTIVE_PILL_W: AtomicI32 = AtomicI32::new(332);
static ACTIVE_PILL_H: AtomicI32 = AtomicI32::new(34);
static ACTIVE_INCLUDE_WINGS: AtomicBool = AtomicBool::new(false);
static ACTIVE_FULL_HEIGHT: AtomicBool = AtomicBool::new(false);
static VISIBLE: AtomicBool = AtomicBool::new(true);
static SYSTEM_CLOCK_OR_POWER_DIRTY: AtomicBool = AtomicBool::new(false);
static ALLOW_KEYBOARD_FOCUS: AtomicBool = AtomicBool::new(false);
static HOTKEY_REQUESTED: AtomicBool = AtomicBool::new(false);
static KEYBOARD_NAV_ACTIVE: AtomicBool = AtomicBool::new(false);
static PREV_FOREGROUND: AtomicUsize = AtomicUsize::new(0);

/// Global hotkey id and chord (Ctrl+Alt+N) to summon and focus the notch.
const NOTCH_HOTKEY_ID: i32 = 0x4F52;
const NOTCH_HOTKEY_VK: u32 = 0x4E; // 'N'

/// Returns true once if the global summon hotkey was pressed.
pub fn take_hotkey_request() -> bool {
    HOTKEY_REQUESTED.swap(false, Ordering::AcqRel)
}

/// True while keyboard-navigation shortcuts (1-7, Esc) are active.
pub fn is_keyboard_nav_active() -> bool {
    KEYBOARD_NAV_ACTIVE.load(Ordering::SeqCst)
}

/// Enters keyboard-navigation mode and gives the notch OS keyboard focus.
pub fn begin_keyboard_nav() {
    KEYBOARD_NAV_ACTIVE.store(true, Ordering::SeqCst);
    set_keyboard_focus_enabled(true);
}

/// Leaves keyboard-navigation mode while keeping any focus state unchanged.
pub fn clear_keyboard_nav() {
    KEYBOARD_NAV_ACTIVE.store(false, Ordering::SeqCst);
}

/// Temporarily allows or prevents keyboard activation of the Dynamic Notch HWND
/// so typing a reply in the AI Prompt input works while normal Notch clicks remain
/// strictly non-activating (`WS_EX_NOACTIVATE`).
pub fn set_keyboard_focus_enabled(enabled: bool) {
    if !enabled {
        KEYBOARD_NAV_ACTIVE.store(false, Ordering::SeqCst);
    }
    let prev = ALLOW_KEYBOARD_FOCUS.swap(enabled, Ordering::SeqCst);
    let Some(hwnd) = notch_hwnd() else { return };
    if prev == enabled {
        if enabled {
            unsafe {
                let _ = SetForegroundWindow(hwnd);
            }
        }
        return;
    }
    unsafe {
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        let next_ex = if enabled {
            ex & !(WS_EX_NOACTIVATE.0 as isize)
        } else {
            ex | (WS_EX_NOACTIVATE.0 as isize)
        };
        if next_ex != ex {
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, next_ex);
        }
        if enabled {
            let fg = GetForegroundWindow();
            if !fg.0.is_null() && fg != hwnd {
                PREV_FOREGROUND.store(fg.0 as usize, Ordering::Release);
            }
            let _ = SetForegroundWindow(hwnd);
        } else {
            let prev_raw = PREV_FOREGROUND.swap(0, Ordering::AcqRel);
            if prev_raw != 0 {
                let prev_hwnd = HWND(prev_raw as *mut _);
                if IsWindow(Some(prev_hwnd)).as_bool() {
                    let _ = SetForegroundWindow(prev_hwnd);
                }
            }
        }
    }
}

#[derive(Default)]
struct RegionState {
    applied: Option<(i32, i32, i32, i32)>,
    pending_shrink: Option<(Instant, (i32, i32, i32, i32))>,
}

static REGION_STATE: Mutex<RegionState> = Mutex::new(RegionState {
    applied: None,
    pending_shrink: None,
});

/// Top margin in logical pixels from the top edge of the primary monitor.
const TOP_MARGIN_LOGICAL: f32 = 8.0;

pub fn notch_hwnd() -> Option<HWND> {
    let raw = NOTCH_HWND.load(Ordering::Relaxed);
    if raw == 0 {
        None
    } else {
        Some(HWND(raw as *mut _))
    }
}

/// Returns true once if Windows reported a sleep/resume or system time/timezone change.
pub fn take_system_clock_or_power_dirty() -> bool {
    SYSTEM_CLOCK_OR_POWER_DIRTY.swap(false, Ordering::AcqRel)
}

/// Computes the primary monitor rectangle in physical pixels.
pub fn primary_monitor_rect() -> RECT {
    unsafe {
        let mon = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(mon, &mut mi).as_bool() {
            mi.rcMonitor
        } else {
            RECT {
                left: 0,
                top: 0,
                right: 1920,
                bottom: 1080,
            }
        }
    }
}

/// Computes the monitor rectangle containing the current OS cursor position.
/// Used when drag-and-dropping the compact screenshot button onto any display.
pub fn monitor_rect_at_cursor() -> RECT {
    unsafe {
        let mut pt = POINT::default();
        if GetCursorPos(&mut pt).is_ok() {
            let mon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
            let mut mi = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if GetMonitorInfoW(mon, &mut mi).as_bool() {
                return mi.rcMonitor;
            }
        }
    }
    primary_monitor_rect()
}

/// Computes the initial physical `(x, y, w, h)` for a top-center notch window
/// before winit creates the HWND.
pub fn initial_physical_rect(logical_w: i32, logical_h: i32) -> (i32, i32, u32, u32) {
    let mon = primary_monitor_rect();
    let scale = crate::desktop::window_metrics()
        .map(|(_, _, s)| s)
        .unwrap_or(1.0);
    let phys_w = ((logical_w as f32) * scale).round().max(100.0) as i32;
    let phys_h = ((logical_h as f32) * scale).round().max(32.0) as i32;
    let x = mon.left + ((mon.right - mon.left) - phys_w) / 2;
    let y = mon.top + (TOP_MARGIN_LOGICAL * scale).round() as i32;
    (x, y, phys_w as u32, phys_h as u32)
}

/// Attaches native Win32 overlay attributes and subclass to the Dynamic Notch HWND.
pub fn attach(hwnd: HWND, initial_w: i32, initial_h: i32) {
    log!("notch: attach called for HWND {:?}", hwnd);
    NOTCH_HWND.store(hwnd.0 as usize, Ordering::Relaxed);
    let cur_w = LOGICAL_W.load(Ordering::Relaxed);
    let cur_h = LOGICAL_H.load(Ordering::Relaxed);
    let (final_w, final_h) = if cur_w > 0 && cur_h > 0 {
        (cur_w, cur_h)
    } else {
        LOGICAL_W.store(initial_w, Ordering::Relaxed);
        LOGICAL_H.store(initial_h, Ordering::Relaxed);
        (initial_w, initial_h)
    };

    unsafe {
        // Strip any frame/border styles so Windows never draws a rectangular box around the pill
        let style = GetWindowLongPtrW(hwnd, GWL_STYLE);
        let style = (style | WS_POPUP.0 as isize)
            & !(WS_CAPTION.0 as isize
                | WS_THICKFRAME.0 as isize
                | WS_BORDER.0 as isize
                | WS_DLGFRAME.0 as isize);
        SetWindowLongPtrW(hwnd, GWL_STYLE, style);

        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        let ex = (ex
            | WS_EX_TOOLWINDOW.0 as isize
            | WS_EX_NOACTIVATE.0 as isize
            | WS_EX_TOPMOST.0 as isize)
            & !(WS_EX_APPWINDOW.0 as isize);
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex);

        // Disable Windows 11 DWM outer border, rounded-corner frame, and non-client shadow box
        let ncrp = DWMNCRP_DISABLED;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_NCRENDERING_POLICY,
            &ncrp as *const _ as *const _,
            std::mem::size_of_val(&ncrp) as u32,
        );
        let corner_pref = DWMWCP_DONOTROUND;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &corner_pref as *const _ as *const _,
            std::mem::size_of_val(&corner_pref) as u32,
        );
        let no_border: u32 = DWMWA_COLOR_NONE;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_BORDER_COLOR,
            &no_border as *const _ as *const _,
            std::mem::size_of::<u32>() as u32,
        );

        let disable: BOOL = TRUE;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_TRANSITIONS_FORCEDISABLED,
            &disable as *const _ as *const _,
            std::mem::size_of::<BOOL>() as u32,
        );

        let _ = SetWindowDisplayAffinity(hwnd, WDA_NONE);

        let margins = MARGINS {
            cxLeftWidth: -1,
            cxRightWidth: -1,
            cyTopHeight: -1,
            cyBottomHeight: -1,
        };
        let _ = DwmExtendFrameIntoClientArea(hwnd, &margins);

        if !SetWindowSubclass(hwnd, Some(notch_subclass_proc), 2, 0).as_bool() {
            log!("notch: SetWindowSubclass failed");
        }
        // Listen for Windows clipboard image captures (e.g. Win+Shift+S / PrtScn) event-driven
        let _ = AddClipboardFormatListener(hwnd);
        // Global hotkey (Ctrl+Alt+N) to summon and keyboard-focus the notch
        if let Err(e) = RegisterHotKey(
            Some(hwnd),
            NOTCH_HOTKEY_ID,
            MOD_CONTROL | MOD_ALT | MOD_NOREPEAT,
            NOTCH_HOTKEY_VK,
        ) {
            log!("notch: RegisterHotKey(Ctrl+Alt+N) failed: {e}");
        }
        // Register native OLE Drop Target so dragging any item onto the notch reveals Trash
        crate::notch_dnd::register_notch_drop_target(hwnd);
    }

    apply_bounds(final_w, final_h, true);
}

/// Updates the Dynamic Notch logical size and re-centers it at top-center of
/// the primary monitor without activating or stealing keyboard focus.
pub fn set_logical_bounds(logical_w: i32, logical_h: i32) {
    let prev_w = LOGICAL_W.swap(logical_w, Ordering::Relaxed);
    let prev_h = LOGICAL_H.swap(logical_h, Ordering::Relaxed);
    if prev_w != logical_w || prev_h != logical_h {
        apply_bounds(logical_w, logical_h, false);
    }
}

/// Shows or hides the Dynamic Notch without activating it.
pub fn set_visible(visible: bool) {
    let prev = VISIBLE.swap(visible, Ordering::Relaxed);
    if prev == visible {
        return;
    }
    let Some(hwnd) = notch_hwnd() else { return };
    unsafe {
        let _ = ShowWindow(hwnd, if visible { SW_SHOWNOACTIVATE } else { SW_HIDE });
        if visible {
            let w = LOGICAL_W.load(Ordering::Relaxed);
            let h = LOGICAL_H.load(Ordering::Relaxed);
            apply_bounds(w, h, false);
        }
    }
}

pub fn apply_bounds(logical_w: i32, logical_h: i32, show: bool) {
    let Some(hwnd) = notch_hwnd() else { return };
    unsafe {
        let dpi = GetDpiForWindow(hwnd);
        let scale = if dpi == 0 { 1.0 } else { dpi as f32 / 96.0 };
        let mon = primary_monitor_rect();
        let phys_w = ((logical_w as f32) * scale).round().max(100.0) as i32;
        let is_hidden_strip = logical_h <= 14;
        let phys_h = if is_hidden_strip {
            ((logical_h as f32) * scale).round().max(8.0) as i32
        } else {
            ((logical_h as f32) * scale).round().max(30.0) as i32
        };
        let x = mon.left + ((mon.right - mon.left) - phys_w) / 2;
        let y = if is_hidden_strip {
            mon.top
        } else {
            mon.top + (TOP_MARGIN_LOGICAL * scale).round() as i32
        };

        let mut flags = SWP_NOACTIVATE | SWP_NOOWNERZORDER;
        if show {
            flags |= SWP_FRAMECHANGED;
            if VISIBLE.load(Ordering::Relaxed) {
                flags |= SWP_SHOWWINDOW;
            }
        }
        let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), x, y, phys_w, phys_h, flags);
    }
    // Re-sync window hit-test region immediately after HWND bounds change
    if let Ok(mut st) = REGION_STATE.lock() {
        st.applied = None;
        st.pending_shrink = None;
    }
    sync_click_through();
}

/// Returns the active interactive pill logical `(width, height)` currently
/// reported by the UI thread. Used by OLE drop-target zone hit testing.
pub fn active_pill_size() -> (i32, i32) {
    (
        ACTIVE_PILL_W.load(Ordering::Relaxed),
        ACTIVE_PILL_H.load(Ordering::Relaxed),
    )
}

/// Updates the active interactive pill bounds used for `SetWindowRgn` hit-test clipping.
/// Any transparent area outside the active pill (or side buttons when hovered) is physically
/// excluded from the Win32 window region so clicks/hovers pass 100% through to underlying apps
/// (e.g. YouTube search bar, Chrome bookmarks) with zero latency and zero swapchain resize!
pub fn set_interactive_region(pill_w: i32, pill_h: i32, include_wings: bool, full_height: bool) {
    ACTIVE_PILL_W.store(pill_w, Ordering::Relaxed);
    ACTIVE_PILL_H.store(pill_h, Ordering::Relaxed);
    ACTIVE_INCLUDE_WINGS.store(include_wings, Ordering::Relaxed);
    ACTIVE_FULL_HEIGHT.store(full_height, Ordering::Relaxed);
    sync_click_through();
}

/// Applies or debounces `SetWindowRgn` so growing the interactive area (hover/expand/dropdown)
/// happens immediately while shrinking waits ~280ms for Slint's tuck/collapse animation to finish.
pub fn sync_click_through() {
    let Some(hwnd) = notch_hwnd() else { return };
    let target = compute_target_region(hwnd);
    let Ok(mut st) = REGION_STATE.lock() else { return };

    if st.applied == Some(target) {
        st.pending_shrink = None;
        return;
    }

    let growing = match st.applied {
        None => true,
        Some((al, at, ar, ab)) => {
            target.0 < al || target.1 < at || target.2 > ar || target.3 > ab
        }
    };

    if growing {
        st.pending_shrink = None;
        apply_hrgn(hwnd, target);
        st.applied = Some(target);
    } else {
        let now = Instant::now();
        match st.pending_shrink {
            Some((deadline, pending_rect)) if pending_rect == target => {
                if now >= deadline {
                    st.pending_shrink = None;
                    apply_hrgn(hwnd, target);
                    st.applied = Some(target);
                }
            }
            _ => {
                st.pending_shrink = Some((now + Duration::from_millis(280), target));
            }
        }
    }
}

fn compute_target_region(hwnd: HWND) -> (i32, i32, i32, i32) {
    unsafe {
        let mut rc = RECT::default();
        if GetWindowRect(hwnd, &mut rc).is_err() {
            return (0, 0, 576, 40);
        }
        let phys_w = (rc.right - rc.left).max(1);
        let phys_h = (rc.bottom - rc.top).max(1);

        let dpi = GetDpiForWindow(hwnd);
        let scale = if dpi == 0 { 1.0 } else { dpi as f32 / 96.0 };

        let pill_w = ACTIVE_PILL_W.load(Ordering::Relaxed);
        let pill_h = ACTIVE_PILL_H.load(Ordering::Relaxed);
        let include_wings = ACTIVE_INCLUDE_WINGS.load(Ordering::Relaxed);
        let full_height = ACTIVE_FULL_HEIGHT.load(Ordering::Relaxed);

        // Full region when hidden strip or dropdowns are open
        if full_height || pill_h <= 14 {
            return (0, 0, phys_w, phys_h);
        }

        // Exact visible width: pill itself (+104px when side buttons are popped out)
        let active_w_logical = if include_wings { pill_w + 104 } else { pill_w + 2 };
        let active_w = ((active_w_logical as f32) * scale).round().clamp(1.0, phys_w as f32) as i32;
        let left = ((phys_w - active_w) / 2).max(0);
        let right = (left + active_w).min(phys_w);

        // Exact visible height: pill height + 4px bottom AA/border room (never clips borders!)
        let active_h_logical = if include_wings { (pill_h + 6).max(40) } else { pill_h + 4 };
        let bottom = ((active_h_logical as f32) * scale)
            .round()
            .clamp(1.0, phys_h as f32) as i32;

        (left, 0, right, bottom)
    }
}

fn apply_hrgn(hwnd: HWND, rect: (i32, i32, i32, i32)) {
    unsafe {
        let hrgn = CreateRectRgn(rect.0, rect.1, rect.2, rect.3);
        if !hrgn.is_invalid() {
            let ok = SetWindowRgn(hwnd, Some(hrgn), true);
            if ok == 0 {
                let _ = DeleteObject(hrgn.into());
            }
        }
    }
}

/// Returns `true` if the OS cursor is currently inside the visible pill (or its
/// side button wings when `include_wings` is true). Because the transparent HWND
/// keeps a constant width to avoid swapchain flicker on hover, this prevents empty
/// transparent wing pixels from falsely triggering hover before entering the pill.
pub fn is_cursor_over_active_notch(pill_w: i32, include_wings: bool) -> bool {
    let pill_h = ACTIVE_PILL_H.load(Ordering::Relaxed);
    let full_height = ACTIVE_FULL_HEIGHT.load(Ordering::Relaxed);
    is_cursor_over_active_notch_rect(pill_w, pill_h, include_wings, full_height)
}

fn is_cursor_over_active_notch_rect(
    pill_w: i32,
    pill_h: i32,
    include_wings: bool,
    full_height: bool,
) -> bool {
    let Some(hwnd) = notch_hwnd() else { return false };
    unsafe {
        if !IsWindowVisible(hwnd).as_bool() {
            return false;
        }
        let mut pt = POINT::default();
        let mut rc = RECT::default();
        if GetCursorPos(&mut pt).is_err() || GetWindowRect(hwnd, &mut rc).is_err() {
            return false;
        }
        let dpi = GetDpiForWindow(hwnd);
        let scale = if dpi == 0 { 1.0 } else { dpi as f32 / 96.0 };
        let max_y = if full_height {
            rc.bottom
        } else {
            (rc.top + ((pill_h as f32) * scale).round() as i32).min(rc.bottom)
        };
        if pt.y < rc.top || pt.y > max_y {
            return false;
        }
        let active_w = if include_wings {
            ((pill_w + 96) as f32 * scale).round() as i32
        } else {
            (pill_w as f32 * scale).round() as i32
        };
        let center_x = (rc.left + rc.right) / 2;
        let half = active_w / 2;
        pt.x >= (center_x - half) && pt.x <= (center_x + half)
    }
}

/// Returns `true` if either the left or right OS mouse button is currently pressed.
/// Used to dismiss non-activating popovers (like the compact volume dropdown) on outside clicks.
pub fn is_any_mouse_button_down() -> bool {
    unsafe {
        let l = (GetAsyncKeyState(VK_LBUTTON.0 as i32) as u16 & 0x8000) != 0;
        let r = (GetAsyncKeyState(VK_RBUTTON.0 as i32) as u16 & 0x8000) != 0;
        l || r
    }
}

/// Returns `true` if the OS cursor is currently inside the Dynamic Notch window rect.
/// Used to reliably clear stuck hover states on `WS_EX_NOACTIVATE` overlay windows.
pub fn is_cursor_inside_notch() -> bool {
    let Some(hwnd) = notch_hwnd() else { return false };
    unsafe {
        if !IsWindowVisible(hwnd).as_bool() {
            return false;
        }
        let mut pt = POINT::default();
        let mut rc = RECT::default();
        if GetCursorPos(&mut pt).is_err() || GetWindowRect(hwnd, &mut rc).is_err() {
            return false;
        }
        pt.x >= rc.left && pt.x <= rc.right && pt.y >= rc.top && pt.y <= rc.bottom
    }
}

/// Returns `true` when a fullscreen game, presentation, or borderless fullscreen
/// app (e.g. fullscreen browser video) covers the primary monitor.
pub fn is_fullscreen_foreground() -> bool {
    // 1. Official Windows notification state (D3D fullscreen / presentation mode)
    if let Ok(state) = unsafe { SHQueryUserNotificationState() } {
        if matches!(
            state,
            QUNS_RUNNING_D3D_FULL_SCREEN | QUNS_PRESENTATION_MODE
        ) {
            return true;
        }
    }

    // 2. Check foreground window rect against primary monitor bounds
    unsafe {
        let fg = GetForegroundWindow();
        if fg.0.is_null() || !IsWindowVisible(fg).as_bool() {
            return false;
        }
        if let Some(nh) = notch_hwnd() {
            if fg == nh {
                return false;
            }
        }
        let mut cls = [0u16; 64];
        let len = GetClassNameW(fg, &mut cls) as usize;
        let class_name = String::from_utf16_lossy(&cls[..len]);
        if matches!(
            class_name.as_str(),
            "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd"
        ) {
            return false;
        }

        let mut rc = RECT::default();
        if GetWindowRect(fg, &mut rc).is_err() {
            return false;
        }
        let mon = primary_monitor_rect();
        // Exclude Orbit's own desktop launcher window (which leaves 1px or excludes taskbar)
        let covers_mon = rc.left <= mon.left + 2
            && rc.top <= mon.top + 2
            && rc.right >= mon.right - 2
            && rc.bottom >= mon.bottom - 2;
        covers_mon
    }
}

unsafe extern "system" fn notch_subclass_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _id: usize,
    _ref_data: usize,
) -> LRESULT {
    unsafe {
        match msg {
            WM_HOTKEY if wparam.0 as i32 == NOTCH_HOTKEY_ID => {
                HOTKEY_REQUESTED.store(true, Ordering::Release);
                return LRESULT(0);
            }
            WM_MOUSEACTIVATE => {
                if ALLOW_KEYBOARD_FOCUS.load(Ordering::Relaxed) {
                    return LRESULT(1); // MA_ACTIVATE
                }
                // Never steal keyboard focus from the user's active application
                // when clicking or interacting with the Dynamic Notch.
                return LRESULT(MA_NOACTIVATE as isize);
            }
            WM_DISPLAYCHANGE | WM_DPICHANGED => {
                let w = LOGICAL_W.load(Ordering::Relaxed);
                let h = LOGICAL_H.load(Ordering::Relaxed);
                apply_bounds(w, h, false);
            }
            WM_POWERBROADCAST | WM_TIMECHANGE => {
                SYSTEM_CLOCK_OR_POWER_DIRTY.store(true, Ordering::Release);
            }
            0x0219 => {
                // WM_DEVICECHANGE: USB/Bluetooth peripheral plugged or unplugged -> instant refresh!
                crate::notch_system::request_refresh(true, true, false);
            }
            0x031D => {
                // WM_CLIPBOARDUPDATE: clipboard text history + Win+Shift+S screenshot detection
                crate::notch_clipboard::on_clipboard_update();
                crate::notch_screenshot::on_clipboard_update();
            }
            _ => {}
        }
        DefSubclassProc(hwnd, msg, wparam, lparam)
    }
}
