//! Native Windows application discovery and classic Windows desktop `Add Application` dialog.
//!
//! Discovers applications progressively across three supported Windows sources:
//! 1. Start Menu Shortcuts (`FOLDERID_Programs` for Current User, `FOLDERID_CommonPrograms` for All Users)
//! 2. Microsoft Store / Packaged Applications (`FOLDERID_AppsFolder`)
//! 3. Installed Desktop Applications (`HKLM` 64-bit, `HKLM` 32-bit, and `HKCU` Uninstall registry keys)
//!
//! Presents a traditional Windows desktop dialog (modeled after classic setup wizards such as
//! Inno Setup and NSIS) built with genuine Win32 controls (`WC_EDITW`, `WC_COMBOBOXW`,
//! `WC_LISTVIEWW`, `WC_BUTTONW`, `WC_STATICW`) and standard `IsDialogMessageW` keyboard navigation.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use serde::{Deserialize, Serialize};
use windows::Win32::Foundation::{
    CloseHandle, HWND, LPARAM, LRESULT, RECT, WPARAM,
};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BeginPaint, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS,
    COLOR_BTNFACE, COLOR_GRAYTEXT, COLOR_WINDOW, COLOR_WINDOWTEXT, CreateBitmap,
    CreateDIBSection, CreateFontW, CreateSolidBrush, DEFAULT_CHARSET, DIB_RGB_COLORS,
    DeleteObject, EndPaint, FF_DONTCARE, FW_BOLD, FW_NORMAL, FillRect, GetDC, GetSysColor,
    GetSysColorBrush, HBITMAP, HBRUSH, HFONT, HGDIOBJ, InvalidateRect, OUT_DEFAULT_PRECIS,
    PAINTSTRUCT, ReleaseDC, SelectObject, SetBkMode, SetTextColor, TRANSPARENT, TextOutW,
};
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Memory::{
    GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock,
};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_32KEY, KEY_WOW64_64KEY,
    REG_SAM_FLAGS, REG_VALUE_TYPE, RegCloseKey, RegEnumKeyExW, RegOpenKeyExW,
    RegQueryValueExW,
};
use windows::Win32::UI::Controls::{
    EM_SETSEL, HIMAGELIST, ICC_LISTVIEW_CLASSES, ICC_STANDARD_CLASSES, ILC_COLOR32,
    INITCOMMONCONTROLSEX, ImageList_Create, ImageList_Destroy, ImageList_ReplaceIcon,
    InitCommonControlsEx, LIST_VIEW_ITEM_STATE_FLAGS, LVCF_FMT, LVCF_TEXT, LVCF_WIDTH,
    LVCFMT_LEFT, LVCOLUMNW, LVIF_IMAGE, LVIF_PARAM, LVIF_TEXT, LVIS_FOCUSED, LVIS_SELECTED,
    LVITEMW, LVM_DELETEALLITEMS, LVM_GETNEXTITEM, LVM_INSERTCOLUMNW, LVM_INSERTITEMW,
    LVM_SETEXTENDEDLISTVIEWSTYLE, LVM_SETIMAGELIST, LVM_SETITEMSTATE, LVN_ITEMACTIVATE,
    LVNI_SELECTED, LVS_EX_DOUBLEBUFFER, LVS_EX_FULLROWSELECT, LVS_EX_GRIDLINES, LVS_REPORT,
    LVS_SHAREIMAGELISTS, LVS_SHOWSELALWAYS, LVSIL_SMALL, NM_DBLCLK, NMHDR, NMITEMACTIVATE,
     WC_BUTTONW, WC_COMBOBOXW, WC_EDITW, WC_LISTVIEWW, WC_STATICW,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    EnableWindow, GetKeyState, SetFocus, VK_A, VK_C, VK_CONTROL, VK_F, VK_Y, VK_Z,
};
use windows::Win32::UI::Shell::{
    BHID_EnumItems, DefSubclassProc, FOLDERID_AppsFolder, FOLDERID_CommonPrograms,
    FOLDERID_Programs, IEnumShellItems, IShellItem, KF_FLAG_DEFAULT, RemoveWindowSubclass,
    SHCreateItemFromParsingName, SHGetKnownFolderItem, SHGetKnownFolderPath, SetWindowSubclass,
    SIGDN_FILESYSPATH, SIGDN_NORMALDISPLAY, SIGDN_PARENTRELATIVEPARSING,
};
use windows::Win32::UI::WindowsAndMessaging::{
    BS_DEFPUSHBUTTON, BS_PUSHBUTTON, CB_ADDSTRING, CB_GETCURSEL, CB_SETCURSEL, CBS_DROPDOWNLIST,
    CBN_SELCHANGE, CreateIconIndirect, CreateWindowExW, DefWindowProcW, DestroyIcon,
    DestroyWindow, DispatchMessageW, ES_AUTOHSCROLL, GetClientRect, GetDlgItem, GetMessageW,
    GetSystemMetrics, GetWindowLongPtrW, GetWindowTextLengthW, GetWindowTextW, HICON, HMENU,
    ICONINFO, IDC_ARROW, IDCANCEL, IDOK, IsDialogMessageW, LoadCursorW, MB_ICONINFORMATION,
    MB_OK, MSG, MessageBoxW, PostQuitMessage, PostMessageW, RegisterClassW, SM_CXSCREEN,
    SM_CYSCREEN, SW_SHOW, SendMessageW, SetForegroundWindow, SetWindowLongPtrW, SetWindowPos,
    SetWindowTextW, ShowWindow, TranslateMessage, WINDOW_EX_STYLE, WINDOW_STYLE, WM_APP,
    WM_CHAR, WM_CLOSE, WM_COMMAND, WM_CREATE, WM_CTLCOLORSTATIC, WM_DESTROY, WM_ERASEBKGND,
    WM_GETMINMAXINFO, WM_KEYDOWN, WM_NOTIFY, WM_PAINT, WM_SETFONT, WM_SIZE, WM_UNDO, WNDCLASSW,
    WS_CAPTION, WS_CHILD, WS_CLIPCHILDREN, WS_EX_CLIENTEDGE, WS_MAXIMIZEBOX,
    WS_MINIMIZEBOX, WS_OVERLAPPED, WS_SYSMENU, WS_TABSTOP, WS_THICKFRAME, WS_VISIBLE,
    MINMAXINFO,
};
use windows::core::{PCWSTR, PWSTR, w};

