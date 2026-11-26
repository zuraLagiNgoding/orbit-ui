//! Native Windows Shell Context Menu integration.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use windows::core::{Interface, PCSTR, PCWSTR, Result};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::UI::Shell::{
    CMF_NORMAL, CMINVOKECOMMANDINFOEX,
    IContextMenu, IContextMenu2, IContextMenu3, IShellFolder,
    SHBindToParent, SHGetDesktopFolder, SHParseDisplayName,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, DestroyMenu, GetCursorPos, HMENU, InsertMenuW, MENU_ITEM_FLAGS,
    MF_BYPOSITION, MF_CHECKED, MF_GRAYED, MF_POPUP, MF_SEPARATOR, MF_STRING, PostMessageW,
    SetForegroundWindow, TrackPopupMenuEx, SW_SHOWNORMAL, TPM_LEFTALIGN, TPM_RETURNCMD,
    TPM_RIGHTBUTTON, WM_NULL,
};

pub const CMIC_MASK_UNICODE: u32 = 0x00004000;
pub const CMIC_MASK_PTINVOKE: u32 = 0x20000000;

/// Shell verbs are queried into the id range `1..=0x7FFF`; launcher-defined
/// items use ids at or above this base so the two never collide.
pub const CUSTOM_CMD_BASE: u32 = 0x8000;

/// A launcher-defined entry inserted at the top of a context menu.
#[derive(Clone, Debug)]
pub enum MenuEntry {
    Item { id: u32, label: String, checked: bool, enabled: bool },
    Separator,
    Submenu { label: String, items: Vec<MenuEntry> },
}

impl MenuEntry {
    pub fn item(id: u32, label: &str) -> Self {
        MenuEntry::Item { id, label: label.to_string(), checked: false, enabled: true }
    }

    pub fn check(id: u32, label: &str, checked: bool) -> Self {
        MenuEntry::Item { id, label: label.to_string(), checked, enabled: true }
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Builds a standalone popup menu holding `entries`. Ownership of the
/// returned menu passes to the caller (or to the parent menu it is attached to).
unsafe fn build_popup(entries: &[MenuEntry]) -> Result<HMENU> {
    unsafe {
        let menu = CreatePopupMenu()?;
        for e in entries {
            match e {
                MenuEntry::Item { id, label, checked, enabled } => {
                    let mut flags: MENU_ITEM_FLAGS = MF_STRING;
                    if *checked {
                        flags |= MF_CHECKED;
                    }
                    if !*enabled {
                        flags |= MF_GRAYED;
                    }
                    let w = wide(label);
                    AppendMenuW(menu, flags, *id as usize, PCWSTR(w.as_ptr()))?;
                }
                MenuEntry::Separator => {
                    AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null())?;
                }
                MenuEntry::Submenu { label, items } => {
                    let sub = build_popup(items)?;
                    let w = wide(label);
                    AppendMenuW(menu, MF_STRING | MF_POPUP, sub.0 as usize, PCWSTR(w.as_ptr()))?;
                }
            }
        }
        Ok(menu)
    }
}

/// Inserts `entries` (plus a trailing separator) at the very top of `hmenu`.
unsafe fn prepend_entries(hmenu: HMENU, entries: &[MenuEntry]) -> Result<()> {
    if entries.is_empty() {
        return Ok(());
    }
    unsafe {
        InsertMenuW(hmenu, 0, MF_BYPOSITION | MF_SEPARATOR, 0, PCWSTR::null())?;
        for e in entries.iter().rev() {
            match e {
                MenuEntry::Item { id, label, checked, enabled } => {
                    let mut flags = MF_BYPOSITION | MF_STRING;
                    if *checked {
                        flags |= MF_CHECKED;
                    }
                    if !*enabled {
                        flags |= MF_GRAYED;
                    }
                    let w = wide(label);
                    InsertMenuW(hmenu, 0, flags, *id as usize, PCWSTR(w.as_ptr()))?;
                }
                MenuEntry::Separator => {
                    InsertMenuW(hmenu, 0, MF_BYPOSITION | MF_SEPARATOR, 0, PCWSTR::null())?;
                }
                MenuEntry::Submenu { label, items } => {
                    let sub = build_popup(items)?;
                    let w = wide(label);
                    InsertMenuW(hmenu, 0, MF_BYPOSITION | MF_STRING | MF_POPUP, sub.0 as usize, PCWSTR(w.as_ptr()))?;
                }
            }
        }
        Ok(())
    }
}

fn cursor_or(screen_pos: Option<(i32, i32)>) -> Result<(i32, i32)> {
    match screen_pos {
        Some(p) => Ok(p),
        None => {
            let mut pt = POINT::default();
            unsafe { GetCursorPos(&mut pt)? };
            Ok((pt.x, pt.y))
        }
    }
}

/// Shows a menu made only of launcher-defined `entries`. Returns the chosen
/// item id, if any.
pub fn show_custom_menu(hwnd: HWND, entries: &[MenuEntry], screen_pos: Option<(i32, i32)>) -> Result<Option<u32>> {
    unsafe {
        let hmenu = build_popup(entries)?;
        let (x, y) = cursor_or(screen_pos)?;
        let _ = SetForegroundWindow(hwnd);
        let cmd = TrackPopupMenuEx(hmenu, (TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_LEFTALIGN).0, x, y, hwnd, None);
        let _ = PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0));
        let _ = DestroyMenu(hmenu);
        Ok(if cmd.0 > 0 { Some(cmd.0 as u32) } else { None })
    }
}

