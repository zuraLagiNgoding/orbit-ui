//! Application discovery, icon extraction and launching.
//!
//! Apps are enumerated from the shell's `AppsFolder` (FOLDERID_AppsFolder),
//! which is the same source the Start menu's "All apps" list uses. It covers
//! classic Win32 shortcuts and packaged (Store/UWP) apps alike, and every item
//! can be launched through its parsing name.

use std::collections::HashSet;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use windows::Win32::Foundation::SIZE;
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, DIB_RGB_COLORS, DeleteDC,
    DeleteObject, GetDIBits, GetObjectW, HBITMAP, HGDIOBJ,
};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoCreateInstance,
    CoInitializeEx, CoTaskMemFree, CoUninitialize, IPersistFile, STGM_READ,
};
use windows::Win32::UI::Shell::{
    BHID_EnumItems, Common::COMDLG_FILTERSPEC, FOLDERID_AppsFolder, FileOpenDialog,
    IEnumShellItems, IFileOpenDialog, IShellItem, IShellItemImageFactory, IShellLinkW,
    KF_FLAG_DEFAULT, SEE_MASK_FLAG_NO_UI, SEE_MASK_IDLIST, SHCreateItemFromParsingName,
    SHELLEXECUTEINFOW, SHGetIDListFromObject, SHGetKnownFolderItem, SIGDN, SIGDN_FILESYSPATH,
    SIGDN_NORMALDISPLAY, SIGDN_PARENTRELATIVEPARSING, SIIGBF_ICONONLY, ShellExecuteExW, ShellLink,
    FOS_FILEMUSTEXIST,
};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::{HSTRING, Interface, PCWSTR};

use crate::config::AppRecord;
use crate::log;

/// Requested icon edge length in physical pixels. 192 px stays crisp for an
/// 84 px logical icon up to 225 % display scaling.
const ICON_PX: i32 = 192;

/// RGBA8 (straight alpha) pixels; `Send` so it can cross threads.
pub struct IconData {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

#[derive(Clone)]
pub struct AppPayload {
    pub id: String,
    pub name: String,
    pub icon: Option<Arc<IconData>>,
    pub full_bleed: bool,
}

pub(crate) struct ComGuard;
impl ComGuard {
    pub(crate) fn init() -> Option<Self> {
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) }
            .ok()
            .ok()
            .map(|()| ComGuard)
    }
}
impl Drop for ComGuard {
    fn drop(&mut self) {
        unsafe { CoUninitialize() };
    }
}

/// Background worker: emits app lists through `send` as they become available
/// (cache → discovered names → names with fresh icons) and updates the cache.
#[allow(dead_code)]
pub fn refresh_worker(send: impl Fn(Vec<AppPayload>)) {
    let started = std::time::Instant::now();
    let cached = crate::cache::load();
    if !cached.is_empty() {
        log!("cache: {} apps loaded in {:?}", cached.len(), started.elapsed());
        send(cached.clone());
    }

    let Some(_com) = ComGuard::init() else {
        log!("discovery: CoInitializeEx failed");
        return;
    };

    let items = match enumerate() {
        Ok(items) => items,
        Err(e) => {
            log!("discovery: failed to enumerate AppsFolder: {e}");
            return;
        }
    };
    log!("discovery: {} apps found in {:?}", items.len(), started.elapsed());

    let cached_icon = |id: &str| cached.iter().find(|c| c.id == id).map(|c| (c.icon.clone(), c.full_bleed));
    let mut list: Vec<AppPayload> = items
        .iter()
        .map(|(id, name, _)| {
            let (icon, full_bleed) = cached_icon(id).unwrap_or((None, false));
            AppPayload { id: id.clone(), name: name.clone(), icon, full_bleed }
        })
        .collect();

    let same_as_cache = list.len() == cached.len()
        && list.iter().zip(&cached).all(|(a, b)| a.id == b.id && a.name == b.name);
    if !same_as_cache {
        send(list.clone());
    }

    // Extract fresh icons (icons can change when apps update).
    let progressive = cached.is_empty();
    for n in 0..list.len() {
        match extract_icon(&items[n].2) {
            Ok((icon, full_bleed)) => {
                list[n].icon = Some(Arc::new(icon));
                list[n].full_bleed = full_bleed;
            }
            Err(e) => log!("icon: {} -> {e}", list[n].name),
        }
        if progressive && (n + 1) % 24 == 0 {
            send(list.clone());
        }
    }
    log!("discovery: icons extracted in {:?}", started.elapsed());
    send(list.clone());
    crate::cache::save(&list);
}

