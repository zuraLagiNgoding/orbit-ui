//! Finding and activating the window that hosts a process tree.
//!
//! AI agent hooks report events through short-lived helper processes
//! (`curl.exe` for Claude Code), and the agent itself (`node`/`claude`) owns
//! no window. The window the user actually sees belongs to an *ancestor*: the
//! terminal (Windows Terminal, classic console) or IDE (VS Code, Cursor,
//! JetBrains) the agent was started from. This module:
//!
//! 1. resolves the process on the other end of a loopback TCP connection,
//! 2. walks its parent chain (guarding against PID reuse),
//! 3. activates the best visible top-level window owned by that chain.

#![allow(dead_code)]

use std::collections::HashMap;

use windows::Win32::Foundation::{CloseHandle, FILETIME, HWND, LPARAM, TRUE};
use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
use windows::Win32::NetworkManagement::IpHelper::{GetExtendedTcpTable, MIB_TCPROW_OWNER_PID, TCP_TABLE_OWNER_PID_ALL};
use windows::Win32::System::Console::{AttachConsole, FreeConsole, GetConsoleWindow};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Threading::{GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_KEYBOARD, KEYBD_EVENT_FLAGS, KEYBDINPUT, KEYEVENTF_KEYUP,
    KEYEVENTF_UNICODE, SendInput, VK_MENU, VK_RETURN,
};
use windows::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, EnumWindows, GA_ROOTOWNER, GW_OWNER, GWL_EXSTYLE, GetAncestor, GetWindow,
    GetWindowLongPtrW, GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindowVisible, SW_RESTORE,
    SW_SHOW, SetForegroundWindow, ShowWindow, WS_EX_TOOLWINDOW,
};
use windows::core::BOOL;

const AF_INET: u32 = 2;
const MAX_CHAIN: usize = 16;

/// Processes that sit at the root of every interactive session; walking past
/// them would only find unrelated windows (e.g. a random Explorer folder).
const CHAIN_STOP: &[&str] = &[
    "explorer.exe", "svchost.exe", "services.exe", "wininit.exe", "winlogon.exe", "sihost.exe",
    "userinit.exe", "smss.exe", "csrss.exe", "system", "orbit.exe",
];

/// PID of the process owning the loopback client socket `127.0.0.1:client_port`
/// that is connected to our listener on `server_port`.
pub fn loopback_peer_pid(client_port: u16, server_port: u16) -> Option<u32> {
    unsafe {
        let mut size = 0u32;
        let _ = GetExtendedTcpTable(None, &mut size, false, AF_INET, TCP_TABLE_OWNER_PID_ALL, 0);
        if size == 0 {
            return None;
        }
        // u32-aligned buffer for MIB_TCPTABLE_OWNER_PID
        let mut buf = vec![0u32; (size as usize).div_ceil(4) + 1];
        if GetExtendedTcpTable(Some(buf.as_mut_ptr() as *mut _), &mut size, false, AF_INET, TCP_TABLE_OWNER_PID_ALL, 0) != 0 {
            return None;
        }
        let count = buf[0] as usize;
        let rows = std::slice::from_raw_parts(buf.as_ptr().add(1) as *const MIB_TCPROW_OWNER_PID, count);
        rows.iter()
            .find(|r| {
                u16::from_be(r.dwLocalPort as u16) == client_port && u16::from_be(r.dwRemotePort as u16) == server_port
            })
            .map(|r| r.dwOwningPid)
            .filter(|&pid| pid != 0)
    }
}

fn creation_time(pid: u32) -> Option<u64> {
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let (mut c, mut e, mut k, mut u) = (FILETIME::default(), FILETIME::default(), FILETIME::default(), FILETIME::default());
        let ok = GetProcessTimes(h, &mut c, &mut e, &mut k, &mut u).is_ok();
        let _ = CloseHandle(h);
        ok.then(|| ((c.dwHighDateTime as u64) << 32) | c.dwLowDateTime as u64)
    }
}

fn process_table() -> HashMap<u32, (u32, String)> {
    let mut map = HashMap::new();
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return map };
        let mut e = PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        if Process32FirstW(snap, &mut e).is_ok() {
            loop {
                let len = e.szExeFile.iter().position(|&c| c == 0).unwrap_or(e.szExeFile.len());
                let name = String::from_utf16_lossy(&e.szExeFile[..len]).to_ascii_lowercase();
                map.insert(e.th32ProcessID, (e.th32ParentProcessID, name));
                if Process32NextW(snap, &mut e).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snap);
    }
    map
}

/// `pid` followed by its live ancestors, nearest first. Stops at session-root
/// processes and at a parent created *after* its child (a recycled PID).
pub fn ancestor_chain(pid: u32) -> Vec<u32> {
    let table = process_table();
    let own = std::process::id();
    let mut chain = Vec::new();
    let mut cur = pid;
    let mut cur_time = creation_time(pid);
    while chain.len() < MAX_CHAIN && cur > 4 && cur != own && !chain.contains(&cur) {
        let Some((parent, name)) = table.get(&cur) else { break };
        if CHAIN_STOP.contains(&name.as_str()) {
            break;
        }
        chain.push(cur);
        let parent_time = creation_time(*parent);
        if let (Some(pt), Some(ct)) = (parent_time, cur_time) {
            if pt > ct {
                break;
            }
        }
        cur = *parent;
        cur_time = parent_time;
    }
    chain
}

