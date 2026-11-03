//! Native Windows application discovery and genuine Windows Shell (`IFileOpenDialog` / `IShellView`)
//! application selection experience.
//!
//! Discovers applications progressively across three supported Windows sources:
//! 1. Start Menu Shortcuts (`FOLDERID_Programs` for Current User, `FOLDERID_CommonPrograms` for All Users)
//! 2. Microsoft Store / Packaged Applications (`FOLDERID_AppsFolder`)
//! 3. Installed Desktop Applications (`HKLM` 64-bit, `HKLM` 32-bit, and `HKCU` Uninstall registry keys)
//!
//! Materializes discovered applications into a live Windows Shell directory
//! (`%LOCALAPPDATA%\GridLauncher\Installed Applications`) and opens the genuine Windows Explorer
//! `IFileOpenDialog` (`IShellBrowser` + `IShellView`) directly into that folder, with Start Menu
//! places pinned in the navigation sidebar and live progressive `SHChangeNotify` updates.

use std::collections::{HashMap, HashSet};
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use serde::{Deserialize, Serialize};
use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, CoCreateInstance, CoTaskMemFree, IPersistFile,
};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_32KEY, KEY_WOW64_64KEY,
    REG_SAM_FLAGS, REG_VALUE_TYPE, RegCloseKey, RegEnumKeyExW, RegOpenKeyExW,
    RegQueryValueExW,
};
use windows::Win32::UI::Shell::{
    BHID_EnumItems, Common::COMDLG_FILTERSPEC, FDAP_TOP, FOLDERID_AppsFolder,
    FOLDERID_CommonPrograms, FOLDERID_Programs, FOS_ALLOWMULTISELECT, FOS_FILEMUSTEXIST,
    FOS_NODEREFERENCELINKS, FOS_PATHMUSTEXIST, FileOpenDialog, IEnumShellItems,
    IFileOpenDialog, IShellItem, IShellItemArray, IShellLinkW, KF_FLAG_DEFAULT,
    SHCNE_CREATE, SHCNF_PATHW, SHChangeNotify, SHCreateItemFromParsingName,
    SHGetIDListFromObject, SHGetKnownFolderItem, SHGetKnownFolderPath, SIGDN_FILESYSPATH,
    SIGDN_NORMALDISPLAY, SIGDN_PARENTRELATIVEPARSING, ShellLink,
};
use windows::Win32::UI::WindowsAndMessaging::{MB_ICONINFORMATION, MB_OK, MessageBoxW};
use windows::core::{Interface, PCWSTR, PWSTR, w};