pub(crate) fn display_name(item: &IShellItem, kind: SIGDN) -> windows::core::Result<String> {
    unsafe {
        let p = item.GetDisplayName(kind)?;
        let s = p.to_string().unwrap_or_default();
        CoTaskMemFree(Some(p.0 as _));
        Ok(s)
    }
}

/// Non-app entries that commonly appear in "All apps".
pub(crate) fn is_noise(name: &str, id: &str) -> bool {
    let n = name.to_lowercase();
    let i = id.to_lowercase();

    // CLSID virtual namespaces (e.g. ::{645FF040...} Recycle Bin) and Run dialog
    if i.starts_with("::{") || id.contains("RunDialog") {
        return true;
    }

    // Windows Management Consoles (.msc) like Services, Event Viewer
    if i.ends_with(".msc") {
        return true;
    }

    // Common non-app files or web URLs
    const EXTS: &[&str] = &[".url", ".txt", ".chm", ".pdf", ".htm", ".html", ".rtf", ".md", ".ini", ".log"];
    if EXTS.iter().any(|e| i.ends_with(e)) || i.starts_with("http://") || i.starts_with("https://") {
        return true;
    }

    // Common utility keywords anywhere in name
    const CONTAINS: &[&str] = &[
        "uninstall", "readme", "read me", "release notes", "documentation", "manual",
        "license", "website", "help", "changelog", "what's new", "tutorial", "verifier",
        "htdocs folder", "command line client", "troubleshooter",
    ];
    if CONTAINS.iter().any(|w| n.contains(w)) {
        return true;
    }

    // Secondary actions / setup prefixes
    const PREFIXES: &[&str] = &[
        "about ", "configure ", "check for update", "reset ", "samples", "saves",
        "telemetry ", "install additional ", "import ", "export ", "batch standards",
        "debuggable package", "unload kernel", "switch to ",
    ];
    if PREFIXES.iter().any(|p| n.starts_with(p)) {
        return true;
    }

    // Suffix duplicates like " (1)", " (2)" created by duplicate shortcuts
    let trimmed = n.trim_end();
    if let Some(open) = trimmed.rfind(" (") {
        if trimmed.ends_with(')') {
            let inner = &trimmed[open + 2..trimmed.len() - 1];
            if !inner.is_empty() && inner.chars().all(|c| c.is_ascii_digit()) {
                return true;
            }
        }
    }

    false
}

fn enumerate() -> windows::core::Result<Vec<(String, String, IShellItem)>> {
    let mut out = Vec::new();
    let mut seen_names = HashSet::new();
    let mut seen_ids = HashSet::new();
    unsafe {
        let folder: IShellItem = SHGetKnownFolderItem(&FOLDERID_AppsFolder, KF_FLAG_DEFAULT, None)?;
        let items: IEnumShellItems = folder.BindToHandler(None, &BHID_EnumItems)?;
        loop {
            let mut batch: [Option<IShellItem>; 1] = [None];
            let mut fetched = 0u32;
            if items.Next(&mut batch, Some(&mut fetched)).is_err() || fetched == 0 {
                break;
            }
            let Some(item) = batch[0].take() else { break };
            let (Ok(name), Ok(id)) =
                (display_name(&item, SIGDN_NORMALDISPLAY), display_name(&item, SIGDN_PARENTRELATIVEPARSING))
            else {
                continue;
            };
            if name.trim().is_empty() || id.is_empty() || is_noise(&name, &id) {
                continue;
            }
            if !seen_ids.insert(id.clone()) || !seen_names.insert(name.to_lowercase()) {
                continue;
            }
            out.push((id, name, item));
        }
    }
    out.sort_by_key(|(_, name, _)| name.to_lowercase());
    Ok(out)
}