fn window_title(hwnd: HWND) -> String {
    let mut buf = [0u16; 512];
    let n = unsafe { GetWindowTextW(hwnd, &mut buf) };
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}

fn is_user_window(hwnd: HWND) -> bool {
    unsafe {
        if !IsWindowVisible(hwnd).as_bool() {
            return false;
        }
        if GetWindow(hwnd, GW_OWNER).is_ok_and(|o| !o.is_invalid()) {
            return false;
        }
        if GetWindowLongPtrW(hwnd, GWL_EXSTYLE) & WS_EX_TOOLWINDOW.0 as isize != 0 {
            return false;
        }
        let mut cloaked = 0u32;
        if DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED, &mut cloaked as *mut _ as *mut _, 4).is_ok() && cloaked != 0 {
            return false;
        }
    }
    !window_title(hwnd).trim().is_empty()
}

/// Visible top-level windows owned by `pid`, in z-order (most recent first).
fn windows_of(pid: u32) -> Vec<HWND> {
    struct Ctx {
        pid: u32,
        out: Vec<HWND>,
    }
    unsafe extern "system" fn cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let ctx = unsafe { &mut *(lparam.0 as *mut Ctx) };
        let mut owner = 0u32;
        unsafe { GetWindowThreadProcessId(hwnd, Some(&mut owner)) };
        if owner == ctx.pid && is_user_window(hwnd) {
            ctx.out.push(hwnd);
        }
        TRUE
    }
    let mut ctx = Ctx { pid, out: Vec::new() };
    unsafe {
        let _ = EnumWindows(Some(cb), LPARAM(&mut ctx as *mut _ as isize));
    }
    ctx.out
}

/// Console window hosting `pid` (classic conhost, or the pseudo-console of a
/// terminal whose root owner is the terminal window). Only attempted when this
/// process has no console of its own, since attaching would replace it.
fn console_window_of(pid: u32) -> Option<HWND> {
    unsafe {
        if !GetConsoleWindow().is_invalid() {
            return None;
        }
        AttachConsole(pid).ok()?;
        let h = GetConsoleWindow();
        let _ = FreeConsole();
        if h.is_invalid() {
            return None;
        }
        let root = GetAncestor(h, GA_ROOTOWNER);
        if !root.is_invalid() && root != h && IsWindowVisible(root).as_bool() {
            Some(root)
        } else if IsWindowVisible(h).as_bool() {
            Some(h)
        } else {
            None
        }
    }
}

/// Brings `hwnd` to the foreground without changing its maximized state.
pub fn activate(hwnd: HWND) -> bool {
    unsafe {
        if IsIconic(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        } else {
            let _ = ShowWindow(hwnd, SW_SHOW);
        }
        if SetForegroundWindow(hwnd).as_bool() {
            return true;
        }
        // Foreground lock: a synthetic Alt tap counts as user input and lifts it.
        let key = |flags: KEYBD_EVENT_FLAGS| INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: VK_MENU, dwFlags: flags, ..Default::default() } },
        };
        let inputs = [key(KEYBD_EVENT_FLAGS(0)), key(KEYEVENTF_KEYUP)];
        SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
        let _ = BringWindowToTop(hwnd);
        SetForegroundWindow(hwnd).as_bool()
    }
}

/// Activates the window hosting the process `chain` (nearest process first).
/// Among several windows of the same process (e.g. multiple VS Code windows)
/// the one whose title mentions `title_hint` wins. Returns true on success.
pub fn focus_process_chain(chain: &[u32], title_hint: &str) -> bool {
    let hint = title_hint.trim().to_lowercase();
    for &pid in chain {
        let wins = windows_of(pid);
        if wins.is_empty() {
            continue;
        }
        let pick = wins
            .iter()
            .copied()
            .find(|&h| !hint.is_empty() && window_title(h).to_lowercase().contains(&hint))
            .unwrap_or(wins[0]);
        crate::log!("focus: activating '{}' (pid {pid})", window_title(pick));
        return activate(pick);
    }
    for &pid in chain {
        if let Some(h) = console_window_of(pid) {
            crate::log!("focus: activating console window '{}' (pid {pid})", window_title(h));
            return activate(h);
        }
    }
    false
}

/// Sends `text` followed by Enter (`VK_RETURN`) to the currently focused window
/// using Unicode `SendInput` events, without modifying the clipboard.
pub fn send_text_and_enter(text: &str) {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return;
    }
    std::thread::sleep(std::time::Duration::from_millis(120));
    let mut inputs: Vec<INPUT> = Vec::with_capacity(trimmed.len() * 2 + 2);
    for unit in trimmed.encode_utf16() {
        inputs.push(INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: Default::default(),
                    wScan: unit,
                    dwFlags: KEYEVENTF_UNICODE,
                    ..Default::default()
                },
            },
        });
        inputs.push(INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: Default::default(),
                    wScan: unit,
                    dwFlags: KEYEVENTF_UNICODE | KEYEVENTF_KEYUP,
                    ..Default::default()
                },
            },
        });
    }
    inputs.push(INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VK_RETURN,
                dwFlags: KEYBD_EVENT_FLAGS(0),
                ..Default::default()
            },
        },
    });
    inputs.push(INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VK_RETURN,
                dwFlags: KEYEVENTF_KEYUP,
                ..Default::default()
            },
        },
    });
    unsafe {
        SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
    }
}
