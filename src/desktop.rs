//! Native Win32 integration that turns the Slint window into a desktop-level
//! "home screen" surface.
//!
//! Transparency: the winit backend creates the window with
//! `DwmEnableBlurBehindWindow` (empty blur region ⇒ no blur, just per-pixel
//! alpha) and Slint's FemtoVG renderer picks a WGL pixel format with an alpha
//! channel. DWM therefore composites the OpenGL surface with real per-pixel
//! alpha over whatever is beneath it – the Explorer desktop / Wallpaper
//! Engine's render window. [`verify_composition`] checks this at runtime.
//!
//! Z-order: the window is kept directly above the desktop host window (the
//! top-level window owning `SHELLDLL_DefView`), i.e. below every normal app
//! window, like the desktop itself. It is never topmost, never maximized and
//! never covers the full monitor, so Wallpaper Engine's "pause when another
//! application is maximized / fullscreen" rules are not triggered.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::sync::OnceLock;

use windows::Win32::Foundation::{FALSE, HWND, LPARAM, LRESULT, POINT, RECT, TRUE, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DWMWA_SYSTEMBACKDROP_TYPE, DWMWA_TRANSITIONS_FORCEDISABLED,
    DwmExtendFrameIntoClientArea, DwmIsCompositionEnabled, DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MonitorFromPoint};
use windows::Win32::UI::Controls::MARGINS;
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForWindow, SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetFocus, SetFocus};
use windows::Win32::UI::Shell::{
    DefSubclassProc, DragAcceptFiles, DragFinish, DragQueryFileW, HDROP, QUNS_BUSY, QUNS_NOT_PRESENT,
    QUNS_PRESENTATION_MODE, QUNS_RUNNING_D3D_FULL_SCREEN, SHQueryUserNotificationState, SetWindowSubclass,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, FindWindowExW, FindWindowW, GetClientRect, GetWindowRect, IsWindowVisible,
    GWL_EXSTYLE, GWLP_HWNDPARENT, GW_HWNDPREV, GetClassNameW, GetWindow, GetWindowLongPtrW, HWND_NOTOPMOST,
    HWND_TOP, IsZoomed, RegisterWindowMessageW, SC_MAXIMIZE, SC_MINIMIZE, SPI_SETWORKAREA,
    SWP_FRAMECHANGED, SWP_HIDEWINDOW, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW,
    SW_SHOWNA, SetForegroundWindow, SetWindowDisplayAffinity, SetWindowLongPtrW, SetWindowPos, ShowWindow,
    WDA_NONE, WINDOWPOS, WM_DISPLAYCHANGE, WM_DPICHANGED, WM_DRAWITEM, WM_DROPFILES,
    WM_INITMENUPOPUP, WM_LBUTTONDOWN, WM_MEASUREITEM, WM_MENUCHAR, WM_RBUTTONDOWN, WM_SETTINGCHANGE,
    WM_SHOWWINDOW, WM_SYSCOMMAND, WM_WINDOWPOSCHANGING, WS_EX_APPWINDOW, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
};
use windows::core::{BOOL, w};

use crate::log;

static TASKBAR_CREATED: AtomicU32 = AtomicU32::new(0);
static MAIN_HWND: AtomicUsize = AtomicUsize::new(0);
static DROP_HANDLER: OnceLock<Box<dyn Fn(Vec<PathBuf>) + Send + Sync>> = OnceLock::new();

pub fn on_file_drop(handler: impl Fn(Vec<PathBuf>) + Send + Sync + 'static) {
    let _ = DROP_HANDLER.set(Box::new(handler));
}

pub fn enable_dpi_awareness() {
    // winit does the same later; doing it first makes the work-area query
    // below return physical pixels.
    let _ = unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
}

/// Physical-pixel rectangle the launcher occupies: the primary monitor's work
/// area (excludes the taskbar). If the taskbar auto-hides the work area equals
/// the monitor; we then leave one pixel uncovered so the window is never
/// classified as a fullscreen application (Wallpaper Engine would pause).
pub fn target_rect() -> RECT {
    unsafe {
        let mon = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        if !GetMonitorInfoW(mon, &mut mi).as_bool() {
            return RECT { left: 0, top: 0, right: 1280, bottom: 720 };
        }
        let mut r = mi.rcWork;
        if r == mi.rcMonitor {
            r.bottom -= 1;
        }
        r
    }
}