pub(crate) fn extract_icon_sized(item: &IShellItem, size_px: i32) -> windows::core::Result<(IconData, bool)> {
    unsafe {
        let factory: IShellItemImageFactory = item.cast()?;
        let hbm = factory.GetImage(SIZE { cx: size_px, cy: size_px }, SIIGBF_ICONONLY)?;
        let result = hbitmap_to_rgba(hbm);
        let _ = DeleteObject(HGDIOBJ(hbm.0));
        let mut icon = result.ok_or_else(|| windows::core::Error::from_win32())?;
        let full_bleed = is_full_bleed(&icon);
        if !full_bleed {
            icon = trim_to_content(icon);
        }
        Ok((icon, full_bleed))
    }
}

pub(crate) fn extract_icon(item: &IShellItem) -> windows::core::Result<(IconData, bool)> {
    extract_icon_sized(item, ICON_PX)
}

unsafe fn hbitmap_to_rgba(hbm: HBITMAP) -> Option<IconData> {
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
                biHeight: -h, // top-down
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut px = vec![0u8; (w * h * 4) as usize];
        let dc = CreateCompatibleDC(None);
        let lines = GetDIBits(dc, hbm, 0, h as u32, Some(px.as_mut_ptr() as *mut _), &mut bmi, DIB_RGB_COLORS);
        let _ = DeleteDC(dc);
        if lines == 0 {
            return None;
        }

        // Shell bitmaps are BGRA, usually premultiplied. Bitmaps without an
        // alpha channel report alpha = 0 everywhere: treat them as opaque.
        let has_alpha = px.chunks_exact(4).any(|p| p[3] != 0);
        let premultiplied = has_alpha && px.chunks_exact(4).all(|p| p[0] <= p[3] && p[1] <= p[3] && p[2] <= p[3]);
        for p in px.chunks_exact_mut(4) {
            let (b, g, r) = (p[0], p[1], p[2]);
            let a = if has_alpha { p[3] } else { 255 };
            let un = |c: u8| -> u8 {
                if premultiplied && a > 0 && a < 255 {
                    ((c as u32 * 255 + a as u32 / 2) / a as u32).min(255) as u8
                } else {
                    c
                }
            };
            p[0] = un(r);
            p[1] = un(g);
            p[2] = un(b);
            p[3] = a;
        }
        Some(IconData { width: w as u32, height: h as u32, rgba: px })
    }
}

/// Opaque square artwork (corners filled) → render edge-to-edge, clipped to
/// the rounded square, like a native iPadOS icon.
fn is_full_bleed(icon: &IconData) -> bool {
    let (w, h) = (icon.width as usize, icon.height as usize);
    let inset_x = w * 8 / 100;
    let inset_y = h * 8 / 100;
    let alpha = |x: usize, y: usize| icon.rgba[(y * w + x) * 4 + 3];
    [(inset_x, inset_y), (w - 1 - inset_x, inset_y), (inset_x, h - 1 - inset_y), (w - 1 - inset_x, h - 1 - inset_y)]
        .iter()
        .all(|&(x, y)| alpha(x, y) > 230)
}