thread_local! {
    static ACTIVE_MENU: RefCell<Option<IContextMenu>> = const { RefCell::new(None) };
}

pub fn set_active_menu(cm: Option<IContextMenu>) {
    ACTIVE_MENU.with(|cell| {
        *cell.borrow_mut() = cm;
    });
}

pub fn handle_menu_message(msg: u32, wparam: WPARAM, lparam: LPARAM) -> Option<LRESULT> {
    ACTIVE_MENU.with(|cell| {
        if let Some(cm) = cell.borrow().as_ref() {
            unsafe {
                if let Ok(cm3) = cm.cast::<IContextMenu3>() {
                    let mut result = LRESULT(0);
                    if cm3.HandleMenuMsg2(msg, wparam, lparam, Some(&mut result)).is_ok() {
                        return Some(result);
                    }
                } else if let Ok(cm2) = cm.cast::<IContextMenu2>() {
                    if cm2.HandleMenuMsg(msg, wparam, lparam).is_ok() {
                        return Some(LRESULT(0));
                    }
                }
            }
        }
        None
    })
}

/// Normalizes a file path for Windows Shell APIs.
///
/// Strips surrounding quotes, strips any `\\?\` verbatim prefix (which `SHParseDisplayName` rejects
/// with `0x80070057` E_INVALIDARG), normalizes slashes to backslashes, and resolves relative paths
/// without calling `canonicalize()` (which re-adds `\\?\`).
pub fn normalize_file_path(path: &Path) -> PathBuf {
    let raw = path.to_string_lossy();
    let unquoted = raw.trim().trim_matches('"');
    let clean = if let Some(stripped) = unquoted.strip_prefix(r"\\?\") {
        stripped
    } else {
        unquoted
    };
    let normalized = clean.replace('/', "\\");
    let p = PathBuf::from(normalized);
    if p.is_relative() {
        if let Ok(cwd) = std::env::current_dir() {
            return cwd.join(p);
        }
    }
    p
}

/// Displays the native Windows Shell context menu for a specific file or shortcut (`.exe` or `.lnk`).
pub fn show_file_context_menu(
    hwnd: HWND,
    path: &Path,
    args: Option<&str>,
    working_dir: Option<&str>,
    screen_pos: Option<(i32, i32)>,
    extra: &[MenuEntry],
) -> Result<Option<u32>> {
    let normalized_path = normalize_file_path(path);
    let path_str = normalized_path.to_string_lossy();
    let mut wide: Vec<u16> = path_str.encode_utf16().collect();
    wide.push(0);

    let mut args_wide: Vec<u16> = args.unwrap_or("").encode_utf16().collect();
    args_wide.push(0);

    let working_dir_norm = working_dir.map(|d| normalize_file_path(Path::new(d)));
    let mut dir_wide: Vec<u16> = working_dir_norm
        .as_ref()
        .map(|p| p.to_string_lossy().encode_utf16().collect::<Vec<u16>>())
        .unwrap_or_default();
    dir_wide.push(0);

    unsafe {
        let mut pidl = std::ptr::null_mut();
        SHParseDisplayName(PCWSTR(wide.as_ptr()), None, &mut pidl, 0, None)?;

        let mut child_pidl = std::ptr::null_mut();
        let parent_folder: IShellFolder = SHBindToParent(pidl, Some(&mut child_pidl))?;

        let child_slice = [child_pidl as *const _];
        let context_menu: IContextMenu = parent_folder.GetUIObjectOf(hwnd, &child_slice, None)?;

        let hmenu = CreatePopupMenu()?;
        context_menu.QueryContextMenu(
            hmenu,
            0,
            1,
            0x7FFF,
            CMF_NORMAL,
        ).ok()?;
        prepend_entries(hmenu, extra)?;

        let (x, y) = match screen_pos {
            Some((x, y)) => (x, y),
            None => {
                let mut pt = POINT::default();
                GetCursorPos(&mut pt)?;
                (pt.x, pt.y)
            }
        };

        let _ = SetForegroundWindow(hwnd);
        set_active_menu(Some(context_menu.clone()));

        let cmd = TrackPopupMenuEx(
            hmenu,
            (TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_LEFTALIGN).0,
            x,
            y,
            hwnd,
            None,
        );

        set_active_menu(None);
        let _ = PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0));

        let mut custom = None;
        if cmd.0 as u32 >= CUSTOM_CMD_BASE {
            custom = Some(cmd.0 as u32);
        } else if cmd.0 > 0 {
            let verb_id = (cmd.0 - 1) as usize;
            let mut info = CMINVOKECOMMANDINFOEX::default();
            info.cbSize = std::mem::size_of::<CMINVOKECOMMANDINFOEX>() as u32;
            info.fMask = CMIC_MASK_UNICODE | CMIC_MASK_PTINVOKE;
            info.hwnd = hwnd;
            info.lpVerb = PCSTR(verb_id as *const u8);
            info.lpVerbW = PCWSTR(verb_id as *const u16);
            if let Some(a) = args {
                if !a.trim().is_empty() {
                    info.lpParametersW = PCWSTR(args_wide.as_ptr());
                }
            }
            if working_dir_norm.is_some() {
                info.lpDirectoryW = PCWSTR(dir_wide.as_ptr());
            }
            info.nShow = SW_SHOWNORMAL.0 as i32;
            info.ptInvoke = POINT { x, y };
            let _ = context_menu.InvokeCommand(&info as *const _ as *const _);
        }

        let _ = DestroyMenu(hmenu);
        CoTaskMemFree(Some(pidl as *const _));
        Ok(custom)
    }
}