/// How far (physical pixels) the primary taskbar currently overlaps the
/// launcher window on each edge, as `[top, right, bottom, left]`.
///
/// With a regular taskbar the work area already excludes it, so all values are
/// 0. With an auto-hide taskbar the launcher spans the monitor; the value then
/// tracks the taskbar sliding in and out, letting edge-docked UI move clear of
/// it in real time. Slivers of a few pixels (the hidden taskbar's grab strip)
/// are ignored so the UI does not jitter.
pub fn taskbar_overlap() -> [i32; 4] {
    const MIN_OVERLAP: i32 = 6;
    let me = MAIN_HWND.load(Ordering::Relaxed);
    if me == 0 {
        return [0; 4];
    }
    unsafe {
        let Ok(tray) = FindWindowW(w!("Shell_TrayWnd"), None) else { return [0; 4] };
        if !IsWindowVisible(tray).as_bool() {
            return [0; 4];
        }
        let mut tb = RECT::default();
        let mut win = RECT::default();
        if GetWindowRect(tray, &mut tb).is_err() || GetWindowRect(HWND(me as *mut _), &mut win).is_err() {
            return [0; 4];
        }
        let ix = tb.left.max(win.left)..tb.right.min(win.right);
        let iy = tb.top.max(win.top)..tb.bottom.min(win.bottom);
        if ix.is_empty() || iy.is_empty() {
            return [0; 4];
        }
        let (w, h) = (ix.end - ix.start, iy.end - iy.start);
        let horizontal = (tb.right - tb.left) >= (tb.bottom - tb.top);
        let keep = |v: i32| if v >= MIN_OVERLAP { v } else { 0 };
        if horizontal {
            // Docked to the top or bottom edge.
            if tb.top <= win.top {
                [keep(h), 0, 0, 0]
            } else {
                [0, 0, keep(h), 0]
            }
        } else if tb.left <= win.left {
            [0, 0, 0, keep(w)]
        } else {
            [0, keep(w), 0, 0]
        }
    }
}

pub fn attach(hwnd: HWND) {
    log!("desktop: attach called for HWND {:?}", hwnd);
    MAIN_HWND.store(hwnd.0 as usize, Ordering::Relaxed);
    unsafe {
        // Hide from taskbar and Alt+Tab – it is part of the desktop.
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        let ex = (ex | WS_EX_TOOLWINDOW.0 as isize) & !(WS_EX_APPWINDOW.0 as isize);
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex);

        // No DWM open/close/minimize animations for a desktop surface.
        let disable: BOOL = TRUE;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_TRANSITIONS_FORCEDISABLED,
            &disable as *const _ as *const _,
            std::mem::size_of::<BOOL>() as u32,
        );

        TASKBAR_CREATED.store(RegisterWindowMessageW(w!("TaskbarCreated")), Ordering::Relaxed);

        // Anchor to desktop host as owner window so Windows "Show Desktop" (Win+D)
        // recognizes the launcher as part of the desktop environment and does not minimize it.
        if let Some(host) = desktop_host() {
            SetWindowLongPtrW(hwnd, GWLP_HWNDPARENT, host.0 as isize);
            log!("desktop: anchored owner to desktop host {:?}", host);
        }

        DragAcceptFiles(hwnd, true);

        if !SetWindowSubclass(hwnd, Some(subclass_proc), 1, 0).as_bool() {
            log!("desktop: SetWindowSubclass failed");
        }

        // Ensure window is fully visible to screen recording, OBS, Medal, and capture software
        let aff_res = SetWindowDisplayAffinity(hwnd, WDA_NONE);
        log!("desktop: SetWindowDisplayAffinity WDA_NONE = {:?}", aff_res);

        // Ensure DWM treats the entire window client area as per-pixel alpha glass
        let margins = MARGINS {
            cxLeftWidth: -1,
            cxRightWidth: -1,
            cyTopHeight: -1,
            cyBottomHeight: -1,
        };
        let hr = DwmExtendFrameIntoClientArea(hwnd, &margins);
        log!("desktop: DwmExtendFrameIntoClientArea hr = {:?}", hr);

        // Apply geometry + desktop-level z-order (rewritten in the hook).
        reposition(hwnd, true);
    }
    verify_composition(hwnd);
}