/// Crop transparent padding to a centred square so that every icon has the
/// same optical size on its plate (packaged apps ship with large padding).
fn trim_to_content(icon: IconData) -> IconData {
    let (w, h) = (icon.width as usize, icon.height as usize);
    let (mut x0, mut y0, mut x1, mut y1) = (w, h, 0usize, 0usize);
    for y in 0..h {
        for x in 0..w {
            if icon.rgba[(y * w + x) * 4 + 3] > 16 {
                x0 = x0.min(x);
                y0 = y0.min(y);
                x1 = x1.max(x);
                y1 = y1.max(y);
            }
        }
    }
    if x0 > x1 || y0 > y1 {
        return icon; // fully transparent
    }
    let side = (x1 - x0 + 1).max(y1 - y0 + 1);
    if side >= w.min(h) * 95 / 100 {
        return icon; // already tight
    }
    let cx = (x0 + x1 + 1) / 2;
    let cy = (y0 + y1 + 1) / 2;
    let sx = cx as isize - side as isize / 2;
    let sy = cy as isize - side as isize / 2;
    let mut out = vec![0u8; side * side * 4];
    for y in 0..side {
        for x in 0..side {
            let (srcx, srcy) = (sx + x as isize, sy + y as isize);
            if srcx >= 0 && srcy >= 0 && (srcx as usize) < w && (srcy as usize) < h {
                let s = (srcy as usize * w + srcx as usize) * 4;
                let d = (y * side + x) * 4;
                out[d..d + 4].copy_from_slice(&icon.rgba[s..s + 4]);
            }
        }
    }
    IconData { width: side as u32, height: side as u32, rgba: out }
}

pub fn extract_icon_from_path_sized(path: &Path, size_px: i32) -> windows::core::Result<(IconData, bool)> {
    let _com = ComGuard::init();
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
    unsafe {
        let item: IShellItem = SHCreateItemFromParsingName(PCWSTR(wide.as_ptr()), None)?;
        extract_icon_sized(&item, size_px)
    }
}

pub fn extract_icon_from_path(path: &Path) -> windows::core::Result<(IconData, bool)> {
    extract_icon_from_path_sized(path, ICON_PX)
}

pub struct ShortcutInfo {
    pub target_path: PathBuf,
    pub arguments: String,
    pub working_dir: PathBuf,
    pub description: String,
}

pub fn resolve_shortcut(path: &Path) -> ShortcutInfo {
    let _com = ComGuard::init();
    unsafe {
        if let Ok(link) = CoCreateInstance::<_, IShellLinkW>(&ShellLink, None, CLSCTX_INPROC_SERVER) {
            if let Ok(persist) = link.cast::<IPersistFile>() {
                let wide: Vec<u16> = path.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
                if persist.Load(PCWSTR(wide.as_ptr()), STGM_READ).is_ok() {
                    let mut target_buf = [0u16; 1024];
                    let _ = link.GetPath(&mut target_buf, std::ptr::null_mut(), 0);
                    let target_str = String::from_utf16_lossy(&target_buf);
                    let target_trimmed = target_str.trim_matches('\0').trim();

                    let mut args_buf = [0u16; 1024];
                    let _ = link.GetArguments(&mut args_buf);
                    let args_str = String::from_utf16_lossy(&args_buf);

                    let mut dir_buf = [0u16; 1024];
                    let _ = link.GetWorkingDirectory(&mut dir_buf);
                    let dir_str = String::from_utf16_lossy(&dir_buf);

                    let mut desc_buf = [0u16; 1024];
                    let _ = link.GetDescription(&mut desc_buf);
                    let desc_str = String::from_utf16_lossy(&desc_buf);

                    let target_path = if !target_trimmed.is_empty() {
                        PathBuf::from(target_trimmed)
                    } else {
                        path.to_path_buf()
                    };

                    return ShortcutInfo {
                        target_path,
                        arguments: args_str.trim_matches('\0').trim().to_string(),
                        working_dir: PathBuf::from(dir_str.trim_matches('\0').trim()),
                        description: desc_str.trim_matches('\0').trim().to_string(),
                    };
                }
            }
        }
    }
    ShortcutInfo {
        target_path: path.to_path_buf(),
        arguments: String::new(),
        working_dir: PathBuf::new(),
        description: String::new(),
    }
}

