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
    CreatePopupMenu, DestroyMenu, GetCursorPos, PostMessageW, SetForegroundWindow, TrackPopupMenuEx,
    SW_SHOWNORMAL, TPM_LEFTALIGN, TPM_RETURNCMD, TPM_RIGHTBUTTON, WM_NULL,
};

pub const CMIC_MASK_UNICODE: u32 = 0x00004000;
pub const CMIC_MASK_PTINVOKE: u32 = 0x20000000;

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
) -> Result<()> {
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

        if cmd.0 > 0 {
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
        Ok(())
    }
}

/// Displays the native Windows Desktop background context menu.
pub fn show_desktop_context_menu(hwnd: HWND, screen_pos: Option<(i32, i32)>) -> Result<()> {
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

        if cmd.0 > 0 {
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
        Ok(())
    }
}