/// Dynamically enables or disables Windows 11 Acrylic backdrop composition.
/// Used during Group Modal display to provide genuine Acrylic backdrop blur,
/// while leaving home screen completely transparent for Wallpaper Engine when closed.
#[allow(dead_code)]
pub fn set_acrylic_backdrop(hwnd: HWND, enable: bool) {
    unsafe {
        // 1 = DWMSBT_NONE, 3 = DWMSBT_TRANSIENTWINDOW (Acrylic)
        let backdrop_type: u32 = if enable { 3 } else { 1 };
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_SYSTEMBACKDROP_TYPE,
            &backdrop_type as *const _ as *const _,
            std::mem::size_of::<u32>() as u32,
        );
    }
}

/// Physical client size and DPI scale of the launcher window, as Windows
/// currently sees them. `None` before [`attach`].
pub fn window_metrics() -> Option<(u32, u32, f32)> {
    let me = MAIN_HWND.load(Ordering::Relaxed);
    if me == 0 {
        return None;
    }
    let hwnd = HWND(me as *mut _);
    unsafe {
        let mut rc = RECT::default();
        GetClientRect(hwnd, &mut rc).ok()?;
        let dpi = GetDpiForWindow(hwnd);
        let scale = if dpi == 0 { 1.0 } else { dpi as f32 / 96.0 };
        Some(((rc.right - rc.left).max(0) as u32, (rc.bottom - rc.top).max(0) as u32, scale))
    }
}

/// True while nobody can see the desktop: a fullscreen game / app or a
/// presentation covers it, or the session is locked / switched away / the
/// screen saver runs. Periodic widget refreshes are skipped meanwhile so the
/// launcher does not keep re-rendering (and churning GPU driver memory)
/// behind a game for hours.
pub fn desktop_obscured() -> bool {
    match unsafe { SHQueryUserNotificationState() } {
        Ok(state) => matches!(
            state,
            QUNS_NOT_PRESENT | QUNS_BUSY | QUNS_RUNNING_D3D_FULL_SCREEN | QUNS_PRESENTATION_MODE
        ),
        Err(_) => false,
    }
}

/// Re-pins the window to the current work area when it has drifted (display
/// mode / resolution changed while the event that would have moved it was
/// missed, e.g. right after logon). Returns `true` when it had to move.
pub fn ensure_geometry() -> bool {
    let me = MAIN_HWND.load(Ordering::Relaxed);
    if me == 0 {
        return false;
    }
    let hwnd = HWND(me as *mut _);
    unsafe {
        // When Orbit starts at t=0s on logon (simultaneously with Wallpaper Engine
        // and Windhawk), Explorer's desktop host (Progman / SHELLDLL_DefView) or
        // Wallpaper Engine's WorkerW may initialize or re-parent 1-3 seconds after
        // Orbit's window is created. Re-anchor owner and z-order automatically.
        if let Some(host) = desktop_host() {
            let cur_owner = GetWindowLongPtrW(hwnd, GWLP_HWNDPARENT);
            if cur_owner != host.0 as isize {
                SetWindowLongPtrW(hwnd, GWLP_HWNDPARENT, host.0 as isize);
                log!("desktop: updated owner to desktop host {:?}", host);
                reposition(hwnd, true);
            }
        }

        let mut cur = RECT::default();
        if GetWindowRect(hwnd, &mut cur).is_err() {
            return false;
        }
        if cur == target_rect() {
            return false;
        }
        log!("desktop: window rect {cur:?} drifted from work area, repositioning");
        reposition(hwnd, false);
        true
    }
}

unsafe fn reposition(hwnd: HWND, zorder: bool) {
    let margins = MARGINS {
        cxLeftWidth: -1,
        cxRightWidth: -1,
        cyTopHeight: -1,
        cyBottomHeight: -1,
    };
    let _ = unsafe { DwmExtendFrameIntoClientArea(hwnd, &margins) };
    let flags = SWP_NOACTIVATE | SWP_FRAMECHANGED | if zorder { Default::default() } else { SWP_NOZORDER };
    let r = target_rect();
    let _ = unsafe { SetWindowPos(hwnd, Some(HWND_TOP), r.left, r.top, r.right - r.left, r.bottom - r.top, flags) };
}