#[allow(dead_code)]
pub fn pick_application_file(owner: windows::Win32::Foundation::HWND) -> Option<PathBuf> {
    let _com = ComGuard::init();
    unsafe {
        let dialog: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let filter = [
            COMDLG_FILTERSPEC {
                pszName: windows::core::w!("Applications & Shortcuts (*.exe, *.lnk)"),
                pszSpec: windows::core::w!("*.exe;*.lnk"),
            },
            COMDLG_FILTERSPEC {
                pszName: windows::core::w!("All Files (*.*)"),
                pszSpec: windows::core::w!("*.*"),
            },
        ];
        let _ = dialog.SetFileTypes(&filter);
        let _ = dialog.SetTitle(windows::core::w!("Select Application or Shortcut"));
        let _ = dialog.SetOptions(FOS_FILEMUSTEXIST);
        if dialog.Show(Some(owner)).is_ok() {
            let item = dialog.GetResult().ok()?;
            let p = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
            let s = p.to_string().ok()?;
            CoTaskMemFree(Some(p.0 as _));
            let path = PathBuf::from(s);
            if path.exists() {
                return Some(path);
            }
        }
    }
    None
}

/// Strips trailing `.lnk` or `.exe` extensions (case-insensitive) and `" - Shortcut"` suffixes.
pub fn strip_file_extensions_and_shortcut_suffix(raw: &str) -> String {
    let mut s = raw.trim().to_string();
    loop {
        let lower = s.to_lowercase();
        if lower.ends_with(".lnk") && s.len() > 4 {
            s.truncate(s.len() - 4);
            s = s.trim_end().to_string();
        } else if lower.ends_with(".exe") && s.len() > 4 {
            s.truncate(s.len() - 4);
            s = s.trim_end().to_string();
        } else if lower.ends_with(" - shortcut") && s.len() > 11 {
            s.truncate(s.len() - 11);
            s = s.trim_end().to_string();
        } else {
            break;
        }
    }
    s
}

/// Resolves a clean user-facing application name from a `.lnk` shortcut path.
/// Uses the shortcut filename without `.lnk` (never the shortcut's internal comment/description).
pub fn resolve_shortcut_display_name(path: &Path) -> String {
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    let cleaned = strip_file_extensions_and_shortcut_suffix(&stem);
    if cleaned.is_empty() {
        "Application".to_string()
    } else {
        cleaned
    }
}

/// Resolves a clean user-facing application name from an `.exe` path as a fallback.
/// Uses the executable filename without `.exe` (never the executable's FileDescription metadata).
pub fn resolve_executable_display_name(path: &Path) -> String {
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    let cleaned = strip_file_extensions_and_shortcut_suffix(&stem);
    if cleaned.is_empty() {
        "Application".to_string()
    } else {
        cleaned
    }
}

/// Resolves a clean user-facing application name for a packaged / Windows Shell application.
pub fn resolve_packaged_display_name(shell_name: &str) -> String {
    let mut s = strip_file_extensions_and_shortcut_suffix(shell_name);
    // Strip descriptive tagline if formatted like "App Name - Long Descriptive Comment."
    if let Some(idx) = s.find(" - ") {
        let prefix = s[..idx].trim();
        let suffix = s[idx + 3..].trim();
        if !prefix.is_empty() && (suffix.len() > 24 || suffix.ends_with('.')) {
            s = prefix.to_string();
        }
    }
    if s.is_empty() {
        "Application".to_string()
    } else {
        s
    }
}

