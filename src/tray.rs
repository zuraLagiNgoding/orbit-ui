use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::thread;

use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW, Shell_NotifyIconW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyIcon, DestroyMenu,
    DestroyWindow, DispatchMessageW, GetCursorPos, GetMessageW, HICON, IDI_APPLICATION, IMAGE_ICON,
    KillTimer, LR_DEFAULTSIZE, LoadIconW, LoadImageW, MF_SEPARATOR, MF_STRING, MSG, PostMessageW,
    PostQuitMessage, RegisterClassW, RegisterWindowMessageW, SetForegroundWindow, SetTimer,
    TPM_BOTTOMALIGN, TPM_LEFTALIGN, TPM_NONOTIFY, TPM_RETURNCMD, TPM_RIGHTBUTTON,
    TrackPopupMenuEx, TranslateMessage, WINDOW_EX_STYLE, WM_APP, WM_CONTEXTMENU, WM_DESTROY,
    WM_LBUTTONUP, WM_NULL, WM_RBUTTONUP, WM_TIMER, WNDCLASSW, WS_OVERLAPPED,
};
use windows::core::{PCWSTR, w};

use crate::log;

const WM_TRAYICON: u32 = WM_APP + 1;
const WM_TRAY_SHUTDOWN: u32 = WM_APP + 2;
const TRAY_ICON_ID: u32 = 1;

const CMD_SHOW_NOTCH: u32 = 1001;
const CMD_RESTART: u32 = 1002;
const CMD_EXIT: u32 = 1003;

static TRAY_HWND: AtomicIsize = AtomicIsize::new(0);
static TASKBAR_CREATED_MSG: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
static RESTART_REQUESTED: AtomicBool = AtomicBool::new(false);
static SHOW_NOTCH_REQUESTED: AtomicBool = AtomicBool::new(false);

pub fn is_restart_requested() -> bool {
    RESTART_REQUESTED.load(Ordering::SeqCst)
}

pub fn take_show_notch_request() -> bool {
    SHOW_NOTCH_REQUESTED.swap(false, Ordering::SeqCst)
}

/// Start the Win32 system tray icon on a dedicated lightweight message-loop thread.
pub fn start() {
    thread::Builder::new()
        .name("orbit-tray".into())
        .spawn(run_tray_thread)
        .ok();
}

/// Cleanly remove the tray icon and stop the tray message loop before process exit.
pub fn shutdown() {
    let raw = TRAY_HWND.swap(0, Ordering::SeqCst);
    if raw != 0 {
        unsafe {
            let hwnd = HWND(raw as *mut _);
            let _ = PostMessageW(Some(hwnd), WM_TRAY_SHUTDOWN, WPARAM(0), LPARAM(0));
        }
        // Give the tray thread a brief moment to execute NIM_DELETE before process exit
        thread::sleep(std::time::Duration::from_millis(60));
    }
}

fn load_orbit_icon(hinstance: HINSTANCE) -> HICON {
    unsafe {
        // Resource ID 1 is `1 ICON "assets\\orbit.ico"` from assets/app.rc
        if let Ok(handle) = LoadImageW(
            Some(hinstance),
            PCWSTR(1usize as *const u16),
            IMAGE_ICON,
            16,
            16,
            LR_DEFAULTSIZE,
        ) {
            if !handle.0.is_null() {
                return HICON(handle.0);
            }
        }
        LoadIconW(None, IDI_APPLICATION).unwrap_or_default()
    }
}

fn build_nid(hwnd: HWND, hicon: HICON) -> NOTIFYICONDATAW {
    let mut nid = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: TRAY_ICON_ID,
        uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
        uCallbackMessage: WM_TRAYICON,
        hIcon: hicon,
        ..Default::default()
    };
    let tip = "Orbit";
    for (i, unit) in tip.encode_utf16().enumerate().take(nid.szTip.len() - 1) {
        nid.szTip[i] = unit;
    }
    nid
}

const TRAY_RETRY_TIMER_ID: usize = 1;

fn add_tray_icon(hwnd: HWND, hicon: HICON) -> bool {
    let nid = build_nid(hwnd, hicon);
    unsafe {
        if Shell_NotifyIconW(NIM_ADD, &nid).as_bool() {
            let _ = KillTimer(Some(hwnd), TRAY_RETRY_TIMER_ID);
            true
        } else {
            log!("tray: Shell_NotifyIconW(NIM_ADD) not ready yet, scheduling retry");
            let _ = SetTimer(Some(hwnd), TRAY_RETRY_TIMER_ID, 1000, None);
            false
        }
    }
}

fn delete_tray_icon(hwnd: HWND) {
    let nid = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: TRAY_ICON_ID,
        ..Default::default()
    };
    unsafe {
        let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
    }
}