/// Logs the facts that determine whether DWM composites the window with
/// per-pixel alpha.
pub fn verify_composition(hwnd: HWND) {
    unsafe {
        let composition = DwmIsCompositionEnabled().map(|b| b.as_bool()).unwrap_or(false);
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        log!(
            "desktop: DWM composition={composition}, topmost={}, zoomed={}, host={:?}",
            ex & WS_EX_TOPMOST.0 as isize != 0,
            IsZoomed(hwnd).as_bool(),
            desktop_host()
        );
    }
}

unsafe fn class_name(hwnd: HWND) -> String {
    let mut buf = [0u16; 64];
    let n = unsafe { GetClassNameW(hwnd, &mut buf) };
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}

unsafe fn has_defview(hwnd: HWND) -> bool {
    unsafe { FindWindowExW(Some(hwnd), None, w!("SHELLDLL_DefView"), None) }.is_ok()
}

unsafe extern "system" fn find_workerw(hwnd: HWND, lparam: LPARAM) -> BOOL {
    unsafe {
        if class_name(hwnd) == "WorkerW" && has_defview(hwnd) {
            *(lparam.0 as *mut Option<HWND>) = Some(hwnd);
            return FALSE;
        }
    }
    TRUE
}

/// Top-level window that hosts the desktop icons (`SHELLDLL_DefView`). It is
/// the topmost window of the desktop layer: `Progman` on current Windows 11
/// builds, or a `WorkerW` on older builds / when wallpaper tools re-parent it.
fn desktop_host() -> Option<HWND> {
    unsafe {
        let progman = FindWindowW(w!("Progman"), None).ok();
        if let Some(p) = progman {
            if has_defview(p) {
                return Some(p);
            }
        }
        let mut found: Option<HWND> = None;
        let _ = EnumWindows(Some(find_workerw), LPARAM(&mut found as *mut _ as isize));
        found.or(progman)
    }
}

/// Where to insert ourselves so that we end up directly above the desktop
/// host. `None` = already in place (don't touch z-order).
unsafe fn insert_after(me: HWND) -> Option<HWND> {
    let host = desktop_host()?;
    unsafe {
        match GetWindow(host, GW_HWNDPREV) {
            Ok(above) if above == me => None,
            Ok(above) => {
                let topmost = GetWindowLongPtrW(above, GWL_EXSTYLE) & WS_EX_TOPMOST.0 as isize != 0;
                Some(if topmost { HWND_NOTOPMOST } else { above })
            }
            Err(_) => Some(HWND_TOP),
        }
    }
}