/// Resolves a clean user-facing application name from installed application metadata (e.g. Registry DisplayName).
/// Strips architecture suffixes like `(64-bit)` / `(x64)` and dotted version strings like `24.08` or `v1.2.3`.
pub fn resolve_installed_display_name(raw_display_name: &str) -> String {
    let mut s = strip_file_extensions_and_shortcut_suffix(raw_display_name);

    // Strip descriptive tagline if formatted like "App Name - Long Descriptive Comment."
    if let Some(idx) = s.find(" - ") {
        let prefix = s[..idx].trim();
        let suffix = s[idx + 3..].trim();
        if !prefix.is_empty() && (suffix.len() > 24 || suffix.ends_with('.')) {
            s = prefix.to_string();
        }
    }

    // Repeatedly strip trailing parenthesized architecture / locale tags like "(x64)", "(64-bit)", "(x64 en-US)"
    loop {
        let trimmed = s.trim_end();
        if trimmed.ends_with(')') {
            if let Some(open) = trimmed.rfind(" (") {
                let inner = trimmed[open + 2..trimmed.len() - 1].to_lowercase();
                let is_arch_or_meta = inner.contains("64-bit")
                    || inner.contains("32-bit")
                    || inner.contains("64bit")
                    || inner.contains("32bit")
                    || inner == "x64"
                    || inner == "x86"
                    || inner == "arm64"
                    || inner.starts_with("x64 ")
                    || inner.starts_with("x86 ")
                    || inner.contains("user")
                    || inner.contains("machine");
                if is_arch_or_meta && open > 0 {
                    s = trimmed[..open].trim_end().to_string();
                    continue;
                }
            }
        }
        break;
    }

    // Strip trailing standalone architecture token (" x64", " x86", " 64-bit", " 32-bit")
    for suffix in [" 64-bit", " 32-bit", " x64", " x86"] {
        if s.len() > suffix.len() && s.to_lowercase().ends_with(suffix) {
            let new_len = s.len() - suffix.len();
            s.truncate(new_len);
            s = s.trim_end().to_string();
        }
    }

    // Strip trailing dotted version token (e.g., " 24.08", " v2.47.1", " version 1.2.3")
    for ver_word in [" version ", " ver "] {
        if let Some(idx) = s.to_lowercase().rfind(ver_word) {
            let tail = s[idx + ver_word.len()..].trim();
            if tail.chars().next().is_some_and(|c| c.is_ascii_digit() || c == 'v' || c == 'V') {
                let prefix = s[..idx].trim();
                if !prefix.is_empty() {
                    s = prefix.to_string();
                }
            }
        }
    }
    if let Some(last_space) = s.rfind(' ') {
        let prefix = s[..last_space].trim();
        let token = s[last_space + 1..].trim();
        let token_no_v = token.strip_prefix('v').or_else(|| token.strip_prefix('V')).unwrap_or(token);
        if !prefix.is_empty()
            && token_no_v.contains('.')
            && token_no_v.chars().next().is_some_and(|c| c.is_ascii_digit())
            && token_no_v.chars().all(|c| c.is_ascii_digit() || c == '.' || c == '-' || c == '_')
        {
            s = prefix.to_string();
        }
    }

    if s.is_empty() {
        "Application".to_string()
    } else {
        s
    }
}

pub fn add_from_path(path: &Path, group_id: Option<String>) -> Result<AppRecord, String> {
    let _com = ComGuard::init();
    if !path.exists() {
        return Err(format!("File does not exist: {}", path.display()));
    }
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_lowercase();
    if ext != "exe" && ext != "lnk" {
        return Err("Selected file is not an executable (.exe) or shortcut (.lnk)".to_string());
    }

    let is_lnk = ext == "lnk";
    let shortcut_info = if is_lnk {
        resolve_shortcut(path)
    } else {
        ShortcutInfo {
            target_path: path.to_path_buf(),
            arguments: String::new(),
            working_dir: path.parent().map(|p| p.to_path_buf()).unwrap_or_default(),
            description: String::new(),
        }
    };

    // Never use shortcut comments (shortcut_info.description) or executable file descriptions as the display title.
    let name = if is_lnk {
        resolve_shortcut_display_name(path)
    } else {
        resolve_executable_display_name(path)
    };

    // Extract icon: try shortcut path first, then target path
    let icon_res = extract_icon_from_path(path)
        .or_else(|_| extract_icon_from_path(&shortcut_info.target_path));

    let (icon_data, full_bleed) = match icon_res {
        Ok(pair) => pair,
        Err(e) => return Err(format!("Failed to extract icon for {}: {e}", path.display())),
    };

    // Generate stable ID from path (incorporating shortcut arguments if non-empty)
    let mut h: u64 = 0xcbf29ce484222325;
    for b in path.to_string_lossy().as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    if !shortcut_info.arguments.trim().is_empty() {
        for b in shortcut_info.arguments.trim().as_bytes() {
            h ^= *b as u64;
            h = h.wrapping_mul(0x100000001b3);
        }
    }
    let app_id = format!("app-{h:012x}");
    let icon_name = crate::cache::icon_file_name(&app_id);

    // Save extracted icon into cache
    if let Some(icons_dir) = crate::cache::cache_dir().map(|d| d.join("icons")) {
        let _ = std::fs::create_dir_all(&icons_dir);
        let icon_path = icons_dir.join(&icon_name);
        if let Err(e) = crate::cache::write_png(&icon_path, &icon_data) {
            log!("add_app: warning: failed to write icon PNG: {e}");
        }
    }

    Ok(AppRecord {
        id: app_id,
        name,
        target: path.to_string_lossy().to_string(),
        arguments: shortcut_info.arguments,
        working_dir: shortcut_info.working_dir.to_string_lossy().to_string(),
        icon_file: Some(icon_name),
        full_bleed,
        group_id,
        grid_col: -1,
        grid_row: -1,
        extra: std::collections::HashMap::new(),
    })
}