use crate::apps::{
    ComGuard, IconData, display_name, extract_icon, extract_icon_from_path, is_noise,
    resolve_executable_display_name, resolve_installed_display_name,
    resolve_packaged_display_name, resolve_shortcut, resolve_shortcut_display_name,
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
    #[allow(dead_code)]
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

/// Thread-safe in-memory cache of discovered applications keyed by `identity_key`.
static DISCOVERY_CACHE: OnceLock<Mutex<HashMap<String, DiscoveredApp>>> = OnceLock::new();

/// Maps normalized `.lnk` paths inside `%LOCALAPPDATA%\GridLauncher\Installed Applications`
/// to their full [`DiscoveredApp`] metadata.
static DISCOVERED_LNK_MAP: OnceLock<Mutex<HashMap<String, DiscoveredApp>>> = OnceLock::new();

static MANIFEST_LOADED: OnceLock<()> = OnceLock::new();
static DIALOG_OPEN: AtomicBool = AtomicBool::new(false);

fn discovery_cache() -> &'static Mutex<HashMap<String, DiscoveredApp>> {
    DISCOVERY_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn discovered_lnk_map() -> &'static Mutex<HashMap<String, DiscoveredApp>> {
    DISCOVERED_LNK_MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Returns the `%LOCALAPPDATA%\GridLauncher\Installed Applications` directory used by
/// the native Windows Shell `IFileOpenDialog` view.
pub fn installed_applications_shell_dir() -> Option<PathBuf> {
    let base = std::env::var_os("LOCALAPPDATA")?;
    let dir = PathBuf::from(base)
        .join("GridLauncher")
        .join("Installed Applications");
    let _ = std::fs::create_dir_all(&dir);
    Some(dir)
}

fn manifest_file_path() -> Option<PathBuf> {
    crate::cache::cache_dir().map(|d| d.join("discovered_manifest.json"))
}

fn load_manifest_once() {
    MANIFEST_LOADED.get_or_init(|| {
        let Some(path) = manifest_file_path() else { return };
        let Ok(bytes) = std::fs::read(&path) else { return };
        if let Ok(entries) = serde_json::from_slice::<HashMap<String, DiscoveredApp>>(&bytes) {
            if let Ok(mut map) = discovered_lnk_map().lock() {
                for (k, v) in entries {
                    map.entry(k).or_insert(v);
                }
            }
        }
    });
}

fn save_manifest() {
    let Some(path) = manifest_file_path() else { return };
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(map) = discovered_lnk_map().lock() {
        if let Ok(json) = serde_json::to_vec(&*map) {
            let _ = std::fs::write(&path, json);
        }
    }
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

/// Sanitizes an application display name into a valid Windows filename stem for `.lnk` creation.
fn sanitize_lnk_filename(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for c in name.chars() {
        if matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') || c.is_control() {
            out.push(' ');
        } else {
            out.push(c);
        }
    }
    let trimmed = out.trim().trim_end_matches('.').trim();
    if trimmed.is_empty() {
        "Application".to_string()
    } else {
        trimmed.to_string()
    }
}

/// Materializes a [`DiscoveredApp`] as a real Windows Shell `.lnk` inside `dir`
/// (`%LOCALAPPDATA%\GridLauncher\Installed Applications`) so Windows Explorer's `IFileOpenDialog`
/// (`IShellView`) can browse, search, and select it natively.
///
/// If a new `.lnk` is created on disk and `notify_shell` is true, notifies the Windows Shell via
/// `SHChangeNotify` so an open `IFileOpenDialog` updates progressively in real time.
fn materialize_discovered_app_lnk(dir: &Path, app: &DiscoveredApp, notify_shell: bool) -> Option<PathBuf> {
    let clean_stem = sanitize_lnk_filename(&app.name);
    let mut dest_lnk = dir.join(format!("{clean_stem}.lnk"));
    let mut dest_key = normalize_path_key(&dest_lnk.to_string_lossy());

    // Disambiguate if a different application identity already uses the same display name
    if let Ok(map) = discovered_lnk_map().lock() {
        if let Some(existing) = map.get(&dest_key) {
            if existing.identity_key != app.identity_key && !app.arguments.trim().is_empty() {
                let mut h: u32 = 2166136261;
                for b in app.identity_key.as_bytes() {
                    h ^= *b as u32;
                    h = h.wrapping_mul(16777619);
                }
                dest_lnk = dir.join(format!("{clean_stem} ({:04x}).lnk", h & 0xFFFF));
                dest_key = normalize_path_key(&dest_lnk.to_string_lossy());
            }
        }
    }

    // Record in our lookup map before touching the filesystem
    if let Ok(mut map) = discovered_lnk_map().lock() {
        map.insert(dest_key, app.clone());
    }

    if dest_lnk.exists() {
        return Some(dest_lnk);
    }

    let created = if app.target.to_lowercase().ends_with(".lnk") && Path::new(&app.target).exists() {
        // Fast path for Start Menu shortcuts: copy the .lnk directly to preserve all Shell properties & icons
        std::fs::copy(&app.target, &dest_lnk).is_ok()
    } else if let Some(aumid) = app.target.strip_prefix("shell:AppsFolder\\") {
        // Packaged / Microsoft Store app: create a ShellLink targeting the AppsFolder PIDL
        create_packaged_app_lnk(&dest_lnk, aumid)
    } else {
        // Installed desktop executable from Registry: create a ShellLink targeting the .exe
        create_exe_app_lnk(&dest_lnk, &app.target, &app.arguments, &app.working_dir)
    };

    if created {
        if notify_shell {
            let wide: Vec<u16> = dest_lnk.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
            unsafe {
                SHChangeNotify(
                    SHCNE_CREATE,
                    SHCNF_PATHW,
                    Some(wide.as_ptr() as *const _),
                    None,
                );
            }
        }
        Some(dest_lnk)
    } else {
        None
    }
}

fn create_packaged_app_lnk(dest_lnk: &Path, aumid: &str) -> bool {
    unsafe {
        let parsing = format!("shell:AppsFolder\\{aumid}");
        let parsing_wide: Vec<u16> = parsing.encode_utf16().chain(std::iter::once(0)).collect();
        let Ok(item) = SHCreateItemFromParsingName::<_, _, IShellItem>(PCWSTR(parsing_wide.as_ptr()), None) else {
            return false;
        };
        let Ok(pidl) = SHGetIDListFromObject(&item) else {
            return false;
        };
        let mut saved = false;
        if let Ok(link) = CoCreateInstance::<_, IShellLinkW>(&ShellLink, None, CLSCTX_INPROC_SERVER) {
            if link.SetIDList(pidl).is_ok() {
                if let Ok(persist) = link.cast::<IPersistFile>() {
                    let dest_wide: Vec<u16> = dest_lnk.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
                    saved = persist.Save(PCWSTR(dest_wide.as_ptr()), true).is_ok();
                }
            }
        }
        CoTaskMemFree(Some(pidl as *const _));
        saved
    }
}

fn create_exe_app_lnk(dest_lnk: &Path, exe_path: &str, arguments: &str, working_dir: &str) -> bool {
    unsafe {
        let Ok(link) = CoCreateInstance::<_, IShellLinkW>(&ShellLink, None, CLSCTX_INPROC_SERVER) else {
            return false;
        };
        let exe_wide: Vec<u16> = exe_path.encode_utf16().chain(std::iter::once(0)).collect();
        if link.SetPath(PCWSTR(exe_wide.as_ptr())).is_err() {
            return false;
        }
        let _ = link.SetIconLocation(PCWSTR(exe_wide.as_ptr()), 0);
        if !arguments.trim().is_empty() {
            let args_wide: Vec<u16> = arguments.encode_utf16().chain(std::iter::once(0)).collect();
            let _ = link.SetArguments(PCWSTR(args_wide.as_ptr()));
        }
        if !working_dir.trim().is_empty() {
            let dir_wide: Vec<u16> = working_dir.encode_utf16().chain(std::iter::once(0)).collect();
            let _ = link.SetWorkingDirectory(PCWSTR(dir_wide.as_ptr()));
        }
        if let Ok(persist) = link.cast::<IPersistFile>() {
            let dest_wide: Vec<u16> = dest_lnk.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
            return persist.Save(PCWSTR(dest_wide.as_ptr()), true).is_ok();
        }
        false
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
    load_manifest_once();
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
    } else if let Some(cached) = discovery_cache()
        .lock()
        .ok()
        .and_then(|c| c.get(&app.identity_key).cloned())
        .and_then(|c| c.icon.map(|ic| (ic, c.full_bleed)))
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

/// Starts a non-blocking background discovery warm-up that populates
/// `%LOCALAPPDATA%\GridLauncher\Installed Applications` so the native Windows Shell dialog
/// has instant access to installed applications.
pub fn start_background_discovery_warmup() {
    std::thread::spawn(|| {
        load_manifest_once();
        let Some(dir) = installed_applications_shell_dir() else { return };
        let cancel = Arc::new(AtomicBool::new(false));
        discover_applications_progressive(cancel, |app| {
            let _ = materialize_discovered_app_lnk(&dir, &app, false);
        });
        save_manifest();
    });
}

fn shell_item_from_path(path: &Path) -> Option<IShellItem> {
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
    unsafe { SHCreateItemFromParsingName(PCWSTR(wide.as_ptr()), None).ok() }
}

/// Opens the genuine Windows Shell `IFileOpenDialog` (`IShellBrowser` + `IShellView`)
/// configured directly over the live `Installed Applications` Shell folder, with Start Menu
/// folders pinned at the top of the navigation pane and progressive background discovery active.
///
/// Because this uses the actual Windows Explorer Shell dialog (`IFileOpenDialog`):
/// - All native Windows keyboard shortcuts (`Ctrl+A`, `Ctrl+C`, `Ctrl+V`, `Ctrl+F` search,
///   Arrow keys, `Enter`, `Escape`, `Tab` / `Shift+Tab`), multi-select, right-click `IContextMenu`,
///   DPI scaling, Dark/Light mode, `Alt+Tab`, and window resizing work natively.
/// - Users can select one or more discovered applications directly OR browse anywhere on their PC
///   to manually select `.exe` or `.lnk` files.
pub fn show_native_add_app_dialog(
    _owner_hwnd: HWND,
    group_id: Option<String>,
    on_submit: impl Fn(AppRecord) -> bool + Send + Sync + 'static,
) {
    if DIALOG_OPEN.swap(true, Ordering::SeqCst) {
        return;
    }

    std::thread::spawn(move || {
        let _com = ComGuard::init();
        load_manifest_once();

        let shell_dir = installed_applications_shell_dir();
        let cancel_flag = Arc::new(AtomicBool::new(false));

        // Spawn background progressive discovery thread that streams newly discovered apps
        // into the `Installed Applications` folder and notifies the open Explorer Shell view live.
        if let Some(ref dir) = shell_dir {
            let bg_dir = dir.clone();
            let bg_cancel = cancel_flag.clone();
            std::thread::spawn(move || {
                discover_applications_progressive(bg_cancel.clone(), |app| {
                    if !bg_cancel.load(Ordering::Relaxed) {
                        let _ = materialize_discovered_app_lnk(&bg_dir, &app, true);
                    }
                });
                if !bg_cancel.load(Ordering::Relaxed) {
                    save_manifest();
                }
            });
        }

        unsafe {
            let Ok(dialog) = CoCreateInstance::<_, IFileOpenDialog>(&FileOpenDialog, None, CLSCTX_INPROC_SERVER) else {
                cancel_flag.store(true, Ordering::Relaxed);
                DIALOG_OPEN.store(false, Ordering::SeqCst);
                return;
            };

            let filters = [
                COMDLG_FILTERSPEC {
                    pszName: w!("Applications (*.lnk, *.exe)"),
                    pszSpec: w!("*.lnk;*.exe"),
                },
                COMDLG_FILTERSPEC {
                    pszName: w!("All Files (*.*)"),
                    pszSpec: w!("*.*"),
                },
            ];
            let _ = dialog.SetFileTypes(&filters);
            let _ = dialog.SetTitle(w!("Add Application"));
            let _ = dialog.SetOkButtonLabel(w!("Add to Launcher"));
            let _ = dialog.SetFileNameLabel(w!("Application:"));
            let _ = dialog.SetOptions(
                FOS_FILEMUSTEXIST
                    | FOS_PATHMUSTEXIST
                    | FOS_NODEREFERENCELINKS
                    | FOS_ALLOWMULTISELECT,
            );

            // Pin Start Menu (Current User & All Users) and Installed Applications to top of Explorer sidebar
            if let Ok(user_programs) = SHGetKnownFolderItem::<IShellItem>(&FOLDERID_Programs, KF_FLAG_DEFAULT, None) {
                let _ = dialog.AddPlace(&user_programs, FDAP_TOP);
            }
            if let Ok(common_programs) = SHGetKnownFolderItem::<IShellItem>(&FOLDERID_CommonPrograms, KF_FLAG_DEFAULT, None) {
                let _ = dialog.AddPlace(&common_programs, FDAP_TOP);
            }
            if let Some(ref dir) = shell_dir {
                if let Some(installed_item) = shell_item_from_path(dir) {
                    let _ = dialog.AddPlace(&installed_item, FDAP_TOP);
                    let _ = dialog.SetDefaultFolder(&installed_item);
                    let _ = dialog.SetFolder(&installed_item);
                }
            }

            // Show as an independent top-level Windows Explorer window so Alt+Tab, focus, and desktop Z-order work cleanly
            let show_ok = dialog.Show(None).is_ok();

            // Cancel background progressive discovery as soon as the dialog closes
            cancel_flag.store(true, Ordering::Relaxed);

            if show_ok {
                if let Ok(results) = dialog.GetResults() {
                    process_selected_shell_items(&results, group_id.clone(), &on_submit);
                } else if let Ok(single_item) = dialog.GetResult() {
                    process_single_shell_item(&single_item, group_id.clone(), &on_submit);
                }
            }
        }

        DIALOG_OPEN.store(false, Ordering::SeqCst);
    });
}

unsafe fn process_selected_shell_items(
    results: &IShellItemArray,
    group_id: Option<String>,
    on_submit: &(impl Fn(AppRecord) -> bool + Send + Sync + 'static),
) {
    unsafe {
        let Ok(count) = results.GetCount() else { return };
        let mut duplicate_count = 0usize;
        let mut added_count = 0usize;

        for idx in 0..count {
            if let Ok(item) = results.GetItemAt(idx) {
                match resolve_shell_item_to_record(&item, group_id.clone()) {
                    Ok(record) => {
                        if on_submit(record) {
                            added_count += 1;
                        } else {
                            duplicate_count += 1;
                        }
                    }
                    Err(e) => {
                        log!("add_app: failed to resolve selected item: {e}");
                    }
                }
            }
        }

        if added_count == 0 && duplicate_count > 0 {
            let _ = MessageBoxW(
                None,
                w!("The selected application is already on the current workspace."),
                w!("Already Added"),
                MB_OK | MB_ICONINFORMATION,
            );
        }
    }
}

unsafe fn process_single_shell_item(
    item: &IShellItem,
    group_id: Option<String>,
    on_submit: &(impl Fn(AppRecord) -> bool + Send + Sync + 'static),
) {
    match resolve_shell_item_to_record(item, group_id) {
        Ok(record) => {
            if !on_submit(record) {
                unsafe {
                    let _ = MessageBoxW(
                        None,
                        w!("The selected application is already on the current workspace."),
                        w!("Already Added"),
                        MB_OK | MB_ICONINFORMATION,
                    );
                }
            }
        }
        Err(e) => {
            log!("add_app: failed to resolve selected item: {e}");
        }
    }
}

fn resolve_shell_item_to_record(
    item: &IShellItem,
    group_id: Option<String>,
) -> Result<AppRecord, String> {
    let fs_path_str = display_name(item, SIGDN_FILESYSPATH).map_err(|e| e.to_string())?;
    let path_key = normalize_path_key(&fs_path_str);

    // 1. Check if the selected file is a discovered application in `Installed Applications`
    if let Ok(map) = discovered_lnk_map().lock() {
        if let Some(discovered) = map.get(&path_key).cloned() {
            return discovered_app_to_record(&discovered, group_id);
        }
    }

    // 2. Otherwise, handle as a manually selected .exe or .lnk file anywhere on disk
    let path = PathBuf::from(&fs_path_str);
    crate::apps::add_from_path(&path, group_id)
}