unsafe extern "system" fn subclass_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _id: usize,
    _data: usize,
) -> LRESULT {
    unsafe {
        match msg {
            WM_WINDOWPOSCHANGING => {
                let wp = &mut *(lparam.0 as *mut WINDOWPOS);

                // Prevent Windows Shell "Show Desktop" (Win+D) from hiding or minimizing the desktop surface
                if wp.flags.contains(SWP_HIDEWINDOW) {
                    wp.flags = (wp.flags & !SWP_HIDEWINDOW) | SWP_SHOWWINDOW;
                }

                if !wp.flags.contains(SWP_NOZORDER) {
                    match insert_after(hwnd) {
                        Some(after) => wp.hwndInsertAfter = after,
                        None => wp.flags |= SWP_NOZORDER,
                    }
                }
                // Pin geometry to the work area (DPI changes, stray resizes).
                let r = target_rect();
                if !wp.flags.contains(SWP_NOMOVE) {
                    wp.x = r.left;
                    wp.y = r.top;
                }
                if !wp.flags.contains(SWP_NOSIZE) {
                    wp.cx = r.right - r.left;
                    wp.cy = r.bottom - r.top;
                }
            }
            WM_SHOWWINDOW => {
                let res = DefSubclassProc(hwnd, msg, wparam, lparam);
                if wparam.0 == FALSE.0 as usize {
                    // Prevent Windows Shell "Show Desktop" (Win+D) from keeping window hidden
                    let _ = ShowWindow(hwnd, SW_SHOWNA);
                }
                return res;
            }
            WM_SYSCOMMAND => {
                let cmd = (wparam.0 & 0xFFF0) as u32;
                if cmd == SC_MINIMIZE || cmd == SC_MAXIMIZE {
                    return LRESULT(0);
                }
            }
            WM_DISPLAYCHANGE => reposition(hwnd, false),
            WM_SETTINGCHANGE if wparam.0 as u32 == SPI_SETWORKAREA.0 => reposition(hwnd, false),
            WM_DPICHANGED => {
                let r = DefSubclassProc(hwnd, msg, wparam, lparam);
                reposition(hwnd, false);
                return r;
            }
            WM_DROPFILES => {
                let hdrop = HDROP(wparam.0 as *mut _);
                let count = DragQueryFileW(hdrop, 0xFFFFFFFF, None);
                let mut paths = Vec::new();
                for i in 0..count {
                    let len = DragQueryFileW(hdrop, i, None) as usize;
                    if len > 0 {
                        let mut buf = vec![0u16; len + 1];
                        DragQueryFileW(hdrop, i, Some(&mut buf));
                        let s = String::from_utf16_lossy(&buf[..len]);
                        let p = PathBuf::from(s);
                        if let Some(ext) = p.extension().and_then(|e| e.to_str()) {
                            if ext.eq_ignore_ascii_case("exe") || ext.eq_ignore_ascii_case("lnk") {
                                paths.push(p);
                            }
                        }
                    }
                }
                DragFinish(hdrop);
                if !paths.is_empty() {
                    if let Some(handler) = DROP_HANDLER.get() {
                        handler(paths);
                    }
                }
                return LRESULT(0);
            }
            WM_LBUTTONDOWN | WM_RBUTTONDOWN => {
                // Ensure the desktop launcher window acquires real Win32 keyboard focus when clicked
                // so editable text controls receive Ctrl+A/C/V/X/Z/Y, arrows, Enter, and Escape reliably.
                if GetFocus() != hwnd {
                    let _ = SetForegroundWindow(hwnd);
                    let _ = SetFocus(Some(hwnd));
                }
            }
            WM_DRAWITEM | WM_INITMENUPOPUP | WM_MEASUREITEM | WM_MENUCHAR => {
                if let Some(res) = crate::context_menu::handle_menu_message(msg, wparam, lparam) {
                    return res;
                }
            }
            m if m != 0 && m == TASKBAR_CREATED.load(Ordering::Relaxed) => {
                // Explorer restarted: desktop windows were re-created.
                reposition(hwnd, true);
            }
            _ => {}
        }
        DefSubclassProc(hwnd, msg, wparam, lparam)
    }
}

/// Trims the process working set, releasing unreferenced pages back to Windows.
/// This drastically reduces physical RAM footprint (often by 80-90%) after
/// asset initialization, rendering driver setup, or background idling.
pub fn trim_working_set() {
    unsafe {
        use windows::Win32::System::ProcessStatus::EmptyWorkingSet;
        use windows::Win32::System::Threading::GetCurrentProcess;
        let _ = EmptyWorkingSet(GetCurrentProcess());
    }
}

// ============================================================================
// Live Frosted Glass Backdrop Blur Engine (Wallpaper Engine + Windows Wallpaper)
// ============================================================================

const BLUR_TEX_W: i32 = 320;
const BLUR_TEX_H: i32 = 180;
const PW_RENDERFULLCONTENT: u32 = 0x0000_0002;

#[link(name = "user32")]
unsafe extern "system" {
    fn PrintWindow(
        hwnd: HWND,
        hdcblt: windows::Win32::Graphics::Gdi::HDC,
        nflags: u32,
    ) -> BOOL;
}

struct StaticWallpaperCache {
    mtime: Option<std::time::SystemTime>,
    rgba_320x180: Option<Vec<u8>>,
}

static STATIC_WALLPAPER_CACHE: std::sync::Mutex<StaticWallpaperCache> =
    std::sync::Mutex::new(StaticWallpaperCache {
        mtime: None,
        rgba_320x180: None,
    });