pub fn launch_record(record: &AppRecord) {
    let rec = record.clone();
    std::thread::spawn(move || {
        let Some(_com) = ComGuard::init() else { return };
        if let Err(e) = launch_record_blocking(&rec) {
            log!("launch: failed for '{}': {e}", rec.name);
        } else {
            log!("launch: '{}'", rec.name);
        }
    });
}

fn launch_record_blocking(record: &AppRecord) -> windows::core::Result<()> {
    let target = &record.target;
    // Check if target is a shell:AppsFolder item
    if target.starts_with("shell:AppsFolder\\") || (!target.ends_with(".exe") && !target.ends_with(".lnk") && (target.contains('!') || target.contains('{'))) {
        let clean_id = target.strip_prefix("shell:AppsFolder\\").unwrap_or(target);
        return launch_blocking(clean_id);
    }

    let path = Path::new(target);
    if !path.exists() {
        log!("launch: target not found on disk: {target}");
        return Err(windows::core::Error::from_win32());
    }

    unsafe {
        let target_wide: Vec<u16> = target.encode_utf16().chain(std::iter::once(0)).collect();
        let args_wide: Vec<u16> = if record.arguments.is_empty() {
            Vec::new()
        } else {
            record.arguments.encode_utf16().chain(std::iter::once(0)).collect()
        };
        let dir_wide: Vec<u16> = if record.working_dir.is_empty() {
            Vec::new()
        } else {
            record.working_dir.encode_utf16().chain(std::iter::once(0)).collect()
        };

        let mut info = SHELLEXECUTEINFOW {
            cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
            fMask: SEE_MASK_FLAG_NO_UI,
            lpFile: PCWSTR(target_wide.as_ptr()),
            lpParameters: if args_wide.is_empty() { PCWSTR::null() } else { PCWSTR(args_wide.as_ptr()) },
            lpDirectory: if dir_wide.is_empty() { PCWSTR::null() } else { PCWSTR(dir_wide.as_ptr()) },
            lpVerb: PCWSTR::null(),
            nShow: SW_SHOWNORMAL.0,
            ..Default::default()
        };
        ShellExecuteExW(&mut info)
    }
}

/// Launch an app by its AppsFolder parsing name or ID. Runs on a short-lived thread
/// so the UI never blocks on the shell.
pub fn launch(id: String) {
    std::thread::spawn(move || {
        let Some(_com) = ComGuard::init() else { return };
        if let Err(e) = launch_blocking(&id) {
            log!("launch: failed for {id}: {e}");
        } else {
            log!("launch: {id}");
        }
    });
}

fn launch_blocking(id: &str) -> windows::core::Result<()> {
    unsafe {
        let path = HSTRING::from(format!("shell:AppsFolder\\{id}"));
        let item: IShellItem = SHCreateItemFromParsingName(&path, None)?;
        let pidl = SHGetIDListFromObject(&item)?;
        let mut info = SHELLEXECUTEINFOW {
            cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
            fMask: SEE_MASK_IDLIST | SEE_MASK_FLAG_NO_UI,
            lpIDList: pidl as *mut _,
            lpVerb: PCWSTR::null(),
            nShow: SW_SHOWNORMAL.0,
            ..Default::default()
        };
        let r = ShellExecuteExW(&mut info);
        CoTaskMemFree(Some(pidl as _));
        r
    }
}