use crate::apps::{
    ComGuard, IconData, display_name, extract_icon, extract_icon_sized, extract_icon_from_path,
    extract_icon_from_path_sized, is_noise, pick_application_file, resolve_executable_display_name,
    resolve_installed_display_name, resolve_packaged_display_name, resolve_shortcut,
    resolve_shortcut_display_name,
};
use crate::config::AppRecord;
use crate::log;

/// Source category from which an application was discovered.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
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
            DiscoverySource::PackagedApp => "Windows / Store App",
            DiscoverySource::InstalledRegistry => "Installed Program",
        }
    }
}

/// Discovered Windows application metadata with clean user-facing title separated from internal metadata.
#[derive(Clone, Serialize, Deserialize)]
pub struct DiscoveredApp {
    pub identity_key: String,
    pub name: String,
    pub target: String,
    pub arguments: String,
    pub working_dir: String,
    pub source: DiscoverySource,
    #[serde(default)]
    pub internal_comment: String,
    #[serde(skip)]
    pub icon: Option<Arc<IconData>>,
    #[serde(default)]
    pub full_bleed: bool,
}

static DISCOVERY_CACHE: OnceLock<Mutex<HashMap<String, DiscoveredApp>>> = OnceLock::new();

fn discovery_cache() -> &'static Mutex<HashMap<String, DiscoveredApp>> {
    DISCOVERY_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Frees all cached discovery entries when the Add Application dialog is closed.
pub fn clear_discovery_cache() {
    if let Ok(mut cache) = discovery_cache().lock() {
        cache.clear();
        cache.shrink_to_fit();
    }
}

/// Returns the `%LOCALAPPDATA%\GridLauncher\Installed Applications` directory.
#[allow(dead_code)]
pub fn installed_applications_shell_dir() -> Option<PathBuf> {
    let base = std::env::var_os("LOCALAPPDATA")?;
    let dir = PathBuf::from(base)
        .join("GridLauncher")
        .join("Installed Applications");
    let _ = std::fs::create_dir_all(&dir);
    Some(dir)
}