unsafe extern "system" fn collect_wallpaper_children(hwnd: HWND, lparam: LPARAM) -> BOOL {
    unsafe {
        if IsWindowVisible(hwnd).as_bool() {
            let cls = class_name(hwnd);
            if cls != "SHELLDLL_DefView" && cls != "SysListView32" && cls != "SysHeader32" {
                let mut rc = RECT::default();
                if GetWindowRect(hwnd, &mut rc).is_ok()
                    && (rc.right - rc.left) >= 400
                    && (rc.bottom - rc.top) >= 300
                {
                    let vec = &mut *(lparam.0 as *mut Vec<HWND>);
                    vec.push(hwnd);
                }
            }
        }
    }
    TRUE
}

unsafe extern "system" fn collect_desktop_windows(hwnd: HWND, lparam: LPARAM) -> BOOL {
    unsafe {
        if IsWindowVisible(hwnd).as_bool() {
            let cls = class_name(hwnd);
            if cls == "Progman" || cls == "WorkerW" {
                let vec = &mut *(lparam.0 as *mut Vec<HWND>);
                let _ = windows::Win32::UI::WindowsAndMessaging::EnumChildWindows(
                    Some(hwnd),
                    Some(collect_wallpaper_children),
                    lparam,
                );
                vec.push(hwnd);
            }
        }
    }
    TRUE
}

fn has_meaningful_pixels(rgba: &[u8]) -> bool {
    let mut non_black = 0usize;
    for chunk in rgba.chunks_exact(16) {
        if chunk[0] > 6 || chunk[1] > 6 || chunk[2] > 6 {
            non_black += 1;
            if non_black > 48 {
                return true;
            }
        }
    }
    false
}

/// Captures the live Wallpaper Engine or desktop wallpaper window into a `320x180` RGBA buffer
/// cropped to the launcher's `target_rect()` work area. Never captures Orbit itself or normal app windows.
fn capture_live_wallpaper_320x180() -> Option<Vec<u8>> {
    use windows::Win32::Graphics::Gdi::{
        BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleBitmap, CreateCompatibleDC,
        DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC, GetDIBits, HALFTONE, ReleaseDC, SRCCOPY,
        SelectObject, SetStretchBltMode, StretchBlt,
    };

    unsafe {
        let mut candidates: Vec<HWND> = Vec::new();
        let _ = EnumWindows(
            Some(collect_desktop_windows),
            LPARAM(&mut candidates as *mut _ as isize),
        );
        if candidates.is_empty() {
            return None;
        }

        let work = target_rect();
        let work_w = (work.right - work.left).max(1);
        let work_h = (work.bottom - work.top).max(1);

        let hdc_screen = GetDC(None);
        if hdc_screen.0.is_null() {
            return None;
        }

        let mut result = None;

        for hwnd in candidates {
            let mut win_rc = RECT::default();
            if GetWindowRect(hwnd, &mut win_rc).is_err() {
                continue;
            }
            let win_w = (win_rc.right - win_rc.left).max(1);
            let win_h = (win_rc.bottom - win_rc.top).max(1);
            if win_w < 400 || win_h < 300 {
                continue;
            }

            let hdc_full = CreateCompatibleDC(Some(hdc_screen));
            let hbm_full = CreateCompatibleBitmap(hdc_screen, win_w, win_h);
            let hdc_small = CreateCompatibleDC(Some(hdc_screen));
            let hbm_small = CreateCompatibleBitmap(hdc_screen, BLUR_TEX_W, BLUR_TEX_H);

            if !hdc_full.0.is_null()
                && !hbm_full.0.is_null()
                && !hdc_small.0.is_null()
                && !hbm_small.0.is_null()
            {
                let old_full = SelectObject(hdc_full, hbm_full.into());
                let printed = PrintWindow(hwnd, hdc_full, PW_RENDERFULLCONTENT).as_bool();
                if printed {
                    let old_small = SelectObject(hdc_small, hbm_small.into());
                    let _ = SetStretchBltMode(hdc_small, HALFTONE);
                    // Crop the exact work-area region corresponding to Orbit's window
                    let src_x = (work.left - win_rc.left).clamp(0, (win_w - 1).max(0));
                    let src_y = (work.top - win_rc.top).clamp(0, (win_h - 1).max(0));
                    let src_w = work_w.min(win_w - src_x).max(1);
                    let src_h = work_h.min(win_h - src_y).max(1);

                    let ok = StretchBlt(
                        hdc_small,
                        0,
                        0,
                        BLUR_TEX_W,
                        BLUR_TEX_H,
                        Some(hdc_full),
                        src_x,
                        src_y,
                        src_w,
                        src_h,
                        SRCCOPY,
                    )
                    .as_bool();
                    SelectObject(hdc_small, old_small);

                    if ok {
                        let mut bi = BITMAPINFO::default();
                        bi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
                        bi.bmiHeader.biWidth = BLUR_TEX_W;
                        bi.bmiHeader.biHeight = -BLUR_TEX_H; // top-down
                        bi.bmiHeader.biPlanes = 1;
                        bi.bmiHeader.biBitCount = 32;
                        bi.bmiHeader.biCompression = BI_RGB.0;

                        let mut buf = vec![0u8; (BLUR_TEX_W * BLUR_TEX_H * 4) as usize];
                        let lines = GetDIBits(
                            hdc_small,
                            hbm_small,
                            0,
                            BLUR_TEX_H as u32,
                            Some(buf.as_mut_ptr() as *mut _),
                            &mut bi,
                            DIB_RGB_COLORS,
                        );
                        if lines > 0 {
                            for px in buf.chunks_exact_mut(4) {
                                px.swap(0, 2);
                                px[3] = 255;
                            }
                            if has_meaningful_pixels(&buf) {
                                result = Some(buf);
                            }
                        }
                    }
                }
                SelectObject(hdc_full, old_full);
            }

            if !hbm_small.0.is_null() {
                let _ = DeleteObject(hbm_small.into());
            }
            if !hdc_small.0.is_null() {
                let _ = DeleteDC(hdc_small);
            }
            if !hbm_full.0.is_null() {
                let _ = DeleteObject(hbm_full.into());
            }
            if !hdc_full.0.is_null() {
                let _ = DeleteDC(hdc_full);
            }

            if result.is_some() {
                break;
            }
        }

        ReleaseDC(None, hdc_screen);
        result
    }
}

