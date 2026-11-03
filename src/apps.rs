//! Application discovery, icon extraction and launching.
//!
//! Apps are enumerated from the shell's `AppsFolder` (FOLDERID_AppsFolder),
//! which is the same source the Start menu's "All apps" list uses. It covers
//! classic Win32 shortcuts and packaged (Store/UWP) apps alike, and every item
//! can be launched through its parsing name.

use std::collections::HashSet;
use std::sync::Arc;

use windows::Win32::Foundation::SIZE;
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, DIB_RGB_COLORS, DeleteDC,
    DeleteObject, GetDIBits, GetObjectW, HBITMAP, HGDIOBJ,
};
use windows::Win32::System::Com::{
    COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoTaskMemFree,
    CoUninitialize,
};
use windows::Win32::UI::Shell::{
    BHID_EnumItems, FOLDERID_AppsFolder, IEnumShellItems, IShellItem, IShellItemImageFactory,
    KF_FLAG_DEFAULT, SEE_MASK_FLAG_NO_UI, SEE_MASK_IDLIST, SHCreateItemFromParsingName,
    SHELLEXECUTEINFOW, SHGetIDListFromObject, SHGetKnownFolderItem, SIGDN, SIGDN_NORMALDISPLAY,
    SIGDN_PARENTRELATIVEPARSING, SIIGBF_ICONONLY, ShellExecuteExW,
};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::{HSTRING, Interface, PCWSTR};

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

struct ComGuard;
impl ComGuard {
    fn init() -> Option<Self> {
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

fn display_name(item: &IShellItem, kind: SIGDN) -> windows::core::Result<String> {
    unsafe {
        let p = item.GetDisplayName(kind)?;
        let s = p.to_string().unwrap_or_default();
        CoTaskMemFree(Some(p.0 as _));
        Ok(s)
    }
}

/// Non-app entries that commonly appear in "All apps".
fn is_noise(name: &str, id: &str) -> bool {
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

fn extract_icon(item: &IShellItem) -> windows::core::Result<(IconData, bool)> {
    unsafe {
        let factory: IShellItemImageFactory = item.cast()?;
        let hbm = factory.GetImage(SIZE { cx: ICON_PX, cy: ICON_PX }, SIIGBF_ICONONLY)?;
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

/// Launch an app by its AppsFolder parsing name. Runs on a short-lived thread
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