/// Displays the native Windows Desktop background context menu.
pub fn show_desktop_context_menu(hwnd: HWND, screen_pos: Option<(i32, i32)>, extra: &[MenuEntry]) -> Result<Option<u32>> {
    unsafe {
        let desktop: IShellFolder = SHGetDesktopFolder()?;
        let context_menu: IContextMenu = desktop.CreateViewObject(hwnd)?;

        let hmenu = CreatePopupMenu()?;
        context_menu.QueryContextMenu(
            hmenu,
            0,
            1,
            0x7FFF,
            CMF_NORMAL,
        ).ok()?;
        prepend_entries(hmenu, extra)?;

        let (x, y) = match screen_pos {
            Some((x, y)) => (x, y),
            None => {
                let mut pt = POINT::default();
                GetCursorPos(&mut pt)?;
                (pt.x, pt.y)
            }
        };

        let _ = SetForegroundWindow(hwnd);
        set_active_menu(Some(context_menu.clone()));

        let cmd = TrackPopupMenuEx(
            hmenu,
            (TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_LEFTALIGN).0,
            x,
            y,
            hwnd,
            None,
        );

        set_active_menu(None);
        let _ = PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0));

        let mut custom = None;
        if cmd.0 as u32 >= CUSTOM_CMD_BASE {
            custom = Some(cmd.0 as u32);
        } else if cmd.0 > 0 {
            let verb_id = (cmd.0 - 1) as usize;
            let mut info = CMINVOKECOMMANDINFOEX::default();
            info.cbSize = std::mem::size_of::<CMINVOKECOMMANDINFOEX>() as u32;
            info.fMask = CMIC_MASK_UNICODE | CMIC_MASK_PTINVOKE;
            info.hwnd = hwnd;
            info.lpVerb = PCSTR(verb_id as *const u8);
            info.lpVerbW = PCWSTR(verb_id as *const u16);
            info.nShow = SW_SHOWNORMAL.0 as i32;
            info.ptInvoke = POINT { x, y };
            let _ = context_menu.InvokeCommand(&info as *const _ as *const _);
        }

        let _ = DestroyMenu(hmenu);
        Ok(custom)
    }
}

/// True while either Shift key is held (Shift + right-click opens the full shell menu).
pub fn is_shift_down() -> bool {
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, VK_SHIFT};
    unsafe { GetKeyState(VK_SHIFT.0 as i32) < 0 }
}

/// Current cursor position in screen coordinates.
pub fn cursor_pos() -> Option<(i32, i32)> {
    cursor_or(None).ok()
}

/// True for a target that exists as a file on disk (not a `shell:AppsFolder` item).
pub fn is_file_target(target: &str) -> bool {
    !target.starts_with("shell:") && Path::new(target).exists()
}

/// Runs a shell verb (`"runas"`, `"properties"`, `"open"`, ...) on `file`.
pub fn shell_verb(hwnd: HWND, file: &str, verb: &str, args: Option<&str>, dir: Option<&str>) -> Result<()> {
    use windows::Win32::UI::Shell::{SEE_MASK_INVOKEIDLIST, SHELLEXECUTEINFOW, ShellExecuteExW};
    let file_w = wide(file);
    let verb_w = wide(verb);
    let args_w = args.filter(|a| !a.trim().is_empty()).map(wide);
    let dir_w = dir.filter(|d| !d.trim().is_empty()).map(wide);
    let mut info = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: if verb == "properties" { SEE_MASK_INVOKEIDLIST } else { Default::default() },
        hwnd,
        lpVerb: PCWSTR(verb_w.as_ptr()),
        lpFile: PCWSTR(file_w.as_ptr()),
        lpParameters: args_w.as_ref().map_or(PCWSTR::null(), |a| PCWSTR(a.as_ptr())),
        lpDirectory: dir_w.as_ref().map_or(PCWSTR::null(), |d| PCWSTR(d.as_ptr())),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    unsafe { ShellExecuteExW(&mut info) }
}

/// Opens Explorer with `file` selected.
pub fn open_file_location(file: &str) {
    let norm = normalize_file_path(Path::new(file));
    let _ = std::process::Command::new("explorer.exe")
        .arg(format!("/select,{}", norm.display()))
        .spawn();
}
