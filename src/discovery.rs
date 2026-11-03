//! Native Windows application discovery and native Win32 application selection dialog.
//!
//! Discovers applications progressively across three supported Windows sources:
//! 1. Start Menu Shortcuts (`FOLDERID_Programs` for Current User, `FOLDERID_CommonPrograms` for All Users)
//! 2. Microsoft Store / Packaged Applications (`FOLDERID_AppsFolder`)
//! 3. Installed Desktop Applications (`HKLM` 64-bit, `HKLM` 32-bit, and `HKCU` Uninstall registry keys)
//!
//! Provides a native Win32 application selection window (`SysListView32` + `HIMAGELIST` + search filter
//! + `IFileOpenDialog` manual `.exe`/`.lnk` browser fallback) that streams applications progressively
//! on a background thread without blocking the Slint UI thread.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use windows::Win32::Foundation::{
    CloseHandle, HWND, LPARAM, LRESULT, RECT, WPARAM,
};
use windows::Win32::Graphics::Dwm::{
    DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, COLOR_BTNFACE, CreateBitmap,
    CreateDIBSection, CreateFontW, DIB_RGB_COLORS, DEFAULT_CHARSET, DeleteObject,
    FF_DONTCARE, FW_NORMAL, FW_SEMIBOLD, GetDC, HBITMAP, HBRUSH, HFONT, HGDIOBJ,
    OUT_DEFAULT_PRECIS, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, ReleaseDC,
};
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_32KEY, KEY_WOW64_64KEY,
    REG_SAM_FLAGS, REG_VALUE_TYPE, RegCloseKey, RegEnumKeyExW, RegOpenKeyExW,
    RegQueryValueExW,
};
use windows::Win32::UI::Controls::{
    EM_SETCUEBANNER, HIMAGELIST, ICC_LISTVIEW_CLASSES, ICC_STANDARD_CLASSES, ILC_COLOR32,
    INITCOMMONCONTROLSEX, ImageList_Create, ImageList_Destroy, ImageList_ReplaceIcon,
    InitCommonControlsEx, LIST_VIEW_ITEM_STATE_FLAGS, LVCF_FMT, LVCF_TEXT, LVCF_WIDTH,
    LVCFMT_LEFT, LVCOLUMNW, LVIF_IMAGE, LVIF_PARAM, LVIF_TEXT, LVIS_FOCUSED, LVIS_SELECTED,
    LVITEMW, LVM_DELETEALLITEMS, LVM_GETNEXTITEM, LVM_INSERTCOLUMNW, LVM_INSERTITEMW,
    LVM_SETEXTENDEDLISTVIEWSTYLE, LVM_SETIMAGELIST, LVM_SETITEMSTATE, LVN_ITEMACTIVATE,
    LVNI_SELECTED, LVS_EX_DOUBLEBUFFER, LVS_EX_FULLROWSELECT, LVS_REPORT, LVS_SHAREIMAGELISTS,
    LVS_SHOWSELALWAYS, LVS_SINGLESEL, LVSIL_SMALL, NM_DBLCLK, NMHDR, NMITEMACTIVATE, WC_BUTTONW,
    WC_EDITW, WC_LISTVIEWW, WC_STATICW,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, SetFocus};
use windows::Win32::UI::Shell::{
    BHID_EnumItems, FOLDERID_AppsFolder, FOLDERID_CommonPrograms, FOLDERID_Programs,
    IEnumShellItems, IShellItem, KF_FLAG_DEFAULT,
    SHCreateItemFromParsingName, SHGetKnownFolderItem, SHGetKnownFolderPath, SIGDN_FILESYSPATH,
    SIGDN_NORMALDISPLAY, SIGDN_PARENTRELATIVEPARSING,
};
use windows::Win32::UI::WindowsAndMessaging::{
    BS_DEFPUSHBUTTON, BS_PUSHBUTTON, CreateIconIndirect, CreateWindowExW, DefWindowProcW,
    DestroyIcon, DestroyWindow, DispatchMessageW, ES_AUTOHSCROLL, GetClientRect, GetDlgItem,
    GetMessageW, GetSystemMetrics, GetWindowLongPtrW, GetWindowTextLengthW, GetWindowTextW,
    HICON, ICONINFO, IDC_ARROW, IDOK, IDCANCEL, LoadCursorW, MB_ICONINFORMATION, MB_OK,
    MSG, MessageBoxW, PostMessageW, PostQuitMessage, RegisterClassW,
    SM_CXSCREEN, SM_CYSCREEN, SW_SHOW, SendMessageW, SetForegroundWindow, SetWindowLongPtrW,
    SetWindowPos, SetWindowTextW, ShowWindow, TranslateMessage, WINDOW_EX_STYLE, WINDOW_STYLE,
    WM_APP, WM_CLOSE, WM_COMMAND, WM_CREATE, WM_DESTROY, WM_KEYDOWN, WM_NOTIFY, WM_SETFONT,
    WM_SIZE, WNDCLASSW, WS_BORDER, WS_CAPTION, WS_CHILD, WS_CLIPCHILDREN, WS_EX_DLGMODALFRAME,
    WS_MINIMIZEBOX, WS_OVERLAPPED, WS_SYSMENU, WS_TABSTOP, WS_THICKFRAME, WS_VISIBLE,
};
use windows::core::{PCWSTR, PWSTR, w};

use crate::apps::{
    ComGuard, IconData, display_name, extract_icon, extract_icon_from_path, is_noise,
    pick_application_file, resolve_executable_display_name, resolve_installed_display_name,
    resolve_packaged_display_name, resolve_shortcut, resolve_shortcut_display_name,
};
use crate::config::AppRecord;
use crate::log;

/// Source category from which an application was discovered.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DiscoverySource {
    StartMenuUser,
    StartMenuCommon,
    PackagedApp,
    InstalledRegistry,
}

impl DiscoverySource {
    pub fn label(&self) -> &'static str {
        match self {
            DiscoverySource::StartMenuUser => "Start Menu (User)",
            DiscoverySource::StartMenuCommon => "Start Menu (All Users)",
            DiscoverySource::PackagedApp => "Windows App / Store",
            DiscoverySource::InstalledRegistry => "Installed Program",
        }
    }
}

/// Discovered Windows application metadata with clean user-facing title separated from internal metadata.
#[derive(Clone)]
pub struct DiscoveredApp {
    pub identity_key: String,
    pub name: String,
    pub target: String,
    pub arguments: String,
    pub working_dir: String,
    pub source: DiscoverySource,
    #[allow(dead_code)]
    pub internal_comment: String,
    pub icon: Option<Arc<IconData>>,
    pub full_bleed: bool,
}

/// Thread-safe in-memory cache of discovered applications so icons and metadata are not re-queried
/// unnecessarily across repeated opens.
static DISCOVERY_CACHE: OnceLock<Mutex<HashMap<String, DiscoveredApp>>> = OnceLock::new();