/// Fallback: loads Windows' active desktop wallpaper (`%APPDATA%\Microsoft\Windows\Themes\TranscodedWallpaper`)
/// and downsamples it to `320x180`, caching the result by file modification time.
fn load_static_wallpaper_320x180() -> Option<Vec<u8>> {
    let appdata = std::env::var("APPDATA").ok()?;
    let path = PathBuf::from(appdata).join("Microsoft\\Windows\\Themes\\TranscodedWallpaper");
    if !path.exists() {
        return None;
    }
    let mtime = std::fs::metadata(&path).and_then(|m| m.modified()).ok();
    if let Ok(guard) = STATIC_WALLPAPER_CACHE.lock() {
        if guard.mtime == mtime {
            if let Some(ref cached) = guard.rgba_320x180 {
                return Some(cached.clone());
            }
        }
    }

    let decoded = crate::widgets::load_widget_image_data(&path)?;
    let src_w = decoded.width.max(1) as usize;
    let src_h = decoded.height.max(1) as usize;
    let dst_w = BLUR_TEX_W as usize;
    let dst_h = BLUR_TEX_H as usize;
    let mut out = vec![0u8; dst_w * dst_h * 4];

    for dy in 0..dst_h {
        let sy = (dy * src_h / dst_h).min(src_h - 1);
        for dx in 0..dst_w {
            let sx = (dx * src_w / dst_w).min(src_w - 1);
            let si = (sy * src_w + sx) * 4;
            let di = (dy * dst_w + dx) * 4;
            out[di..di + 3].copy_from_slice(&decoded.rgba[si..si + 3]);
            out[di + 3] = 255;
        }
    }

    if let Ok(mut guard) = STATIC_WALLPAPER_CACHE.lock() {
        guard.mtime = mtime;
        guard.rgba_320x180 = Some(out.clone());
    }
    Some(out)
}