/// Starts a non-blocking background discovery warm-up if explicitly requested.
/// To preserve low idle memory consumption (~20-40 MB RAM), full discovery is deferred
/// to when the Add Application dialog is actually opened.
#[allow(dead_code)]
pub fn start_background_discovery_warmup() {
    // Discovery runs on-demand with progressive streaming when the dialog is opened,
    // avoiding mass startup memory consumption and duplicate background jobs.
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
        " crt ",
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

fn get_or_extract_icon_for_path(
    identity_key: &str,
    primary_path: &Path,
    fallback_path: Option<&Path>,
) -> (Option<Arc<IconData>>, bool) {
    if let Ok(cache) = discovery_cache().lock() {
        if let Some(existing) = cache.get(identity_key) {
            if existing.icon.is_some() {
                return (existing.icon.clone(), existing.full_bleed);
            }
        }
    }
    let res = extract_icon_from_path_sized(primary_path, 24).or_else(|e| {
        if let Some(fb) = fallback_path {
            extract_icon_from_path_sized(fb, 24)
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
                            match extract_icon_sized(&item, 24) {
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

        if let Some(raw_icon) = read_reg_sz(key, w!("DisplayIcon")) {
            if let Some(exe_path) = parse_executable_from_display_icon(&raw_icon) {
                return Some((display_name, exe_path));
            }
        }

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

    let mut h: u64 = 0xcbf29ce484222325;
    for b in app.identity_key.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    let app_id = format!("app-{h:012x}");
    let icon_name = crate::cache::icon_file_name(&app_id);

    let (icon_data, full_bleed) = if let Some(ref ic) = app.icon.as_ref().filter(|ic| ic.width >= 128) {
        (
            IconData {
                width: ic.width,
                height: ic.height,
                rgba: ic.rgba.clone(),
            },
            app.full_bleed,
        )
    } else if let Some(cached) = discovery_cache()
        .lock()
        .ok()
        .and_then(|c| c.get(&app.identity_key).cloned())
        .and_then(|c| c.icon.filter(|ic| ic.width >= 128).map(|ic| (ic, c.full_bleed)))
    {
        (
            IconData {
                width: cached.0.width,
                height: cached.0.height,
                rgba: cached.0.rgba.clone(),
            },
            cached.1,
        )
    } else if let Some(aumid) = app.target.strip_prefix("shell:AppsFolder\\") {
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
    };

    if let Some(icons_dir) = crate::cache::cache_dir().map(|d| d.join("icons")) {
        let _ = std::fs::create_dir_all(&icons_dir);
        let icon_path = icons_dir.join(&icon_name);
        if let Err(e) = crate::cache::write_png(&icon_path, &icon_data) {
            log!("discovery: warning: failed to write icon PNG: {e}");
        }
    }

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
        grid_col: -1,
        grid_row: -1,
        extra: std::collections::HashMap::new(),
    })
}

// =============================================================================
// Classic Windows Desktop Add Application Dialog (Inno Setup / NSIS Style)
// =============================================================================

const WM_APP_DISCOVERED: u32 = WM_APP + 42;
const WM_APP_DISCOVERY_DONE: u32 = WM_APP + 43;

const IDC_FILTER_LABEL: i32 = 1001;
const IDC_SEARCH_EDIT: i32 = 1002;
const IDC_SOURCE_LABEL: i32 = 1003;
const IDC_SOURCE_COMBO: i32 = 1004;
const IDC_APP_LISTVIEW: i32 = 1005;
const IDC_STATUS_LABEL: i32 = 1006;
const IDC_BROWSE_FILE: i32 = 1007;

const EN_CHANGE: u16 = 0x0300;
const BN_CLICKED: u16 = 0;

static ACTIVE_PICKER_HWND: AtomicIsize = AtomicIsize::new(0);
static PICKER_CLASS_REGISTERED: OnceLock<()> = OnceLock::new();

struct PickerEntry {
    app: DiscoveredApp,
    image_index: i32,
}

struct EditHistoryState {
    undo_stack: Vec<String>,
    redo_stack: Vec<String>,
    last_text: String,
    internal_change: bool,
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
    source_filter: usize, // 0 = All, 1 = StartMenuUser, 2 = StartMenuCommon, 3 = PackagedApp, 4 = InstalledRegistry
    discovery_finished: bool,
    imagelist: HIMAGELIST,
    font_regular: HFONT,
    font_bold: HFONT,
    edit_history: EditHistoryState,
    on_submit: Box<dyn Fn(AppRecord) -> bool + Send + Sync + 'static>,
}

/// Opens the Classic Windows Desktop `Add Application` dialog on a dedicated Win32 GUI thread.
///
/// - Resembles traditional Windows desktop software (Inno Setup / NSIS / Classic Windows Setup Wizard)
///   with a clean white header banner, etched separator lines, neutral gray dialog surface, and
///   standard Win32 controls (`Edit`, `ComboBox`, `SysListView32`, `Button`, `Static`).
/// - Uses `IsDialogMessageW` for authentic Windows `Tab` / `Shift+Tab` focus traversal, `Enter` default
///   button activation, and `Escape` cancellation.
/// - Supports full Windows keyboard shortcuts (`Ctrl+A`, `Ctrl+C`, `Ctrl+V`, `Ctrl+X`, `Ctrl+Z`,
///   `Ctrl+Y`, `Shift+Arrow`, `Home`/`End`, `Ctrl+Left/Right`, `Ctrl+F`) in both the filter input
///   and the application list.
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
                    lpszClassName: w!("GridLauncher_ClassicSetupAppPicker_v2"),
                    ..Default::default()
                };
                let _ = RegisterClassW(&wc);
            });

            let cancel_flag = Arc::new(AtomicBool::new(false));
            let incoming_queue: Arc<Mutex<Vec<DiscoveredApp>>> = Arc::new(Mutex::new(Vec::new()));
            let imagelist = ImageList_Create(20, 20, ILC_COLOR32, 128, 64);

            // Standard Windows 9pt Segoe UI (-12px at 96 DPI) for classic desktop software
            let font_regular = CreateFontW(
                -12,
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
                -13,
                0,
                0,
                0,
                FW_BOLD.0 as i32,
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
                source_filter: 0,
                discovery_finished: false,
                imagelist,
                font_regular,
                font_bold,
                edit_history: EditHistoryState {
                    undo_stack: vec![String::new()],
                    redo_stack: Vec::new(),
                    last_text: String::new(),
                    internal_change: false,
                },
                on_submit: on_submit_box,
            });
            let state_ptr = Box::into_raw(state);

            let win_w = 660;
            let win_h = 520;
            let screen_w = GetSystemMetrics(SM_CXSCREEN);
            let screen_h = GetSystemMetrics(SM_CYSCREEN);
            let win_x = ((screen_w - win_w) / 2).max(40);
            let win_y = ((screen_h - win_h) / 2).max(40);

            let hwnd_res = CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                w!("GridLauncher_ClassicSetupAppPicker_v2"),
                w!("Add Application"),
                WS_OVERLAPPED
                    | WS_CAPTION
                    | WS_SYSMENU
                    | WS_MINIMIZEBOX
                    | WS_MAXIMIZEBOX
                    | WS_THICKFRAME
                    | WS_CLIPCHILDREN,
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

            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = SetForegroundWindow(hwnd);
            if let Ok(search) = GetDlgItem(Some(hwnd), IDC_SEARCH_EDIT) {
                let _ = SetFocus(Some(search));
            }

            // Spawn background progressive discovery thread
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

            // Standard Win32 dialog message loop using IsDialogMessageW for native Tab / Shift+Tab / Enter / Escape
            let mut msg = MSG::default();
            while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                if !IsDialogMessageW(hwnd, &msg).as_bool() {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }

            cancel_flag.store(true, Ordering::Relaxed);
            ACTIVE_PICKER_HWND.store(0, Ordering::SeqCst);
            if owner_raw != 0 {
                let _ = SetForegroundWindow(HWND(owner_raw as *mut _));
            }
        }
    });
}