fn discovery_cache() -> &'static Mutex<HashMap<String, DiscoveredApp>> {
    DISCOVERY_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Canonicalizes a filesystem path string for deduplication without hitting the filesystem with `\\?\`.
pub fn normalize_path_key(p: &str) -> String {
    p.trim()
        .trim_matches('"')
        .strip_prefix(r"\\?\")
        .unwrap_or(p.trim().trim_matches('"'))
        .replace('/', r"\")
        .to_lowercase()
}

/// Computes a stable deduplication identity key for an application candidate.
///
/// - Shortcuts or desktop apps backed by an `.exe` use `exe:<normalized_exe_path>|args:<normalized_args>`,
///   preserving distinct shortcuts when their launch arguments differ meaningfully while deduplicating
///   Start Menu shortcuts, Registry entries, and `AppsFolder` items that point to the exact same `.exe`.
/// - Packaged / Microsoft Store applications use `aumid:<lowercase_parsing_id>`.
pub fn compute_identity_key(target: &str, resolved_exe: Option<&Path>, arguments: &str) -> String {
    let args_norm = arguments.trim().to_lowercase();
    if let Some(exe) = resolved_exe {
        let s = exe.to_string_lossy();
        let norm = normalize_path_key(&s);
        if norm.ends_with(".exe") {
            return format!("exe:{norm}|args:{args_norm}");
        }
    }
    let t_norm = normalize_path_key(target);
    if let Some(aumid) = t_norm.strip_prefix(r"shell:appsfolder\") {
        return format!("aumid:{aumid}");
    }
    if t_norm.ends_with(".exe") {
        return format!("exe:{t_norm}|args:{args_norm}");
    }
    format!("target:{t_norm}|args:{args_norm}")
}

/// Tracks discovered applications across multiple Windows sources to prevent duplicates.
pub struct ApplicationDeduplicator {
    seen_identities: HashSet<String>,
    seen_exe_paths: HashSet<String>,
    seen_source_names: HashSet<String>,
}

impl Default for ApplicationDeduplicator {
    fn default() -> Self {
        Self::new()
    }
}

impl ApplicationDeduplicator {
    pub fn new() -> Self {
        Self {
            seen_identities: HashSet::new(),
            seen_exe_paths: HashSet::new(),
            seen_source_names: HashSet::new(),
        }
    }

    /// Registers a candidate application and returns `Some(identity_key)` if it is unique,
    /// or `None` if an equivalent application has already been discovered.
    pub fn register(
        &mut self,
        name: &str,
        target: &str,
        resolved_exe: Option<&Path>,
        arguments: &str,
        is_registry_fallback: bool,
    ) -> Option<String> {
        let identity = compute_identity_key(target, resolved_exe, arguments);
        if !self.seen_identities.contains(&identity) {
            let exe_key = resolved_exe
                .map(|p| normalize_path_key(&p.to_string_lossy()))
                .filter(|k| k.ends_with(".exe"))
                .or_else(|| {
                    let tk = normalize_path_key(target);
                    if tk.ends_with(".exe") { Some(tk) } else { None }
                });

            // If this is a no-arg registry fallback or AppsFolder entry and we already have a shortcut
            // pointing to the exact same .exe or same cleaned name, skip the redundant fallback.
            if is_registry_fallback {
                if let Some(ref ek) = exe_key {
                    if self.seen_exe_paths.contains(ek) {
                        return None;
                    }
                }
                if self.seen_source_names.contains(&name.to_lowercase()) {
                    return None;
                }
            }

            // If two shortcuts have identical display names AND identical arguments AND point to the same exe, deduplicate
            let name_arg_key = format!("{}|{}", name.trim().to_lowercase(), arguments.trim().to_lowercase());
            if arguments.trim().is_empty() && self.seen_source_names.contains(&name.trim().to_lowercase()) {
                if let Some(ref ek) = exe_key {
                    if self.seen_exe_paths.contains(ek) {
                        return None;
                    }
                }
            }

            self.seen_identities.insert(identity.clone());
            if let Some(ek) = exe_key {
                self.seen_exe_paths.insert(ek);
            }
            if arguments.trim().is_empty() {
                self.seen_source_names.insert(name.trim().to_lowercase());
            } else {
                self.seen_source_names.insert(name_arg_key);
            }
            Some(identity)
        } else {
            None
        }
    }
}

/// Checks if a resolved shortcut or registry executable is an uninstaller, updater, or system helper.
fn is_noise_executable(exe_path: &Path) -> bool {
    let Some(stem) = exe_path.file_stem().and_then(|s| s.to_str()) else {
        return true;
    };
    let s = stem.to_lowercase();
    const NOISE_EXES: &[&str] = &[
        "uninstall",
        "uninst",
        "unins000",
        "unins001",
        "setup",
        "msiexec",
        "crashpad_handler",
        "crashreporter",
        "unitycrashhandler64",
        "unitycrashhandler32",
        "updater",
        "update",
        "elevation_service",
        "notification_helper",
        "createdump",
        "vcredist",
        "vc_redist",
        "dxsetup",
    ];
    NOISE_EXES.iter().any(|n| s == *n || s.starts_with("unins"))
}

/// Checks if a registry Uninstall `DisplayName` is a runtime redistributable, driver, SDK, or component.
fn is_noise_registry_name(display_name: &str) -> bool {
    let n = display_name.trim().to_lowercase();
    if n.is_empty() {
        return true;
    }
    const NOISE_SUBSTRINGS: &[&str] = &[
        "redistributable",
        "runtime",
        "sdk",
        "driver",
        "host pack",
        "targeting pack",
        "intellisense",
        "headers and libraries",
        " CRT ",
        "minimum runtime",
        "additional runtime",
        " update for ",
        "security update",
        "hotfix",
        "language pack",
        "mui ",
        "physx",
        "vulkan",
        "openal",
        "directx",
        "microsoft visual c++",
        "microsoft .net",
        "windows software development kit",
    ];
    NOISE_SUBSTRINGS.iter().any(|sub| n.contains(sub)) || is_noise(&n, &n)
}

/// Collects `.lnk` files from a Start Menu folder up to bounded depth `max_depth` (never scans full disk).
fn collect_start_menu_shortcuts(dir: &Path, current_depth: usize, max_depth: usize, out: &mut Vec<PathBuf>) {
    if current_depth > max_depth || !dir.exists() {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_start_menu_shortcuts(&path, current_depth + 1, max_depth, out);
        } else if path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("lnk"))
        {
            out.push(path);
        }
    }
}

fn known_folder_path(folder_id: &windows::core::GUID) -> Option<PathBuf> {
    unsafe {
        let pwstr: PWSTR = SHGetKnownFolderPath(folder_id, KF_FLAG_DEFAULT, None).ok()?;
        let s = pwstr.to_string().ok();
        CoTaskMemFree(Some(pwstr.0 as _));
        s.map(PathBuf::from)
    }
}

fn get_or_extract_icon_for_path(identity_key: &str, primary_path: &Path, fallback_path: Option<&Path>) -> (Option<Arc<IconData>>, bool) {
    if let Ok(cache) = discovery_cache().lock() {
        if let Some(existing) = cache.get(identity_key) {
            if existing.icon.is_some() {
                return (existing.icon.clone(), existing.full_bleed);
            }
        }
    }
    let res = extract_icon_from_path(primary_path).or_else(|e| {
        if let Some(fb) = fallback_path {
            extract_icon_from_path(fb)
        } else {
            Err(e)
        }
    });
    match res {
        Ok((icon, full_bleed)) => (Some(Arc::new(icon)), full_bleed),
        Err(_) => (None, false),
    }
}

/// Progressively discovers applications from Start Menu (User & All Users), Packaged Apps (`AppsFolder`),
/// and Installed Desktop Applications (`Uninstall` Registry), invoking `on_app` as each application is found.
///
/// Respects `cancel` immediately so closing the Add App dialog stops background work cleanly.
pub fn discover_applications_progressive(
    cancel: Arc<AtomicBool>,
    mut on_app: impl FnMut(DiscoveredApp),
) {
    let _com = ComGuard::init();
    let mut dedup = ApplicationDeduplicator::new();

    // -----------------------------------------------------------------
    // Phase 1: Start Menu Shortcuts (Current User & All Users)
    // -----------------------------------------------------------------
    let start_menu_sources = [
        (known_folder_path(&FOLDERID_Programs), DiscoverySource::StartMenuUser),
        (known_folder_path(&FOLDERID_CommonPrograms), DiscoverySource::StartMenuCommon),
    ];

    for (maybe_dir, source_kind) in start_menu_sources {
        if cancel.load(Ordering::Relaxed) {
            return;
        }
        let Some(root_dir) = maybe_dir else { continue };
        let mut lnk_files = Vec::new();
        collect_start_menu_shortcuts(&root_dir, 0, 4, &mut lnk_files);
        lnk_files.sort_by_key(|p| {
            p.file_stem()
                .map(|s| s.to_string_lossy().to_lowercase())
                .unwrap_or_default()
        });

        for lnk_path in lnk_files {
            if cancel.load(Ordering::Relaxed) {
                return;
            }
            let clean_name = resolve_shortcut_display_name(&lnk_path);
            let lnk_str = lnk_path.to_string_lossy().to_string();
            if is_noise(&clean_name, &lnk_str) {
                continue;
            }

            let info = resolve_shortcut(&lnk_path);
            let target_str = info.target_path.to_string_lossy().to_string();
            let has_real_target = !target_str.is_empty() && info.target_path != lnk_path;

            if has_real_target {
                if is_noise(&clean_name, &target_str) || is_noise_executable(&info.target_path) {
                    continue;
                }
                let ext = info
                    .target_path
                    .extension()
                    .and_then(|e| e.to_str())
                    .unwrap_or("")
                    .to_lowercase();
                // If target is a standard local filesystem .exe path that no longer exists, skip broken shortcut
                if ext == "exe" && target_str.contains(":\\") && !info.target_path.exists() {
                    continue;
                }
                if !ext.is_empty() && ext != "exe" && ext != "lnk" {
                    continue;
                }
            }

            let resolved_exe = if has_real_target {
                Some(info.target_path.as_path())
            } else {
                None
            };

            let Some(identity_key) = dedup.register(
                &clean_name,
                &lnk_str,
                resolved_exe,
                &info.arguments,
                false,
            ) else {
                continue;
            };

            let (icon, full_bleed) = get_or_extract_icon_for_path(
                &identity_key,
                &lnk_path,
                resolved_exe,
            );
            if icon.is_none() {
                continue;
            }

            let app = DiscoveredApp {
                identity_key: identity_key.clone(),
                name: clean_name,
                target: lnk_str,
                arguments: info.arguments,
                working_dir: info.working_dir.to_string_lossy().to_string(),
                source: source_kind.clone(),
                internal_comment: info.description,
                icon,
                full_bleed,
            };

            if let Ok(mut cache) = discovery_cache().lock() {
                cache.insert(identity_key, app.clone());
            }
            on_app(app);
        }
    }

    // -----------------------------------------------------------------
    // Phase 2: Microsoft Store / Packaged Apps & AppsFolder Items
    // -----------------------------------------------------------------
    if !cancel.load(Ordering::Relaxed) {
        unsafe {
            if let Ok(folder) = SHGetKnownFolderItem::<IShellItem>(&FOLDERID_AppsFolder, KF_FLAG_DEFAULT, None) {
                if let Ok(enum_items) = folder.BindToHandler::<_, IEnumShellItems>(None, &BHID_EnumItems) {
                    loop {
                        if cancel.load(Ordering::Relaxed) {
                            return;
                        }
                        let mut batch: [Option<IShellItem>; 1] = [None];
                        let mut fetched = 0u32;
                        if enum_items.Next(&mut batch, Some(&mut fetched)).is_err() || fetched == 0 {
                            break;
                        }
                        let Some(item) = batch[0].take() else { break };
                        let (Ok(raw_name), Ok(parsing_id)) = (
                            display_name(&item, SIGDN_NORMALDISPLAY),
                            display_name(&item, SIGDN_PARENTRELATIVEPARSING),
                        ) else {
                            continue;
                        };
                        if raw_name.trim().is_empty() || parsing_id.is_empty() || is_noise(&raw_name, &parsing_id) {
                            continue;
                        }

                        let fs_path = display_name(&item, SIGDN_FILESYSPATH).ok().filter(|s| !s.is_empty());
                        let is_packaged = parsing_id.contains('!') || fs_path.is_none();

                        let (clean_name, target_str, resolved_exe, source_kind) = if is_packaged {
                            (
                                resolve_packaged_display_name(&raw_name),
                                format!("shell:AppsFolder\\{parsing_id}"),
                                None,
                                DiscoverySource::PackagedApp,
                            )
                        } else {
                            let fsp = PathBuf::from(fs_path.unwrap());
                            if !fsp.exists() || is_noise_executable(&fsp) {
                                continue;
                            }
                            let ext = fsp.extension().and_then(|e| e.to_str()).unwrap_or("").to_lowercase();
                            if ext != "exe" && ext != "lnk" {
                                continue;
                            }
                            let clean = if ext == "lnk" {
                                resolve_shortcut_display_name(&fsp)
                            } else {
                                resolve_packaged_display_name(&raw_name)
                            };
                            (
                                clean,
                                fsp.to_string_lossy().to_string(),
                                Some(fsp),
                                DiscoverySource::StartMenuCommon,
                            )
                        };

                        let Some(identity_key) = dedup.register(
                            &clean_name,
                            &target_str,
                            resolved_exe.as_deref(),
                            "",
                            !is_packaged,
                        ) else {
                            continue;
                        };

                        let (icon, full_bleed) = if let Some(cached) = discovery_cache()
                            .lock()
                            .ok()
                            .and_then(|c| c.get(&identity_key).cloned())
                            .filter(|c| c.icon.is_some())
                        {
                            (cached.icon, cached.full_bleed)
                        } else {
                            match extract_icon(&item) {
                                Ok((ic, fb)) => (Some(Arc::new(ic)), fb),
                                Err(_) => continue,
                            }
                        };

                        let app = DiscoveredApp {
                            identity_key: identity_key.clone(),
                            name: clean_name,
                            target: target_str,
                            arguments: String::new(),
                            working_dir: String::new(),
                            source: source_kind,
                            internal_comment: String::new(),
                            icon,
                            full_bleed,
                        };
                        if let Ok(mut cache) = discovery_cache().lock() {
                            cache.insert(identity_key, app.clone());
                        }
                        on_app(app);
                    }
                }
            }
        }
    }

    // -----------------------------------------------------------------
    // Phase 3: Installed Desktop Applications (Windows Uninstall Registry)
    // -----------------------------------------------------------------
    let registry_views: &[(HKEY, REG_SAM_FLAGS)] = &[
        (HKEY_LOCAL_MACHINE, KEY_READ | KEY_WOW64_64KEY),
        (HKEY_LOCAL_MACHINE, KEY_READ | KEY_WOW64_32KEY),
        (HKEY_CURRENT_USER, KEY_READ),
    ];

    for &(root_hkey, flags) in registry_views {
        if cancel.load(Ordering::Relaxed) {
            return;
        }
        let entries = enumerate_uninstall_registry_view(root_hkey, flags, &cancel);
        for (raw_display_name, exe_path) in entries {
            if cancel.load(Ordering::Relaxed) {
                return;
            }
            let clean_name = resolve_installed_display_name(&raw_display_name);
            let exe_str = exe_path.to_string_lossy().to_string();
            if is_noise(&clean_name, &exe_str) || is_noise_executable(&exe_path) {
                continue;
            }

            let Some(identity_key) = dedup.register(
                &clean_name,
                &exe_str,
                Some(&exe_path),
                "",
                true,
            ) else {
                continue;
            };

            let (icon, full_bleed) = get_or_extract_icon_for_path(&identity_key, &exe_path, None);
            if icon.is_none() {
                continue;
            }

            let working_dir = exe_path
                .parent()
                .map(|p| p.to_string_lossy().to_string())
                .unwrap_or_default();

            let app = DiscoveredApp {
                identity_key: identity_key.clone(),
                name: clean_name,
                target: exe_str,
                arguments: String::new(),
                working_dir,
                source: DiscoverySource::InstalledRegistry,
                internal_comment: raw_display_name,
                icon,
                full_bleed,
            };

            if let Ok(mut cache) = discovery_cache().lock() {
                cache.insert(identity_key, app.clone());
            }
            on_app(app);
        }
    }
}

/// Enumerates a single Uninstall registry view (`HKLM` 64-bit, `HKLM` 32-bit, or `HKCU`)
/// and resolves only entries that map to an existing launchable `.exe` or `.lnk`.
fn enumerate_uninstall_registry_view(
    root: HKEY,
    flags: REG_SAM_FLAGS,
    cancel: &AtomicBool,
) -> Vec<(String, PathBuf)> {
    let mut results = Vec::new();
    unsafe {
        let mut uninstall_key = HKEY::default();
        let subkey_path = w!("SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Uninstall");
        if RegOpenKeyExW(root, subkey_path, Some(0), flags, &mut uninstall_key).is_err() {
            return results;
        }

        let mut index = 0u32;
        loop {
            if cancel.load(Ordering::Relaxed) {
                break;
            }
            let mut name_buf = [0u16; 260];
            let mut name_len = name_buf.len() as u32;
            let res = RegEnumKeyExW(
                uninstall_key,
                index,
                Some(PWSTR(name_buf.as_mut_ptr())),
                &mut name_len,
                None,
                None,
                None,
                None,
            );
            if res.is_err() {
                break;
            }
            index += 1;

            let mut item_key = HKEY::default();
            if RegOpenKeyExW(
                uninstall_key,
                PCWSTR(name_buf.as_ptr()),
                Some(0),
                flags,
                &mut item_key,
            )
            .is_ok()
            {
                if let Some(pair) = inspect_uninstall_subkey(item_key) {
                    results.push(pair);
                }
                let _ = RegCloseKey(item_key);
            }
        }

        let _ = RegCloseKey(uninstall_key);
    }
    results
}

unsafe fn read_reg_sz(key: HKEY, value_name: PCWSTR) -> Option<String> {
    unsafe {
        let mut val_type = REG_VALUE_TYPE::default();
        let mut byte_len = 0u32;
        if RegQueryValueExW(key, value_name, None, Some(&mut val_type), None, Some(&mut byte_len)).is_err()
            || byte_len == 0
        {
            return None;
        }
        let u16_len = (byte_len as usize / 2) + 1;
        let mut buf = vec![0u16; u16_len];
        if RegQueryValueExW(
            key,
            value_name,
            None,
            Some(&mut val_type),
            Some(buf.as_mut_ptr() as *mut u8),
            Some(&mut byte_len),
        )
        .is_err()
        {
            return None;
        }
        let s = String::from_utf16_lossy(&buf);
        let trimmed = s.trim_matches('\0').trim().to_string();
        if trimmed.is_empty() { None } else { Some(trimmed) }
    }
}

unsafe fn read_reg_dword(key: HKEY, value_name: PCWSTR) -> Option<u32> {
    unsafe {
        let mut val_type = REG_VALUE_TYPE::default();
        let mut val = 0u32;
        let mut byte_len = std::mem::size_of::<u32>() as u32;
        if RegQueryValueExW(
            key,
            value_name,
            None,
            Some(&mut val_type),
            Some(&mut val as *mut u32 as *mut u8),
            Some(&mut byte_len),
        )
        .is_ok()
        {
            Some(val)
        } else {
            None
        }
    }
}

unsafe fn inspect_uninstall_subkey(key: HKEY) -> Option<(String, PathBuf)> {
    unsafe {
        if read_reg_dword(key, w!("SystemComponent")) == Some(1) {
            return None;
        }
        if read_reg_sz(key, w!("ParentKeyName")).is_some() {
            return None;
        }
        if let Some(rel) = read_reg_sz(key, w!("ReleaseType")) {
            let rl = rel.to_lowercase();
            if rl.contains("update") || rl.contains("hotfix") {
                return None;
            }
        }
        let display_name = read_reg_sz(key, w!("DisplayName"))?;
        if is_noise_registry_name(&display_name) {
            return None;
        }

        // 1. Check DisplayIcon if it points directly to a launchable .exe
        if let Some(raw_icon) = read_reg_sz(key, w!("DisplayIcon")) {
            if let Some(exe_path) = parse_executable_from_display_icon(&raw_icon) {
                return Some((display_name, exe_path));
            }
        }

        // 2. Check InstallLocation (bounded strictly to top-level directory and immediate `bin` folder)
        if let Some(install_loc) = read_reg_sz(key, w!("InstallLocation")) {
            let dir = PathBuf::from(install_loc.trim_matches('"').trim());
            if dir.is_dir() {
                if let Some(exe_path) = find_primary_exe_in_install_dir(&dir, &display_name) {
                    return Some((display_name, exe_path));
                }
            }
        }

        None
    }
}

fn parse_executable_from_display_icon(raw_icon: &str) -> Option<PathBuf> {
    let mut s = raw_icon.trim();
    // Strip icon index like ",0" or ",-101"
    if let Some(comma_idx) = s.rfind(',') {
        let suffix = s[comma_idx + 1..].trim();
        if suffix.chars().all(|c| c.is_ascii_digit() || c == '-') {
            s = s[..comma_idx].trim();
        }
    }
    s = s.trim_matches('"').trim();
    if s.is_empty() {
        return None;
    }
    let path = PathBuf::from(s);
    let ext = path.extension().and_then(|e| e.to_str())?.to_lowercase();
    if (ext == "exe" || ext == "lnk") && path.exists() && !is_noise_executable(&path) {
        Some(path)
    } else {
        None
    }
}

fn find_primary_exe_in_install_dir(dir: &Path, display_name: &str) -> Option<PathBuf> {
    let mut candidates = Vec::new();
    for check_dir in [Some(dir.to_path_buf()), Some(dir.join("bin"))].into_iter().flatten() {
        let Ok(entries) = std::fs::read_dir(&check_dir) else { continue };
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_file()
                && p.extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case("exe"))
                && !is_noise_executable(&p)
            {
                candidates.push(p);
            }
        }
    }
    if candidates.is_empty() {
        return None;
    }
    let clean_lower = resolve_installed_display_name(display_name).to_lowercase();
    let clean_compact: String = clean_lower.chars().filter(|c| c.is_alphanumeric()).collect();

    // Prefer an executable whose stem closely matches the application display name
    if let Some(best) = candidates.iter().find(|p| {
        let stem = p
            .file_stem()
            .map(|s| s.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        let stem_compact: String = stem.chars().filter(|c| c.is_alphanumeric()).collect();
        !stem_compact.is_empty()
            && (stem_compact == clean_compact
                || clean_compact.contains(&stem_compact)
                || stem_compact.contains(&clean_compact))
    }) {
        return Some(best.clone());
    }

    // If there is only a single non-noise executable in the top-level install dir, use it
    if candidates.len() == 1 {
        return candidates.into_iter().next();
    }
    None
}

/// Converts a selected [`DiscoveredApp`] into a persisted [`AppRecord`], saving its icon PNG to cache.
pub fn discovered_app_to_record(
    app: &DiscoveredApp,
    group_id: Option<String>,
) -> Result<AppRecord, String> {
    let _com = ComGuard::init();

    // Generate stable ID from identity_key
    let mut h: u64 = 0xcbf29ce484222325;
    for b in app.identity_key.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    let app_id = format!("app-{h:012x}");
    let icon_name = crate::cache::icon_file_name(&app_id);

    let (icon_data, full_bleed) = if let Some(ref ic) = app.icon {
        (
            IconData {
                width: ic.width,
                height: ic.height,
                rgba: ic.rgba.clone(),
            },
            app.full_bleed,
        )
    } else {
        // Fallback extraction
        if let Some(aumid) = app.target.strip_prefix("shell:AppsFolder\\") {
            let wide: Vec<u16> = format!("shell:AppsFolder\\{aumid}")
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();
            unsafe {
                let item: IShellItem = SHCreateItemFromParsingName(PCWSTR(wide.as_ptr()), None)
                    .map_err(|e| e.to_string())?;
                extract_icon(&item).map_err(|e| e.to_string())?
            }
        } else {
            extract_icon_from_path(Path::new(&app.target)).map_err(|e| e.to_string())?
        }
    };

    if let Some(icons_dir) = crate::cache::cache_dir().map(|d| d.join("icons")) {
        let _ = std::fs::create_dir_all(&icons_dir);
        let icon_path = icons_dir.join(&icon_name);
        if let Err(e) = crate::cache::write_png(&icon_path, &icon_data) {
            log!("discovery: warning: failed to write icon PNG: {e}");
        }
    }

    // Ensure user-facing title is strictly the clean application name
    let final_name = match app.source {
        DiscoverySource::StartMenuUser | DiscoverySource::StartMenuCommon => {
            if app.target.to_lowercase().ends_with(".lnk") {
                resolve_shortcut_display_name(Path::new(&app.target))
            } else {
                resolve_packaged_display_name(&app.name)
            }
        }
        DiscoverySource::PackagedApp => resolve_packaged_display_name(&app.name),
        DiscoverySource::InstalledRegistry => resolve_installed_display_name(&app.name),
    };

    Ok(AppRecord {
        id: app_id,
        name: if final_name.is_empty() {
            resolve_executable_display_name(Path::new(&app.target))
        } else {
            final_name
        },
        target: app.target.clone(),
        arguments: app.arguments.clone(),
        working_dir: app.working_dir.clone(),
        icon_file: Some(icon_name),
        full_bleed,
        group_id,
    })
}

// =============================================================================
// Native Win32 Application Selection Dialog (SysListView32 + Progressive Stream)
// =============================================================================

const WM_APP_DISCOVERED: u32 = WM_APP + 42;
const WM_APP_DISCOVERY_DONE: u32 = WM_APP + 43;

const IDC_SEARCH_EDIT: i32 = 1001;
const IDC_STATUS_LABEL: i32 = 1002;
const IDC_APP_LISTVIEW: i32 = 1003;
const IDC_BROWSE_FILE: i32 = 1004;
const IDC_ADD_SELECTED: i32 = 1005;
const IDC_CANCEL_BTN: i32 = 1006;

const EN_CHANGE: u16 = 0x0300;
const BN_CLICKED: u16 = 0;

static ACTIVE_PICKER_HWND: AtomicIsize = AtomicIsize::new(0);
static PICKER_CLASS_REGISTERED: OnceLock<()> = OnceLock::new();

struct PickerEntry {
    app: DiscoveredApp,
    image_index: i32,
}

struct PickerDialogState {
    #[allow(dead_code)]
    owner_hwnd: HWND,
    group_id: Option<String>,
    cancel_flag: Arc<AtomicBool>,
    incoming_queue: Arc<Mutex<Vec<DiscoveredApp>>>,
    all_entries: Vec<PickerEntry>,
    filtered_indices: Vec<usize>,
    filter_query: String,
    discovery_finished: bool,
    imagelist: HIMAGELIST,
    font_regular: HFONT,
    font_bold: HFONT,
    on_submit: Box<dyn Fn(AppRecord) -> bool + Send + Sync + 'static>,
}

/// Opens the native Windows Application Selection Dialog on a dedicated Win32 GUI thread.
///
/// - Progressively populates installed applications from Start Menu, Microsoft Store / `AppsFolder`,
///   and the Windows Uninstall Registry without blocking the Slint UI thread.
/// - Includes a `"Browse .exe / .lnk..."` button that invokes the native `IFileOpenDialog` fallback.
/// - `on_submit` is called when the user adds an application; it returns `true` if added or `false`
///   if the application already exists in the current workspace.
pub fn show_native_add_app_dialog(
    owner_hwnd: HWND,
    group_id: Option<String>,
    on_submit: impl Fn(AppRecord) -> bool + Send + Sync + 'static,
) {
    let existing = ACTIVE_PICKER_HWND.load(Ordering::SeqCst);
    if existing != 0 {
        unsafe {
            let _ = SetForegroundWindow(HWND(existing as *mut _));
        }
        return;
    }

    let owner_raw = owner_hwnd.0 as isize;
    let on_submit_box: Box<dyn Fn(AppRecord) -> bool + Send + Sync + 'static> = Box::new(on_submit);

    std::thread::spawn(move || {
        let _com = ComGuard::init();
        unsafe {
            let icc = INITCOMMONCONTROLSEX {
                dwSize: std::mem::size_of::<INITCOMMONCONTROLSEX>() as u32,
                dwICC: ICC_LISTVIEW_CLASSES | ICC_STANDARD_CLASSES,
            };
            let _ = InitCommonControlsEx(&icc);

            let hinstance = GetModuleHandleW(None).unwrap_or_default();
            PICKER_CLASS_REGISTERED.get_or_init(|| {
                let wc = WNDCLASSW {
                    lpfnWndProc: Some(picker_wnd_proc),
                    hInstance: hinstance.into(),
                    hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                    hbrBackground: HBRUSH((COLOR_BTNFACE.0 + 1) as *mut _),
                    lpszClassName: w!("GridLauncher_NativeAppPicker_v1"),
                    ..Default::default()
                };
                let _ = RegisterClassW(&wc);
            });

            let cancel_flag = Arc::new(AtomicBool::new(false));
            let incoming_queue: Arc<Mutex<Vec<DiscoveredApp>>> = Arc::new(Mutex::new(Vec::new()));
            let imagelist = ImageList_Create(32, 32, ILC_COLOR32, 128, 64);

            let font_regular = CreateFontW(
                -15,
                0,
                0,
                0,
                FW_NORMAL.0 as i32,
                0,
                0,
                0,
                DEFAULT_CHARSET,
                OUT_DEFAULT_PRECIS,
                CLIP_DEFAULT_PRECIS,
                CLEARTYPE_QUALITY,
                FF_DONTCARE.0 as u32,
                w!("Segoe UI"),
            );
            let font_bold = CreateFontW(
                -15,
                0,
                0,
                0,
                FW_SEMIBOLD.0 as i32,
                0,
                0,
                0,
                DEFAULT_CHARSET,
                OUT_DEFAULT_PRECIS,
                CLIP_DEFAULT_PRECIS,
                CLEARTYPE_QUALITY,
                FF_DONTCARE.0 as u32,
                w!("Segoe UI"),
            );

            let state = Box::new(PickerDialogState {
                owner_hwnd: HWND(owner_raw as *mut _),
                group_id,
                cancel_flag: cancel_flag.clone(),
                incoming_queue: incoming_queue.clone(),
                all_entries: Vec::new(),
                filtered_indices: Vec::new(),
                filter_query: String::new(),
                discovery_finished: false,
                imagelist,
                font_regular,
                font_bold,
                on_submit: on_submit_box,
            });
            let state_ptr = Box::into_raw(state);

            let win_w = 640;
            let win_h = 540;
            let screen_w = GetSystemMetrics(SM_CXSCREEN);
            let screen_h = GetSystemMetrics(SM_CYSCREEN);
            let win_x = ((screen_w - win_w) / 2).max(40);
            let win_y = ((screen_h - win_h) / 2).max(40);

            let hwnd_res = CreateWindowExW(
                WS_EX_DLGMODALFRAME,
                w!("GridLauncher_NativeAppPicker_v1"),
                w!("Add Application"),
                WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX | WS_THICKFRAME | WS_CLIPCHILDREN,
                win_x,
                win_y,
                win_w,
                win_h,
                None,
                None,
                Some(hinstance.into()),
                Some(state_ptr as *const _),
            );

            let Ok(hwnd) = hwnd_res else {
                let _ = Box::from_raw(state_ptr);
                return;
            };

            ACTIVE_PICKER_HWND.store(hwnd.0 as isize, Ordering::SeqCst);

            let corner_pref: u32 = DWMWCP_ROUND.0 as u32;
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_WINDOW_CORNER_PREFERENCE,
                &corner_pref as *const _ as *const _,
                std::mem::size_of::<u32>() as u32,
            );

            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = SetForegroundWindow(hwnd);

            // Spawn background incremental discovery thread
            let hwnd_val = hwnd.0 as isize;
            let bg_cancel = cancel_flag.clone();
            let bg_queue = incoming_queue.clone();
            std::thread::spawn(move || {
                discover_applications_progressive(bg_cancel.clone(), |app| {
                    if bg_cancel.load(Ordering::Relaxed) {
                        return;
                    }
                    if let Ok(mut q) = bg_queue.lock() {
                        q.push(app);
                    }
                    let target_hwnd = HWND(hwnd_val as *mut _);
                    let _ = PostMessageW(Some(target_hwnd), WM_APP_DISCOVERED, WPARAM(0), LPARAM(0));
                });
                if !bg_cancel.load(Ordering::Relaxed) {
                    let target_hwnd = HWND(hwnd_val as *mut _);
                    let _ = PostMessageW(Some(target_hwnd), WM_APP_DISCOVERY_DONE, WPARAM(0), LPARAM(0));
                }
            });

            // Standard Win32 message loop for the native dialog
            let mut msg = MSG::default();
            while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                // Allow Enter / Escape keyboard shortcuts inside the dialog
                if msg.message == WM_KEYDOWN {
                    let vk = msg.wParam.0 as u16;
                    if vk == 0x1B {
                        // VK_ESCAPE
                        let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
                        continue;
                    } else if vk == 0x0D {
                        // VK_RETURN
                        let _ = PostMessageW(
                            Some(hwnd),
                            WM_COMMAND,
                            WPARAM(IDC_ADD_SELECTED as usize),
                            LPARAM(0),
                        );
                        continue;
                    }
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }

            cancel_flag.store(true, Ordering::Relaxed);
            ACTIVE_PICKER_HWND.store(0, Ordering::SeqCst);
        }
    });
}

/// Converts a 192x192 RGBA `IconData` to a 32x32 32-bit premultiplied BGRA `HICON` for `HIMAGELIST`.
unsafe fn icon_data_to_hicon_32(icon: &IconData) -> Option<HICON> {
    unsafe {
        let dst_w = 32usize;
        let dst_h = 32usize;
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: dst_w as i32,
                biHeight: -(dst_h as i32), // top-down
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };

        let mut bits_ptr: *mut std::ffi::c_void = std::ptr::null_mut();
        let hdc = GetDC(None);
        let hbm_color = CreateDIBSection(Some(hdc), &bmi, DIB_RGB_COLORS, &mut bits_ptr, None, 0).ok()?;
        let _ = ReleaseDC(None, hdc);

        if bits_ptr.is_null() {
            let _ = DeleteObject(HGDIOBJ(hbm_color.0));
            return None;
        }

        let dst_slice = std::slice::from_raw_parts_mut(bits_ptr as *mut u8, dst_w * dst_h * 4);
        let src_w = icon.width as usize;
        let src_h = icon.height as usize;

        if src_w > 0 && src_h > 0 && icon.rgba.len() >= src_w * src_h * 4 {
            // Area-box downsample from src_w x src_h to 32x32
            for dy in 0..dst_h {
                let y0 = dy * src_h / dst_h;
                let y1 = ((dy + 1) * src_h / dst_h).max(y0 + 1).min(src_h);
                for dx in 0..dst_w {
                    let x0 = dx * src_w / dst_w;
                    let x1 = ((dx + 1) * src_w / dst_w).max(x0 + 1).min(src_w);
                    let mut r_sum = 0u32;
                    let mut g_sum = 0u32;
                    let mut b_sum = 0u32;
                    let mut a_sum = 0u32;
                    let mut count = 0u32;
                    for sy in y0..y1 {
                        for sx in x0..x1 {
                            let idx = (sy * src_w + sx) * 4;
                            let a = icon.rgba[idx + 3] as u32;
                            r_sum += icon.rgba[idx] as u32 * a;
                            g_sum += icon.rgba[idx + 1] as u32 * a;
                            b_sum += icon.rgba[idx + 2] as u32 * a;
                            a_sum += a;
                            count += 1;
                        }
                    }
                    let d_idx = (dy * dst_w + dx) * 4;
                    if count > 0 && a_sum > 0 {
                        let out_a = (a_sum / count).min(255) as u8;
                        let out_r = (r_sum / a_sum).min(255) as u8;
                        let out_g = (g_sum / a_sum).min(255) as u8;
                        let out_b = (b_sum / a_sum).min(255) as u8;
                        dst_slice[d_idx] = out_b;
                        dst_slice[d_idx + 1] = out_g;
                        dst_slice[d_idx + 2] = out_r;
                        dst_slice[d_idx + 3] = out_a;
                    }
                }
            }
        }

        let mask_bytes = vec![0u8; (dst_w * dst_h) / 8];
        let hbm_mask: HBITMAP = CreateBitmap(dst_w as i32, dst_h as i32, 1, 1, Some(mask_bytes.as_ptr() as *const _));

        let icon_info = ICONINFO {
            fIcon: true.into(),
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: hbm_mask,
            hbmColor: hbm_color,
        };
        let hicon = CreateIconIndirect(&icon_info).ok();
        let _ = DeleteObject(HGDIOBJ(hbm_color.0));
        let _ = DeleteObject(HGDIOBJ(hbm_mask.0));
        hicon
    }
}

unsafe fn insert_listview_row(hwnd_lv: HWND, row_idx: i32, entry_idx: usize, entry: &PickerEntry) {
    unsafe {
        let mut name_wide: Vec<u16> = entry.app.name.encode_utf16().chain(std::iter::once(0)).collect();
        let item = LVITEMW {
            mask: LVIF_TEXT | LVIF_IMAGE | LVIF_PARAM,
            iItem: row_idx,
            iSubItem: 0,
            pszText: PWSTR(name_wide.as_mut_ptr()),
            iImage: entry.image_index,
            lParam: LPARAM(entry_idx as isize),
            ..Default::default()
        };
        let inserted = SendMessageW(
            hwnd_lv,
            LVM_INSERTITEMW,
            Some(WPARAM(0)),
            Some(LPARAM(&item as *const _ as isize)),
        )
        .0 as i32;
        if inserted >= 0 {
            let mut src_wide: Vec<u16> = entry
                .app
                .source
                .label()
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();
            let sub_item = LVITEMW {
                mask: LVIF_TEXT,
                iItem: inserted,
                iSubItem: 1,
                pszText: PWSTR(src_wide.as_mut_ptr()),
                ..Default::default()
            };
            // LVM_SETITEMTEXTW = 0x1000 + 116 = 4212
            let _ = SendMessageW(
                hwnd_lv,
                0x1000 + 116,
                Some(WPARAM(inserted as usize)),
                Some(LPARAM(&sub_item as *const _ as isize)),
            );
        }
    }
}

unsafe fn update_status_label(hwnd: HWND, state: &PickerDialogState) {
    unsafe {
        if let Ok(lbl) = GetDlgItem(Some(hwnd), IDC_STATUS_LABEL) {
            let total = state.all_entries.len();
            let shown = state.filtered_indices.len();
            let text = if !state.discovery_finished {
                format!("Discovering installed applications... ({total} found)")
            } else if state.filter_query.is_empty() {
                format!("{total} installed applications available — select an application to add")
            } else {
                format!("Showing {shown} of {total} applications")
            };
            let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
            let _ = SetWindowTextW(lbl, PCWSTR(wide.as_ptr()));
        }
    }
}

unsafe fn rebuild_filtered_listview(hwnd: HWND, state: &mut PickerDialogState) {
    unsafe {
        let Ok(hwnd_lv) = GetDlgItem(Some(hwnd), IDC_APP_LISTVIEW) else { return };
        let _ = SendMessageW(hwnd_lv, LVM_DELETEALLITEMS, Some(WPARAM(0)), Some(LPARAM(0)));
        state.filtered_indices.clear();

        let q = state.filter_query.trim().to_lowercase();
        for (idx, entry) in state.all_entries.iter().enumerate() {
            if q.is_empty() || entry.app.name.to_lowercase().contains(&q) {
                let row_idx = state.filtered_indices.len() as i32;
                state.filtered_indices.push(idx);
                insert_listview_row(hwnd_lv, row_idx, idx, entry);
            }
        }

        if !state.filtered_indices.is_empty() {
            let sel_flags = LIST_VIEW_ITEM_STATE_FLAGS(LVIS_SELECTED.0 | LVIS_FOCUSED.0);
            let sel_item = LVITEMW {
                stateMask: sel_flags,
                state: sel_flags,
                ..Default::default()
            };
            let _ = SendMessageW(
                hwnd_lv,
                LVM_SETITEMSTATE,
                Some(WPARAM(0)),
                Some(LPARAM(&sel_item as *const _ as isize)),
            );
        }

        update_status_label(hwnd, state);
    }
}

unsafe fn layout_picker_controls(hwnd: HWND) {
    unsafe {
        let mut rc = RECT::default();
        if GetClientRect(hwnd, &mut rc).is_err() {
            return;
        }
        let w = (rc.right - rc.left).max(360);
        let h = (rc.bottom - rc.top).max(260);
        let margin = 14;

        if let Ok(search) = GetDlgItem(Some(hwnd), IDC_SEARCH_EDIT) {
            let _ = SetWindowPos(search, None, margin, 14, w - margin * 2, 28, Default::default());
        }
        if let Ok(status) = GetDlgItem(Some(hwnd), IDC_STATUS_LABEL) {
            let _ = SetWindowPos(status, None, margin, 48, w - margin * 2, 20, Default::default());
        }
        if let Ok(lv) = GetDlgItem(Some(hwnd), IDC_APP_LISTVIEW) {
            let lv_top = 72;
            let lv_h = (h - lv_top - 56).max(100);
            let _ = SetWindowPos(lv, None, margin, lv_top, w - margin * 2, lv_h, Default::default());
        }

        let btn_y = h - 42;
        if let Ok(browse) = GetDlgItem(Some(hwnd), IDC_BROWSE_FILE) {
            let _ = SetWindowPos(browse, None, margin, btn_y, 175, 30, Default::default());
        }
        if let Ok(add_btn) = GetDlgItem(Some(hwnd), IDC_ADD_SELECTED) {
            let _ = SetWindowPos(add_btn, None, w - margin - 224, btn_y, 126, 30, Default::default());
        }
        if let Ok(cancel_btn) = GetDlgItem(Some(hwnd), IDC_CANCEL_BTN) {
            let _ = SetWindowPos(cancel_btn, None, w - margin - 90, btn_y, 90, 30, Default::default());
        }
    }
}

unsafe fn handle_add_selected(hwnd: HWND, state: &mut PickerDialogState) {
    unsafe {
        let Ok(hwnd_lv) = GetDlgItem(Some(hwnd), IDC_APP_LISTVIEW) else { return };
        let sel_row = SendMessageW(
            hwnd_lv,
            LVM_GETNEXTITEM,
            Some(WPARAM(usize::MAX)),
            Some(LPARAM(LVNI_SELECTED as isize)),
        )
        .0 as isize;

        if sel_row < 0 || (sel_row as usize) >= state.filtered_indices.len() {
            let _ = MessageBoxW(
                Some(hwnd),
                w!("Please select an application from the list first."),
                w!("Add Application"),
                MB_OK | MB_ICONINFORMATION,
            );
            return;
        }

        let entry_idx = state.filtered_indices[sel_row as usize];
        let discovered = state.all_entries[entry_idx].app.clone();
        match discovered_app_to_record(&discovered, state.group_id.clone()) {
            Ok(record) => {
                if (state.on_submit)(record) {
                    let _ = DestroyWindow(hwnd);
                } else {
                    let _ = MessageBoxW(
                        Some(hwnd),
                        w!("This application is already added to the current workspace."),
                        w!("Already Added"),
                        MB_OK | MB_ICONINFORMATION,
                    );
                }
            }
            Err(e) => {
                let msg = format!("Could not add application: {e}");
                let wide: Vec<u16> = msg.encode_utf16().chain(std::iter::once(0)).collect();
                let _ = MessageBoxW(
                    Some(hwnd),
                    PCWSTR(wide.as_ptr()),
                    w!("Add Application"),
                    MB_OK | MB_ICONINFORMATION,
                );
            }
        }
    }
}

unsafe fn handle_browse_file(hwnd: HWND, state: &mut PickerDialogState) {
    unsafe {
        let _ = EnableWindow(hwnd, false);
        let picked = pick_application_file(hwnd);
        let _ = EnableWindow(hwnd, true);
        let _ = SetForegroundWindow(hwnd);

        if let Some(path) = picked {
            match crate::apps::add_from_path(&path, state.group_id.clone()) {
                Ok(record) => {
                    if (state.on_submit)(record) {
                        let _ = DestroyWindow(hwnd);
                    } else {
                        let _ = MessageBoxW(
                            Some(hwnd),
                            w!("This application is already added to the current workspace."),
                            w!("Already Added"),
                            MB_OK | MB_ICONINFORMATION,
                        );
                    }
                }
                Err(e) => {
                    let msg = format!("Could not add file: {e}");
                    let wide: Vec<u16> = msg.encode_utf16().chain(std::iter::once(0)).collect();
                    let _ = MessageBoxW(
                        Some(hwnd),
                        PCWSTR(wide.as_ptr()),
                        w!("Add Application"),
                        MB_OK | MB_ICONINFORMATION,
                    );
                }
            }
        }
    }
}

unsafe extern "system" fn picker_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    unsafe {
        match msg {
            WM_CREATE => {
                let createstruct = &*(lparam.0 as *const windows::Win32::UI::WindowsAndMessaging::CREATESTRUCTW);
                let state_ptr = createstruct.lpCreateParams as *mut PickerDialogState;
                SetWindowLongPtrW(
                    hwnd,
                    windows::Win32::UI::WindowsAndMessaging::GWLP_USERDATA,
                    state_ptr as isize,
                );
                let state = &mut *state_ptr;
                let hinst = createstruct.hInstance;

                // 1. Search Edit control
                if let Ok(search) = CreateWindowExW(
                    WINDOW_EX_STYLE::default(),
                    WC_EDITW,
                    w!(""),
                    WS_CHILD | WS_VISIBLE | WS_BORDER | WS_TABSTOP | WINDOW_STYLE(ES_AUTOHSCROLL as u32),
                    14,
                    14,
                    590,
                    28,
                    Some(hwnd),
                    Some(windows::Win32::UI::WindowsAndMessaging::HMENU(IDC_SEARCH_EDIT as *mut _)),
                    Some(hinst),
                    None,
                ) {
                    let _ = SendMessageW(
                        search,
                        WM_SETFONT,
                        Some(WPARAM(state.font_regular.0 as usize)),
                        Some(LPARAM(1)),
                    );
                    let cue = w!("Search installed applications...");
                    let _ = SendMessageW(
                        search,
                        EM_SETCUEBANNER,
                        Some(WPARAM(1)),
                        Some(LPARAM(cue.as_ptr() as isize)),
                    );
                    let _ = SetFocus(Some(search));
                }

                // 2. Status Static label
                if let Ok(status) = CreateWindowExW(
                    WINDOW_EX_STYLE::default(),
                    WC_STATICW,
                    w!("Discovering installed applications..."),
                    WS_CHILD | WS_VISIBLE,
                    14,
                    48,
                    590,
                    20,
                    Some(hwnd),
                    Some(windows::Win32::UI::WindowsAndMessaging::HMENU(IDC_STATUS_LABEL as *mut _)),
                    Some(hinst),
                    None,
                ) {
                    let _ = SendMessageW(
                        status,
                        WM_SETFONT,
                        Some(WPARAM(state.font_regular.0 as usize)),
                        Some(LPARAM(1)),
                    );
                }

                // 3. Native SysListView32
                let lv_style = WS_CHILD
                    | WS_VISIBLE
                    | WS_BORDER
                    | WS_TABSTOP
                    | WINDOW_STYLE(LVS_REPORT | LVS_SINGLESEL | LVS_SHOWSELALWAYS | LVS_SHAREIMAGELISTS);
                if let Ok(lv) = CreateWindowExW(
                    WINDOW_EX_STYLE::default(),
                    WC_LISTVIEWW,
                    w!(""),
                    lv_style,
                    14,
                    72,
                    590,
                    370,
                    Some(hwnd),
                    Some(windows::Win32::UI::WindowsAndMessaging::HMENU(IDC_APP_LISTVIEW as *mut _)),
                    Some(hinst),
                    None,
                ) {
                    let _ = SendMessageW(
                        lv,
                        WM_SETFONT,
                        Some(WPARAM(state.font_regular.0 as usize)),
                        Some(LPARAM(1)),
                    );
                    let ex_style = (LVS_EX_FULLROWSELECT | LVS_EX_DOUBLEBUFFER) as usize;
                    let _ = SendMessageW(
                        lv,
                        LVM_SETEXTENDEDLISTVIEWSTYLE,
                        Some(WPARAM(ex_style)),
                        Some(LPARAM(ex_style as isize)),
                    );
                    let _ = SendMessageW(
                        lv,
                        LVM_SETIMAGELIST,
                        Some(WPARAM(LVSIL_SMALL as usize)),
                        Some(LPARAM(state.imagelist.0 as isize)),
                    );

                    let mut col0_title: Vec<u16> = "Application\0".encode_utf16().collect();
                    let col0 = LVCOLUMNW {
                        mask: LVCF_TEXT | LVCF_WIDTH | LVCF_FMT,
                        fmt: LVCFMT_LEFT,
                        cx: 395,
                        pszText: PWSTR(col0_title.as_mut_ptr()),
                        ..Default::default()
                    };
                    let _ = SendMessageW(
                        lv,
                        LVM_INSERTCOLUMNW,
                        Some(WPARAM(0)),
                        Some(LPARAM(&col0 as *const _ as isize)),
                    );

                    let mut col1_title: Vec<u16> = "Source\0".encode_utf16().collect();
                    let col1 = LVCOLUMNW {
                        mask: LVCF_TEXT | LVCF_WIDTH | LVCF_FMT,
                        fmt: LVCFMT_LEFT,
                        cx: 170,
                        pszText: PWSTR(col1_title.as_mut_ptr()),
                        ..Default::default()
                    };
                    let _ = SendMessageW(
                        lv,
                        LVM_INSERTCOLUMNW,
                        Some(WPARAM(1)),
                        Some(LPARAM(&col1 as *const _ as isize)),
                    );
                }

                // 4. Bottom Action Buttons ("Browse .exe / .lnk...", "Add Application", "Cancel")
                if let Ok(browse_btn) = CreateWindowExW(
                    WINDOW_EX_STYLE::default(),
                    WC_BUTTONW,
                    w!("Browse .exe / .lnk..."),
                    WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(BS_PUSHBUTTON as u32),
                    14,
                    454,
                    175,
                    30,
                    Some(hwnd),
                    Some(windows::Win32::UI::WindowsAndMessaging::HMENU(IDC_BROWSE_FILE as *mut _)),
                    Some(hinst),
                    None,
                ) {
                    let _ = SendMessageW(
                        browse_btn,
                        WM_SETFONT,
                        Some(WPARAM(state.font_regular.0 as usize)),
                        Some(LPARAM(1)),
                    );
                }

                if let Ok(add_btn) = CreateWindowExW(
                    WINDOW_EX_STYLE::default(),
                    WC_BUTTONW,
                    w!("Add Application"),
                    WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(BS_DEFPUSHBUTTON as u32),
                    380,
                    454,
                    126,
                    30,
                    Some(hwnd),
                    Some(windows::Win32::UI::WindowsAndMessaging::HMENU(IDC_ADD_SELECTED as *mut _)),
                    Some(hinst),
                    None,
                ) {
                    let _ = SendMessageW(
                        add_btn,
                        WM_SETFONT,
                        Some(WPARAM(state.font_bold.0 as usize)),
                        Some(LPARAM(1)),
                    );
                }

                if let Ok(cancel_btn) = CreateWindowExW(
                    WINDOW_EX_STYLE::default(),
                    WC_BUTTONW,
                    w!("Cancel"),
                    WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(BS_PUSHBUTTON as u32),
                    514,
                    454,
                    90,
                    30,
                    Some(hwnd),
                    Some(windows::Win32::UI::WindowsAndMessaging::HMENU(IDC_CANCEL_BTN as *mut _)),
                    Some(hinst),
                    None,
                ) {
                    let _ = SendMessageW(
                        cancel_btn,
                        WM_SETFONT,
                        Some(WPARAM(state.font_regular.0 as usize)),
                        Some(LPARAM(1)),
                    );
                }

                layout_picker_controls(hwnd);
                return LRESULT(0);
            }
            WM_SIZE => {
                layout_picker_controls(hwnd);
                return LRESULT(0);
            }
            WM_APP_DISCOVERED => {
                let state_ptr = GetWindowLongPtrW(
                    hwnd,
                    windows::Win32::UI::WindowsAndMessaging::GWLP_USERDATA,
                ) as *mut PickerDialogState;
                if !state_ptr.is_null() {
                    let state = &mut *state_ptr;
                    let batch: Vec<DiscoveredApp> = if let Ok(mut q) = state.incoming_queue.lock() {
                        std::mem::take(&mut *q)
                    } else {
                        Vec::new()
                    };

                    if !batch.is_empty() {
                        let hwnd_lv = GetDlgItem(Some(hwnd), IDC_APP_LISTVIEW).ok();
                        let q = state.filter_query.trim().to_lowercase();
                        for app in batch {
                            let mut img_idx = -1;
                            if let Some(ref ic) = app.icon {
                                if let Some(hicon) = icon_data_to_hicon_32(ic) {
                                    img_idx = ImageList_ReplaceIcon(state.imagelist, -1, hicon);
                                    let _ = DestroyIcon(hicon);
                                }
                            }
                            let entry_idx = state.all_entries.len();
                            let matches_filter = q.is_empty() || app.name.to_lowercase().contains(&q);
                            let entry = PickerEntry {
                                app,
                                image_index: img_idx,
                            };
                            if matches_filter {
                                let row_idx = state.filtered_indices.len() as i32;
                                state.filtered_indices.push(entry_idx);
                                if let Some(lv) = hwnd_lv {
                                    insert_listview_row(lv, row_idx, entry_idx, &entry);
                                    if row_idx == 0 {
                                        let sel_flags =
                                            LIST_VIEW_ITEM_STATE_FLAGS(LVIS_SELECTED.0 | LVIS_FOCUSED.0);
                                        let sel_item = LVITEMW {
                                            stateMask: sel_flags,
                                            state: sel_flags,
                                            ..Default::default()
                                        };
                                        let _ = SendMessageW(
                                            lv,
                                            LVM_SETITEMSTATE,
                                            Some(WPARAM(0)),
                                            Some(LPARAM(&sel_item as *const _ as isize)),
                                        );
                                    }
                                }
                            }
                            state.all_entries.push(entry);
                        }
                        update_status_label(hwnd, state);
                    }
                }
                return LRESULT(0);
            }
            WM_APP_DISCOVERY_DONE => {
                let state_ptr = GetWindowLongPtrW(
                    hwnd,
                    windows::Win32::UI::WindowsAndMessaging::GWLP_USERDATA,
                ) as *mut PickerDialogState;
                if !state_ptr.is_null() {
                    let state = &mut *state_ptr;
                    state.discovery_finished = true;
                    update_status_label(hwnd, state);
                }
                return LRESULT(0);
            }
            WM_COMMAND => {
                let state_ptr = GetWindowLongPtrW(
                    hwnd,
                    windows::Win32::UI::WindowsAndMessaging::GWLP_USERDATA,
                ) as *mut PickerDialogState;
                if !state_ptr.is_null() {
                    let state = &mut *state_ptr;
                    let id = (wparam.0 & 0xFFFF) as i32;
                    let code = ((wparam.0 >> 16) & 0xFFFF) as u16;

                    if id == IDC_SEARCH_EDIT && code == EN_CHANGE {
                        if let Ok(search) = GetDlgItem(Some(hwnd), IDC_SEARCH_EDIT) {
                            let len = GetWindowTextLengthW(search) as usize;
                            let mut buf = vec![0u16; len + 1];
                            let read = GetWindowTextW(search, &mut buf) as usize;
                            state.filter_query = String::from_utf16_lossy(&buf[..read]);
                            rebuild_filtered_listview(hwnd, state);
                        }
                        return LRESULT(0);
                    } else if (id == IDC_ADD_SELECTED || id == IDOK.0) && code == BN_CLICKED {
                        handle_add_selected(hwnd, state);
                        return LRESULT(0);
                    } else if id == IDC_BROWSE_FILE && code == BN_CLICKED {
                        handle_browse_file(hwnd, state);
                        return LRESULT(0);
                    } else if (id == IDC_CANCEL_BTN || id == IDCANCEL.0) && code == BN_CLICKED {
                        state.cancel_flag.store(true, Ordering::Relaxed);
                        let _ = DestroyWindow(hwnd);
                        return LRESULT(0);
                    }
                }
            }
            WM_NOTIFY => {
                let state_ptr = GetWindowLongPtrW(
                    hwnd,
                    windows::Win32::UI::WindowsAndMessaging::GWLP_USERDATA,
                ) as *mut PickerDialogState;
                if !state_ptr.is_null() && lparam.0 != 0 {
                    let hdr = &*(lparam.0 as *const NMHDR);
                    if hdr.idFrom == IDC_APP_LISTVIEW as usize
                        && (hdr.code == LVN_ITEMACTIVATE || hdr.code == NM_DBLCLK)
                    {
                        let _nm = &*(lparam.0 as *const NMITEMACTIVATE);
                        let state = &mut *state_ptr;
                        handle_add_selected(hwnd, state);
                        return LRESULT(0);
                    }
                }
            }
            WM_CLOSE => {
                let state_ptr = GetWindowLongPtrW(
                    hwnd,
                    windows::Win32::UI::WindowsAndMessaging::GWLP_USERDATA,
                ) as *mut PickerDialogState;
                if !state_ptr.is_null() {
                    (*state_ptr).cancel_flag.store(true, Ordering::Relaxed);
                }
                let _ = DestroyWindow(hwnd);
                return LRESULT(0);
            }
            WM_DESTROY => {
                let state_ptr = GetWindowLongPtrW(
                    hwnd,
                    windows::Win32::UI::WindowsAndMessaging::GWLP_USERDATA,
                ) as *mut PickerDialogState;
                if !state_ptr.is_null() {
                    SetWindowLongPtrW(
                        hwnd,
                        windows::Win32::UI::WindowsAndMessaging::GWLP_USERDATA,
                        0,
                    );
                    let state = Box::from_raw(state_ptr);
                    state.cancel_flag.store(true, Ordering::Relaxed);
                    if !state.imagelist.is_invalid() {
                        let _ = ImageList_Destroy(Some(state.imagelist));
                    }
                    if !state.font_regular.is_invalid() {
                        let _ = DeleteObject(HGDIOBJ(state.font_regular.0));
                    }
                    if !state.font_bold.is_invalid() {
                        let _ = DeleteObject(HGDIOBJ(state.font_bold.0));
                    }
                }
                let _ = CloseHandle;
                PostQuitMessage(0);
                return LRESULT(0);
            }
            _ => {}
        }
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }
}