/// Fast 3-pass separable horizontal + vertical box blur (converges to Gaussian blur)
/// on an RGBA buffer of size `w x h`.
fn gaussian_blur_rgba(rgba: &mut [u8], w: usize, h: usize, radius: usize) {
    if radius == 0 || w == 0 || h == 0 {
        return;
    }
    let r = radius.min(32);
    let diam = (r * 2 + 1) as u32;
    let mut temp = vec![0u8; rgba.len()];

    for _pass in 0..3 {
        // Horizontal pass: rgba -> temp
        for y in 0..h {
            let row_off = y * w * 4;
            let mut sum_r = 0u32;
            let mut sum_g = 0u32;
            let mut sum_b = 0u32;

            for ix in -(r as isize)..=(r as isize) {
                let cx = ix.clamp(0, (w - 1) as isize) as usize;
                let idx = row_off + cx * 4;
                sum_r += rgba[idx] as u32;
                sum_g += rgba[idx + 1] as u32;
                sum_b += rgba[idx + 2] as u32;
            }

            for x in 0..w {
                let out_idx = row_off + x * 4;
                temp[out_idx] = (sum_r / diam) as u8;
                temp[out_idx + 1] = (sum_g / diam) as u8;
                temp[out_idx + 2] = (sum_b / diam) as u8;
                temp[out_idx + 3] = 255;

                let left_x = (x as isize - r as isize).clamp(0, (w - 1) as isize) as usize;
                let right_x = (x + r + 1).min(w - 1);
                let l_idx = row_off + left_x * 4;
                let r_idx = row_off + right_x * 4;

                sum_r = sum_r + rgba[r_idx] as u32 - rgba[l_idx] as u32;
                sum_g = sum_g + rgba[r_idx + 1] as u32 - rgba[l_idx + 1] as u32;
                sum_b = sum_b + rgba[r_idx + 2] as u32 - rgba[l_idx + 2] as u32;
            }
        }

        // Vertical pass: temp -> rgba
        for x in 0..w {
            let mut sum_r = 0u32;
            let mut sum_g = 0u32;
            let mut sum_b = 0u32;

            for iy in -(r as isize)..=(r as isize) {
                let cy = iy.clamp(0, (h - 1) as isize) as usize;
                let idx = (cy * w + x) * 4;
                sum_r += temp[idx] as u32;
                sum_g += temp[idx + 1] as u32;
                sum_b += temp[idx + 2] as u32;
            }

            for y in 0..h {
                let out_idx = (y * w + x) * 4;
                rgba[out_idx] = (sum_r / diam) as u8;
                rgba[out_idx + 1] = (sum_g / diam) as u8;
                rgba[out_idx + 2] = (sum_b / diam) as u8;
                rgba[out_idx + 3] = 255;

                let top_y = (y as isize - r as isize).clamp(0, (h - 1) as isize) as usize;
                let bot_y = (y + r + 1).min(h - 1);
                let t_idx = (top_y * w + x) * 4;
                let b_idx = (bot_y * w + x) * 4;

                sum_r = sum_r + temp[b_idx] as u32 - temp[t_idx] as u32;
                sum_g = sum_g + temp[b_idx + 1] as u32 - temp[t_idx + 1] as u32;
                sum_b = sum_b + temp[b_idx + 2] as u32 - temp[t_idx + 2] as u32;
            }
        }
    }
}

/// Captures the live desktop / Wallpaper Engine background behind Orbit and returns a
/// Gaussian-blurred `320x180` `(width, height, rgba)` buffer for frosted glass surfaces.
pub fn capture_blurred_desktop_backdrop(blur_radius: i32) -> Option<(u32, u32, Vec<u8>)> {
    if blur_radius <= 0 {
        return None;
    }
    let mut rgba = capture_live_wallpaper_320x180().or_else(load_static_wallpaper_320x180)?;
    // Map user blur radius (4..=36) to 320x180 downsampled kernel radius (2..=18)
    let kernel_r = ((blur_radius.clamp(2, 48) as usize) / 2).clamp(1, 20);
    gaussian_blur_rgba(&mut rgba, BLUR_TEX_W as usize, BLUR_TEX_H as usize, kernel_r);
    Some((BLUR_TEX_W as u32, BLUR_TEX_H as u32, rgba))
}
