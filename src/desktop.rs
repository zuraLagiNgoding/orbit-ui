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
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::OnceLock;

use windows::Win32::Foundation::{FALSE, HWND, LPARAM, LRESULT, POINT, RECT, TRUE, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DWMWA_SYSTEMBACKDROP_TYPE, DWMWA_TRANSITIONS_FORCEDISABLED, DwmIsCompositionEnabled,
    DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MonitorFromPoint};
use windows::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetFocus, SetFocus};
use windows::Win32::UI::Shell::{
    DefSubclassProc, DragAcceptFiles, DragFinish, DragQueryFileW, HDROP, SetWindowSubclass,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, FindWindowExW, FindWindowW, GWL_EXSTYLE, GWLP_HWNDPARENT, GW_HWNDPREV, GetClassNameW, GetWindow,
    GetWindowLongPtrW, HWND_NOTOPMOST, HWND_TOP, IsZoomed, RegisterWindowMessageW, SC_MAXIMIZE,
    SC_MINIMIZE, SPI_SETWORKAREA, SWP_HIDEWINDOW, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER,
    SWP_SHOWWINDOW, SW_SHOWNA, SetForegroundWindow, SetWindowLongPtrW, SetWindowPos, ShowWindow, WINDOWPOS,
    WM_DISPLAYCHANGE, WM_DPICHANGED, WM_DRAWITEM, WM_DROPFILES, WM_INITMENUPOPUP, WM_LBUTTONDOWN,
    WM_MEASUREITEM, WM_MENUCHAR, WM_RBUTTONDOWN, WM_SETTINGCHANGE, WM_SHOWWINDOW, WM_SYSCOMMAND,
    WM_WINDOWPOSCHANGING, WS_EX_APPWINDOW, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
};
use windows::core::{BOOL, w};

use crate::log;

static TASKBAR_CREATED: AtomicU32 = AtomicU32::new(0);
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

pub fn attach(hwnd: HWND) {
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

unsafe fn reposition(hwnd: HWND, zorder: bool) {
    let flags = SWP_NOACTIVATE | if zorder { Default::default() } else { SWP_NOZORDER };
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