/// Converts a 192x192 RGBA `IconData` to a 20x20 32-bit premultiplied BGRA `HICON` for the classic list view.
unsafe fn icon_data_to_hicon_20(icon: &IconData) -> Option<HICON> {
    unsafe {
        let dst_w = 20usize;
        let dst_h = 20usize;
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: dst_w as i32,
                biHeight: -(dst_h as i32),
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

        let mask_bytes = vec![0u8; ((dst_w + 15) / 16) * 2 * dst_h];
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

fn matches_entry_filter(entry: &PickerEntry, query_lower: &str, source_filter: usize) -> bool {
    let source_ok = match source_filter {
        1 => entry.app.source == DiscoverySource::StartMenuUser,
        2 => entry.app.source == DiscoverySource::StartMenuCommon,
        3 => entry.app.source == DiscoverySource::PackagedApp,
        4 => entry.app.source == DiscoverySource::InstalledRegistry,
        _ => true,
    };
    if !source_ok {
        return false;
    }
    if query_lower.is_empty() {
        return true;
    }
    entry.app.name.to_lowercase().contains(query_lower)
        || entry.app.target.to_lowercase().contains(query_lower)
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
            let sub1 = LVITEMW {
                mask: LVIF_TEXT,
                iItem: inserted,
                iSubItem: 1,
                pszText: PWSTR(src_wide.as_mut_ptr()),
                ..Default::default()
            };
            let _ = SendMessageW(
                hwnd_lv,
                0x1000 + 116, // LVM_SETITEMTEXTW
                Some(WPARAM(inserted as usize)),
                Some(LPARAM(&sub1 as *const _ as isize)),
            );

            let mut target_wide: Vec<u16> = entry
                .app
                .target
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();
            let sub2 = LVITEMW {
                mask: LVIF_TEXT,
                iItem: inserted,
                iSubItem: 2,
                pszText: PWSTR(target_wide.as_mut_ptr()),
                ..Default::default()
            };
            let _ = SendMessageW(
                hwnd_lv,
                0x1000 + 116, // LVM_SETITEMTEXTW
                Some(WPARAM(inserted as usize)),
                Some(LPARAM(&sub2 as *const _ as isize)),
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
                format!("Discovering applications... ({total} found)")
            } else if state.filter_query.is_empty() && state.source_filter == 0 {
                format!("{total} applications available")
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
            if matches_entry_filter(entry, &q, state.source_filter) {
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
        let w = (rc.right - rc.left).max(460);
        let h = (rc.bottom - rc.top).max(320);
        let margin = 12;
        let top_bar_y = 70;

        // Filter label + Filter Edit + Source label + Source ComboBox
        let combo_w = 185;
        let source_lbl_w = 46;
        let filter_lbl_w = 38;
        let edit_w = (w - margin * 2 - filter_lbl_w - source_lbl_w - combo_w - 20).max(120);

        if let Ok(flbl) = GetDlgItem(Some(hwnd), IDC_FILTER_LABEL) {
            let _ = SetWindowPos(flbl, None, margin, top_bar_y + 4, filter_lbl_w, 20, Default::default());
        }
        if let Ok(search) = GetDlgItem(Some(hwnd), IDC_SEARCH_EDIT) {
            let _ = SetWindowPos(
                search,
                None,
                margin + filter_lbl_w + 4,
                top_bar_y,
                edit_w,
                23,
                Default::default(),
            );
        }
        let source_x = margin + filter_lbl_w + 4 + edit_w + 12;
        if let Ok(slbl) = GetDlgItem(Some(hwnd), IDC_SOURCE_LABEL) {
            let _ = SetWindowPos(slbl, None, source_x, top_bar_y + 4, source_lbl_w, 20, Default::default());
        }
        if let Ok(combo) = GetDlgItem(Some(hwnd), IDC_SOURCE_COMBO) {
            let _ = SetWindowPos(
                combo,
                None,
                source_x + source_lbl_w + 4,
                top_bar_y,
                combo_w,
                200,
                Default::default(),
            );
        }

        // Application ListView
        let lv_top = top_bar_y + 31;
        let footer_h = 46;
        let lv_h = (h - lv_top - footer_h - 10).max(120);
        if let Ok(lv) = GetDlgItem(Some(hwnd), IDC_APP_LISTVIEW) {
            let _ = SetWindowPos(lv, None, margin, lv_top, w - margin * 2, lv_h, Default::default());
        }

        // Footer controls (Status text, Browse..., Add, Cancel)
        let btn_y = h - 34;
        if let Ok(status) = GetDlgItem(Some(hwnd), IDC_STATUS_LABEL) {
            let _ = SetWindowPos(status, None, margin, btn_y + 5, 230, 20, Default::default());
        }
        let btn_w = 86;
        let btn_h = 24;
        let cancel_x = w - margin - btn_w;
        let add_x = cancel_x - 8 - btn_w;
        let browse_x = add_x - 12 - 96;

        if let Ok(browse) = GetDlgItem(Some(hwnd), IDC_BROWSE_FILE) {
            let _ = SetWindowPos(browse, None, browse_x, btn_y, 96, btn_h, Default::default());
        }
        if let Ok(add_btn) = GetDlgItem(Some(hwnd), IDOK.0) {
            let _ = SetWindowPos(add_btn, None, add_x, btn_y, btn_w, btn_h, Default::default());
        }
        if let Ok(cancel_btn) = GetDlgItem(Some(hwnd), IDCANCEL.0) {
            let _ = SetWindowPos(cancel_btn, None, cancel_x, btn_y, btn_w, btn_h, Default::default());
        }

        let _ = InvalidateRect(Some(hwnd), None, true);
    }
}

unsafe fn handle_add_selected(hwnd: HWND, state: &mut PickerDialogState) {
    unsafe {
        let Ok(hwnd_lv) = GetDlgItem(Some(hwnd), IDC_APP_LISTVIEW) else { return };
        let mut selected_rows = Vec::new();
        let mut row = -1isize;
        loop {
            row = SendMessageW(
                hwnd_lv,
                LVM_GETNEXTITEM,
                Some(WPARAM(row as usize)),
                Some(LPARAM(LVNI_SELECTED as isize)),
            )
            .0;
            if row < 0 {
                break;
            }
            if (row as usize) < state.filtered_indices.len() {
                selected_rows.push(row as usize);
            }
        }

        if selected_rows.is_empty() {
            let _ = MessageBoxW(
                Some(hwnd),
                w!("Please select an application from the list, or click Browse to locate a file."),
                w!("Add Application"),
                MB_OK | MB_ICONINFORMATION,
            );
            return;
        }

        let mut added_any = false;
        let mut duplicate_count = 0usize;
        for sel_row in selected_rows {
            let entry_idx = state.filtered_indices[sel_row];
            let discovered = state.all_entries[entry_idx].app.clone();
            match discovered_app_to_record(&discovered, state.group_id.clone()) {
                Ok(record) => {
                    if (state.on_submit)(record) {
                        added_any = true;
                    } else {
                        duplicate_count += 1;
                    }
                }
                Err(e) => {
                    log!("add_app: failed to convert discovered app: {e}");
                }
            }
        }

        if added_any {
            state.cancel_flag.store(true, Ordering::Relaxed);
            let _ = DestroyWindow(hwnd);
        } else if duplicate_count > 0 {
            let _ = MessageBoxW(
                Some(hwnd),
                w!("The selected application is already added to the current workspace."),
                w!("Already Added"),
                MB_OK | MB_ICONINFORMATION,
            );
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
                        state.cancel_flag.store(true, Ordering::Relaxed);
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

unsafe fn copy_text_to_clipboard(hwnd: HWND, text: &str) {
    unsafe {
        if OpenClipboard(Some(hwnd)).is_ok() {
            let _ = EmptyClipboard();
            let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
            let byte_len = wide.len() * 2;
            if let Ok(hmem) = GlobalAlloc(GMEM_MOVEABLE, byte_len) {
                let ptr = GlobalLock(hmem);
                if !ptr.is_null() {
                    std::ptr::copy_nonoverlapping(wide.as_ptr() as *const u8, ptr as *mut u8, byte_len);
                    let _ = GlobalUnlock(hmem);
                    // CF_UNICODETEXT = 13
                    let _ = SetClipboardData(13u32, Some(windows::Win32::Foundation::HANDLE(hmem.0)));
                }
            }
            let _ = CloseClipboard();
        }
    }
}

/// Subclass for the Filter `WC_EDITW` control to guarantee `Ctrl+A` (Select All), `Ctrl+Z` (Undo),
/// and `Ctrl+Y` (Redo) alongside standard Win32 `Ctrl+C`, `Ctrl+V`, `Ctrl+X`, `Shift+Arrow`,
/// `Home`/`End`, and `Ctrl+Left/Right`.
unsafe extern "system" fn filter_edit_subclass_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _id: usize,
    data: usize,
) -> LRESULT {
    unsafe {
        let state_ptr = data as *mut PickerDialogState;
        let ctrl_down = (GetKeyState(VK_CONTROL.0 as i32) as u16 & 0x8000) != 0;

        if msg == WM_KEYDOWN && ctrl_down {
            let vk = wparam.0 as u16;
            if vk == VK_A.0 {
                // Select all text in the focused Edit control
                let _ = SendMessageW(hwnd, EM_SETSEL, Some(WPARAM(0)), Some(LPARAM(-1)));
                return LRESULT(0);
            } else if vk == VK_Z.0 && !state_ptr.is_null() {
                let state = &mut *state_ptr;
                if state.edit_history.undo_stack.len() > 1 {
                    if let Some(current) = state.edit_history.undo_stack.pop() {
                        state.edit_history.redo_stack.push(current);
                    }
                    if let Some(prev) = state.edit_history.undo_stack.last().cloned() {
                        state.edit_history.internal_change = true;
                        state.edit_history.last_text = prev.clone();
                        let wide: Vec<u16> = prev.encode_utf16().chain(std::iter::once(0)).collect();
                        let _ = SetWindowTextW(hwnd, PCWSTR(wide.as_ptr()));
                        let end_pos = prev.encode_utf16().count() as isize;
                        let _ = SendMessageW(hwnd, EM_SETSEL, Some(WPARAM(end_pos as usize)), Some(LPARAM(end_pos)));
                        state.edit_history.internal_change = false;
                        return LRESULT(0);
                    }
                }
                let _ = SendMessageW(hwnd, WM_UNDO, Some(WPARAM(0)), Some(LPARAM(0)));
                return LRESULT(0);
            } else if vk == VK_Y.0 && !state_ptr.is_null() {
                let state = &mut *state_ptr;
                if let Some(next_text) = state.edit_history.redo_stack.pop() {
                    state.edit_history.internal_change = true;
                    state.edit_history.last_text = next_text.clone();
                    state.edit_history.undo_stack.push(next_text.clone());
                    let wide: Vec<u16> = next_text.encode_utf16().chain(std::iter::once(0)).collect();
                    let _ = SetWindowTextW(hwnd, PCWSTR(wide.as_ptr()));
                    let end_pos = next_text.encode_utf16().count() as isize;
                    let _ = SendMessageW(hwnd, EM_SETSEL, Some(WPARAM(end_pos as usize)), Some(LPARAM(end_pos)));
                    state.edit_history.internal_change = false;
                }
                return LRESULT(0);
            }
        } else if msg == WM_CHAR && ctrl_down {
            // Suppress control character insertion (0x01 for Ctrl+A, 0x19 for Ctrl+Y, 0x1A for Ctrl+Z)
            let ch = wparam.0 as u8;
            if ch == 1 || ch == 25 || ch == 26 {
                return LRESULT(0);
            }
        }
        DefSubclassProc(hwnd, msg, wparam, lparam)
    }
}

/// Subclass for the `SysListView32` control to support `Ctrl+A` (Select All items),
/// `Ctrl+C` (Copy selected application info to Clipboard), and `Ctrl+F` (Focus filter box).
unsafe extern "system" fn listview_subclass_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _id: usize,
    data: usize,
) -> LRESULT {
    unsafe {
        let dialog_hwnd = HWND(data as *mut _);
        let ctrl_down = (GetKeyState(VK_CONTROL.0 as i32) as u16 & 0x8000) != 0;

        if msg == WM_KEYDOWN && ctrl_down {
            let vk = wparam.0 as u16;
            if vk == VK_A.0 {
                // Select all items in the list view (i = -1 selects all rows)
                let sel_item = LVITEMW {
                    stateMask: LVIS_SELECTED,
                    state: LVIS_SELECTED,
                    ..Default::default()
                };
                let _ = SendMessageW(
                    hwnd,
                    LVM_SETITEMSTATE,
                    Some(WPARAM(usize::MAX)),
                    Some(LPARAM(&sel_item as *const _ as isize)),
                );
                return LRESULT(0);
            } else if vk == VK_F.0 {
                if let Ok(search) = GetDlgItem(Some(dialog_hwnd), IDC_SEARCH_EDIT) {
                    let _ = SetFocus(Some(search));
                    let _ = SendMessageW(search, EM_SETSEL, Some(WPARAM(0)), Some(LPARAM(-1)));
                }
                return LRESULT(0);
            } else if vk == VK_C.0 {
                let state_ptr = GetWindowLongPtrW(
                    dialog_hwnd,
                    windows::Win32::UI::WindowsAndMessaging::GWLP_USERDATA,
                ) as *mut PickerDialogState;
                if !state_ptr.is_null() {
                    let state = &*state_ptr;
                    let mut lines = Vec::new();
                    let mut row = -1isize;
                    loop {
                        row = SendMessageW(
                            hwnd,
                            LVM_GETNEXTITEM,
                            Some(WPARAM(row as usize)),
                            Some(LPARAM(LVNI_SELECTED as isize)),
                        )
                        .0;
                        if row < 0 {
                            break;
                        }
                        if let Some(&entry_idx) = state.filtered_indices.get(row as usize) {
                            let app = &state.all_entries[entry_idx].app;
                            lines.push(format!("{}\t{}", app.name, app.target));
                        }
                    }
                    if !lines.is_empty() {
                        copy_text_to_clipboard(dialog_hwnd, &lines.join("\r\n"));
                    }
                }
                return LRESULT(0);
            }
        }
        DefSubclassProc(hwnd, msg, wparam, lparam)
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

                // 1. "Filter:" Label
                if let Ok(flbl) = CreateWindowExW(
                    WINDOW_EX_STYLE::default(),
                    WC_STATICW,
                    w!("&Filter:"),
                    WS_CHILD | WS_VISIBLE,
                    12,
                    74,
                    38,
                    20,
                    Some(hwnd),
                    Some(HMENU(IDC_FILTER_LABEL as *mut _)),
                    Some(hinst),
                    None,
                ) {
                    let _ = SendMessageW(
                        flbl,
                        WM_SETFONT,
                        Some(WPARAM(state.font_regular.0 as usize)),
                        Some(LPARAM(1)),
                    );
                }

                // 2. Native Filter Edit Box (Tab Stop #1)
                if let Ok(search) = CreateWindowExW(
                    WS_EX_CLIENTEDGE,
                    WC_EDITW,
                    w!(""),
                    WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(ES_AUTOHSCROLL as u32),
                    54,
                    70,
                    310,
                    23,
                    Some(hwnd),
                    Some(HMENU(IDC_SEARCH_EDIT as *mut _)),
                    Some(hinst),
                    None,
                ) {
                    let _ = SendMessageW(
                        search,
                        WM_SETFONT,
                        Some(WPARAM(state.font_regular.0 as usize)),
                        Some(LPARAM(1)),
                    );
                    let _ = SetWindowSubclass(
                        search,
                        Some(filter_edit_subclass_proc),
                        1,
                        state_ptr as usize,
                    );
                }

                // 3. "Source:" Label
                if let Ok(slbl) = CreateWindowExW(
                    WINDOW_EX_STYLE::default(),
                    WC_STATICW,
                    w!("&Source:"),
                    WS_CHILD | WS_VISIBLE,
                    376,
                    74,
                    46,
                    20,
                    Some(hwnd),
                    Some(HMENU(IDC_SOURCE_LABEL as *mut _)),
                    Some(hinst),
                    None,
                ) {
                    let _ = SendMessageW(
                        slbl,
                        WM_SETFONT,
                        Some(WPARAM(state.font_regular.0 as usize)),
                        Some(LPARAM(1)),
                    );
                }

                // 4. Native Source Filter ComboBox Dropdown (Tab Stop #2)
                if let Ok(combo) = CreateWindowExW(
                    WINDOW_EX_STYLE::default(),
                    WC_COMBOBOXW,
                    w!(""),
                    WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(CBS_DROPDOWNLIST as u32),
                    426,
                    70,
                    185,
                    200,
                    Some(hwnd),
                    Some(HMENU(IDC_SOURCE_COMBO as *mut _)),
                    Some(hinst),
                    None,
                ) {
                    let _ = SendMessageW(
                        combo,
                        WM_SETFONT,
                        Some(WPARAM(state.font_regular.0 as usize)),
                        Some(LPARAM(1)),
                    );
                    for label in [
                        w!("All Installed Applications"),
                        w!("Start Menu (Current User)"),
                        w!("Start Menu (All Users)"),
                        w!("Windows / Store Apps"),
                        w!("Installed Programs"),
                    ] {
                        let _ = SendMessageW(
                            combo,
                            CB_ADDSTRING,
                            Some(WPARAM(0)),
                            Some(LPARAM(label.as_ptr() as isize)),
                        );
                    }
                    let _ = SendMessageW(combo, CB_SETCURSEL, Some(WPARAM(0)), Some(LPARAM(0)));
                }

                // 5. Native SysListView32 (Tab Stop #3)
                let lv_style = WS_CHILD
                    | WS_VISIBLE
                    | WS_TABSTOP
                    | WINDOW_STYLE(LVS_REPORT | LVS_SHOWSELALWAYS | LVS_SHAREIMAGELISTS);
                if let Ok(lv) = CreateWindowExW(
                    WS_EX_CLIENTEDGE,
                    WC_LISTVIEWW,
                    w!(""),
                    lv_style,
                    12,
                    101,
                    620,
                    320,
                    Some(hwnd),
                    Some(HMENU(IDC_APP_LISTVIEW as *mut _)),
                    Some(hinst),
                    None,
                ) {
                    let _ = SendMessageW(
                        lv,
                        WM_SETFONT,
                        Some(WPARAM(state.font_regular.0 as usize)),
                        Some(LPARAM(1)),
                    );
                    let ex_style = (LVS_EX_FULLROWSELECT | LVS_EX_DOUBLEBUFFER | LVS_EX_GRIDLINES) as usize;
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

                    let mut col0_title: Vec<u16> = "Application Name\0".encode_utf16().collect();
                    let col0 = LVCOLUMNW {
                        mask: LVCF_TEXT | LVCF_WIDTH | LVCF_FMT,
                        fmt: LVCFMT_LEFT,
                        cx: 240,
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
                        cx: 135,
                        pszText: PWSTR(col1_title.as_mut_ptr()),
                        ..Default::default()
                    };
                    let _ = SendMessageW(
                        lv,
                        LVM_INSERTCOLUMNW,
                        Some(WPARAM(1)),
                        Some(LPARAM(&col1 as *const _ as isize)),
                    );

                    let mut col2_title: Vec<u16> = "Target / Location\0".encode_utf16().collect();
                    let col2 = LVCOLUMNW {
                        mask: LVCF_TEXT | LVCF_WIDTH | LVCF_FMT,
                        fmt: LVCFMT_LEFT,
                        cx: 225,
                        pszText: PWSTR(col2_title.as_mut_ptr()),
                        ..Default::default()
                    };
                    let _ = SendMessageW(
                        lv,
                        LVM_INSERTCOLUMNW,
                        Some(WPARAM(2)),
                        Some(LPARAM(&col2 as *const _ as isize)),
                    );

                    let _ = SetWindowSubclass(
                        lv,
                        Some(listview_subclass_proc),
                        2,
                        hwnd.0 as usize,
                    );
                }

                // 6. Status Label in Footer
                if let Ok(status) = CreateWindowExW(
                    WINDOW_EX_STYLE::default(),
                    WC_STATICW,
                    w!("Discovering applications..."),
                    WS_CHILD | WS_VISIBLE,
                    12,
                    445,
                    230,
                    20,
                    Some(hwnd),
                    Some(HMENU(IDC_STATUS_LABEL as *mut _)),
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

                // 7. Footer Buttons: "&Browse..." (Tab Stop #4), "&Add" (Default Button, IDOK, Tab Stop #5), "Cancel" (IDCANCEL, Tab Stop #6)
                if let Ok(browse_btn) = CreateWindowExW(
                    WINDOW_EX_STYLE::default(),
                    WC_BUTTONW,
                    w!("&Browse..."),
                    WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(BS_PUSHBUTTON as u32),
                    330,
                    440,
                    96,
                    24,
                    Some(hwnd),
                    Some(HMENU(IDC_BROWSE_FILE as *mut _)),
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
                    w!("&Add"),
                    WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(BS_DEFPUSHBUTTON as u32),
                    438,
                    440,
                    86,
                    24,
                    Some(hwnd),
                    Some(HMENU(IDOK.0 as *mut _)),
                    Some(hinst),
                    None,
                ) {
                    let _ = SendMessageW(
                        add_btn,
                        WM_SETFONT,
                        Some(WPARAM(state.font_regular.0 as usize)),
                        Some(LPARAM(1)),
                    );
                }

                if let Ok(cancel_btn) = CreateWindowExW(
                    WINDOW_EX_STYLE::default(),
                    WC_BUTTONW,
                    w!("Cancel"),
                    WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(BS_PUSHBUTTON as u32),
                    532,
                    440,
                    86,
                    24,
                    Some(hwnd),
                    Some(HMENU(IDCANCEL.0 as *mut _)),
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
            WM_GETMINMAXINFO => {
                let mmi = &mut *(lparam.0 as *mut MINMAXINFO);
                mmi.ptMinTrackSize.x = 500;
                mmi.ptMinTrackSize.y = 360;
                return LRESULT(0);
            }
            WM_SIZE => {
                layout_picker_controls(hwnd);
                return LRESULT(0);
            }
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let hdc = BeginPaint(hwnd, &mut ps);
                let mut rc = RECT::default();
                let _ = GetClientRect(hwnd, &mut rc);

                // 1. Classic Inno Setup / NSIS Top White Header Banner (height = 58px)
                let header_rc = RECT {
                    left: rc.left,
                    top: rc.top,
                    right: rc.right,
                    bottom: 58,
                };
                let white_brush = GetSysColorBrush(COLOR_WINDOW);
                let _ = FillRect(hdc, &header_rc, white_brush);

                // 1px Etched Separator under Header Banner
                let sep_brush = CreateSolidBrush(windows::Win32::Foundation::COLORREF(0x00D0D0D0));
                let header_sep = RECT {
                    left: rc.left,
                    top: 58,
                    right: rc.right,
                    bottom: 59,
                };
                let _ = FillRect(hdc, &header_sep, sep_brush);

                // 1px Etched Separator above Bottom Button Bar
                let footer_sep_y = (rc.bottom - 46).max(60);
                let footer_sep = RECT {
                    left: rc.left,
                    top: footer_sep_y,
                    right: rc.right,
                    bottom: footer_sep_y + 1,
                };
                let _ = FillRect(hdc, &footer_sep, sep_brush);
                let _ = DeleteObject(HGDIOBJ(sep_brush.0));

                // Draw Header Title & Subtitle
                let state_ptr = GetWindowLongPtrW(
                    hwnd,
                    windows::Win32::UI::WindowsAndMessaging::GWLP_USERDATA,
                ) as *mut PickerDialogState;
                if !state_ptr.is_null() {
                    let state = &*state_ptr;
                    let _ = SetBkMode(hdc, TRANSPARENT);
                    let _ = SetTextColor(hdc, windows::Win32::Foundation::COLORREF(GetSysColor(COLOR_WINDOWTEXT)));

                    let old_font = SelectObject(hdc, HGDIOBJ(state.font_bold.0));
                    let title: Vec<u16> = "Select Application to Add".encode_utf16().collect();
                    let _ = TextOutW(hdc, 16, 11, &title);

                    let _ = SelectObject(hdc, HGDIOBJ(state.font_regular.0));
                    let _ = SetTextColor(hdc, windows::Win32::Foundation::COLORREF(GetSysColor(COLOR_GRAYTEXT)));
                    let subtitle: Vec<u16> =
                        "Choose an installed application below, or click Browse to select an executable (.exe) or shortcut (.lnk)."
                            .encode_utf16()
                            .collect();
                    let _ = TextOutW(hdc, 28, 32, &subtitle);
                    let _ = SelectObject(hdc, old_font);
                }

                let _ = EndPaint(hwnd, &ps);
                return LRESULT(0);
            }
            WM_CTLCOLORSTATIC => {
                let hdc = windows::Win32::Graphics::Gdi::HDC(wparam.0 as *mut _);
                let _ = SetBkMode(hdc, TRANSPARENT);
                let _ = SetTextColor(hdc, windows::Win32::Foundation::COLORREF(GetSysColor(COLOR_WINDOWTEXT)));
                return LRESULT(GetSysColorBrush(COLOR_BTNFACE).0 as isize);
            }
            WM_ERASEBKGND => {
                let hdc = windows::Win32::Graphics::Gdi::HDC(wparam.0 as *mut _);
                let mut rc = RECT::default();
                let _ = GetClientRect(hwnd, &mut rc);
                let _ = FillRect(hdc, &rc, GetSysColorBrush(COLOR_BTNFACE));
                return LRESULT(1);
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
                        for mut app in batch {
                            let mut img_idx = -1;
                            if let Some(ref ic) = app.icon {
                                if let Some(hicon) = icon_data_to_hicon_20(ic) {
                                    img_idx = ImageList_ReplaceIcon(state.imagelist, -1, hicon);
                                    let _ = DestroyIcon(hicon);
                                }
                            }
                            // Release the temporary thumbnail buffer immediately.
                            // The ImageList retains the 20x20 icon for display, and adding an app extracts the full 192px icon on-demand.
                            app.icon = None;
                            let entry_idx = state.all_entries.len();
                            let entry = PickerEntry {
                                app,
                                image_index: img_idx,
                            };
                            if matches_entry_filter(&entry, &q, state.source_filter) {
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
                            let new_text = String::from_utf16_lossy(&buf[..read]);
                            if !state.edit_history.internal_change && new_text != state.edit_history.last_text {
                                state.edit_history.last_text = new_text.clone();
                                state.edit_history.undo_stack.push(new_text.clone());
                                state.edit_history.redo_stack.clear();
                            }
                            state.filter_query = new_text;
                            rebuild_filtered_listview(hwnd, state);
                        }
                        return LRESULT(0);
                    } else if id == IDC_SOURCE_COMBO && code == CBN_SELCHANGE as u16 {
                        if let Ok(combo) = GetDlgItem(Some(hwnd), IDC_SOURCE_COMBO) {
                            let sel = SendMessageW(combo, CB_GETCURSEL, Some(WPARAM(0)), Some(LPARAM(0))).0;
                            state.source_filter = if sel >= 0 { sel as usize } else { 0 };
                            rebuild_filtered_listview(hwnd, state);
                        }
                        return LRESULT(0);
                    } else if id == IDOK.0 && code == BN_CLICKED {
                        handle_add_selected(hwnd, state);
                        return LRESULT(0);
                    } else if id == IDC_BROWSE_FILE && code == BN_CLICKED {
                        handle_browse_file(hwnd, state);
                        return LRESULT(0);
                    } else if id == IDCANCEL.0 && code == BN_CLICKED {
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
                if let Ok(search) = GetDlgItem(Some(hwnd), IDC_SEARCH_EDIT) {
                    let _ = RemoveWindowSubclass(search, Some(filter_edit_subclass_proc), 1);
                }
                if let Ok(lv) = GetDlgItem(Some(hwnd), IDC_APP_LISTVIEW) {
                    let _ = RemoveWindowSubclass(lv, Some(listview_subclass_proc), 2);
                }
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
                clear_discovery_cache();
                let _ = CloseHandle;
                PostQuitMessage(0);
                return LRESULT(0);
            }
            _ => {}
        }
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }
}
