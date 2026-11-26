//! Installed system font enumeration for Windows.
//!
//! Enumerates installed TrueType/OpenType font families via Windows Registry,
//! normalizes them (removing style suffixes such as "Bold", "Italic"),
//! deduplicates them, and provides fast, cached lookups.

use std::sync::OnceLock;
use windows::core::PCWSTR;
use windows::Win32::Foundation::WIN32_ERROR;
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, RegCloseKey, RegEnumValueW,
    RegOpenKeyExW,
};

static INSTALLED_FONTS: OnceLock<Vec<String>> = OnceLock::new();

/// Returns the cached list of installed font families available on the system.
/// Populates the list once on demand.
pub fn get_installed_font_families() -> &'static [String] {
    INSTALLED_FONTS.get_or_init(|| {
        let mut families: Vec<String> = Vec::new();
        let hives = [HKEY_LOCAL_MACHINE, HKEY_CURRENT_USER];
        let subkey = windows::core::w!("SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\\Fonts");

        for hive in hives {
            enumerate_fonts_from_hive(hive, subkey, &mut families);
        }

        // Deduplicate and normalize
        families.sort();
        families.dedup();

        // Preferred popular Windows system fonts at the top
        let popular = [
            "Segoe UI",
            "Arial",
            "Calibri",
            "Consolas",
            "Courier New",
            "Georgia",
            "Impact",
            "Segoe UI Variable",
            "Tahoma",
            "Times New Roman",
            "Trebuchet MS",
            "Verdana",
        ];

        let mut prioritized: Vec<String> = Vec::with_capacity(families.len() + 1);
        for p in popular {
            if families.iter().any(|f| f.eq_ignore_ascii_case(p)) {
                prioritized.push(p.to_string());
            }
        }
        // Ensure Segoe UI is always the first fallback
        if !prioritized.iter().any(|p| p.eq_ignore_ascii_case("Segoe UI")) {
            prioritized.insert(0, "Segoe UI".to_string());
        }

        for f in families {
            if !prioritized.iter().any(|p| p.eq_ignore_ascii_case(&f)) {
                prioritized.push(f);
            }
        }

        prioritized
    })
}

/// Fallback-safe font family name validator. Returns the font family if available,
/// or "Segoe UI" if missing or invalid.
pub fn resolve_font_family(requested: &str) -> String {
    let trimmed = requested.trim();
    if trimmed.is_empty() {
        return "Segoe UI".to_string();
    }
    let fonts = get_installed_font_families();
    if let Some(matched) = fonts.iter().find(|f| f.eq_ignore_ascii_case(trimmed)) {
        matched.clone()
    } else {
        "Segoe UI".to_string()
    }
}

/// Cycles to the next or previous font family relative to the current one.
pub fn cycle_font_family(current: &str, delta: i32) -> String {
    let fonts = get_installed_font_families();
    if fonts.is_empty() {
        return "Segoe UI".to_string();
    }
    let cur_idx = fonts
        .iter()
        .position(|f| f.eq_ignore_ascii_case(current))
        .unwrap_or(0);
    let total = fonts.len() as i32;
    let next_idx = (cur_idx as i32 + delta).rem_euclid(total) as usize;
    fonts[next_idx].clone()
}

fn enumerate_fonts_from_hive(hive: HKEY, subkey: PCWSTR, out: &mut Vec<String>) {
    unsafe {
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(hive, subkey, Some(0), KEY_READ, &mut hkey).is_err() {
            return;
        }

        let mut index = 0u32;
        let mut name_buf = [0u16; 512];
        loop {
            let mut name_len = name_buf.len() as u32;
            let status = RegEnumValueW(
                hkey,
                index,
                Some(windows::core::PWSTR(name_buf.as_mut_ptr())),
                &mut name_len,
                None,
                None,
                None,
                None,
            );
            if status != WIN32_ERROR(0) {
                break;
            }
            index += 1;

            let font_raw = String::from_utf16_lossy(&name_buf[..name_len as usize]);
            if let Some(family) = clean_font_name(&font_raw) {
                out.push(family);
            }
        }

        let _ = RegCloseKey(hkey);
    }
}

fn clean_font_name(raw: &str) -> Option<String> {
    let clean = raw.split(" (").next()?.trim();
    if clean.is_empty() || clean.starts_with('@') {
        return None;
    }
    // Strip common font style suffixes to get the base family name
    let suffixes = [
        " Bold Italic",
        " Bold",
        " Italic",
        " Light",
        " Semibold",
        " SemiBold",
        " Medium",
        " Regular",
        " Black",
        " ExtraBold",
        " ExtraLight",
        " Thin",
        " Heavy",
    ];

    let mut family = clean.to_string();
    for suffix in suffixes {
        if family.ends_with(suffix) {
            family = family[..family.len() - suffix.len()].trim().to_string();
        }
    }

    if family.is_empty() {
        None
    } else {
        Some(family)
    }
}