fn show_context_menu(hwnd: HWND) {
    unsafe {
        let Ok(hmenu) = CreatePopupMenu() else {
            return;
        };
        let _ = AppendMenuW(hmenu, MF_STRING, CMD_SHOW_NOTCH as usize, w!("Show Notch"));
        let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, PCWSTR::null());
        let _ = AppendMenuW(hmenu, MF_STRING, CMD_RESTART as usize, w!("Restart Orbit"));
        let _ = AppendMenuW(hmenu, MF_STRING, CMD_EXIT as usize, w!("Exit Orbit"));

        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);

        // Required by Win32 so clicking outside the popup menu dismisses it immediately
        let _ = SetForegroundWindow(hwnd);
        let cmd = TrackPopupMenuEx(
            hmenu,
            (TPM_RIGHTBUTTON | TPM_RETURNCMD | TPM_NONOTIFY | TPM_LEFTALIGN | TPM_BOTTOMALIGN).0,
            pt.x,
            pt.y,
            hwnd,
            None,
        );
        let _ = PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0));
        let _ = DestroyMenu(hmenu);

        match cmd.0 as u32 {
            CMD_SHOW_NOTCH => {
                SHOW_NOTCH_REQUESTED.store(true, Ordering::SeqCst);
            }
            CMD_RESTART => {
                log!("tray: Restart Orbit requested");
                RESTART_REQUESTED.store(true, Ordering::SeqCst);
                let _ = slint::invoke_from_event_loop(|| {
                    let _ = slint::quit_event_loop();
                });
            }
            CMD_EXIT => {
                log!("tray: Exit Orbit requested");
                RESTART_REQUESTED.store(false, Ordering::SeqCst);
                let _ = slint::invoke_from_event_loop(|| {
                    let _ = slint::quit_event_loop();
                });
            }
            _ => {}
        }
    }
}

unsafe extern "system" fn tray_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let tb_created = TASKBAR_CREATED_MSG.load(Ordering::Relaxed);
    if tb_created != 0 && msg == tb_created {
        unsafe {
            let hinst = GetModuleHandleW(None)
                .map(|h| HINSTANCE(h.0))
                .unwrap_or_default();
            let hicon = load_orbit_icon(hinst);
            add_tray_icon(hwnd, hicon);
        }
        return LRESULT(0);
    }

    match msg {
        WM_TRAYICON => {
            let ev = (lparam.0 & 0xFFFF) as u32;
            match ev {
                WM_RBUTTONUP | WM_CONTEXTMENU => {
                    show_context_menu(hwnd);
                }
                WM_LBUTTONUP => {
                    SHOW_NOTCH_REQUESTED.store(true, Ordering::SeqCst);
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_TIMER if wparam.0 == TRAY_RETRY_TIMER_ID => {
            unsafe {
                let hinst = GetModuleHandleW(None)
                    .map(|h| HINSTANCE(h.0))
                    .unwrap_or_default();
                let hicon = load_orbit_icon(hinst);
                let _ = add_tray_icon(hwnd, hicon);
            }
            LRESULT(0)
        }
        WM_TRAY_SHUTDOWN => {
            delete_tray_icon(hwnd);
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            delete_tray_icon(hwnd);
            unsafe {
                PostQuitMessage(0);
            }
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

fn run_tray_thread() {
    unsafe {
        let hmodule = match GetModuleHandleW(None) {
            Ok(h) => h,
            Err(e) => {
                log!("tray: GetModuleHandleW failed: {e}");
                return;
            }
        };
        let hinstance = HINSTANCE(hmodule.0);

        let tb_msg = RegisterWindowMessageW(w!("TaskbarCreated"));
        TASKBAR_CREATED_MSG.store(tb_msg, Ordering::Relaxed);

        let class_name = w!("OrbitSystemTrayWndClass");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(tray_wnd_proc),
            hInstance: hinstance,
            lpszClassName: class_name,
            ..Default::default()
        };
        RegisterClassW(&wc);

        // Top-level invisible window (not HWND_MESSAGE) so it receives TaskbarCreated broadcasts
        let hwnd = match CreateWindowExW(
            WINDOW_EX_STYLE(0),
            class_name,
            w!("OrbitTray"),
            WS_OVERLAPPED,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(hinstance),
            None,
        ) {
            Ok(h) => h,
            Err(e) => {
                log!("tray: CreateWindowExW failed: {e}");
                return;
            }
        };

        TRAY_HWND.store(hwnd.0 as isize, Ordering::SeqCst);
        let hicon = load_orbit_icon(hinstance);
        add_tray_icon(hwnd, hicon);
        log!("tray: system tray icon initialized");

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        TRAY_HWND.store(0, Ordering::SeqCst);
        delete_tray_icon(hwnd);
        if !hicon.0.is_null() {
            let _ = DestroyIcon(hicon);
        }
    }
}
