//! Local application cache: `%LOCALAPPDATA%\GridLauncher\cache`.
//!
//! * `index.json` – ordered list of apps (id, name, icon file, full-bleed flag)
//! * `icons\<hash>.png` – extracted icon artwork (straight-alpha RGBA)
//!
//! The cache lets the grid appear instantly on startup; a background refresh
//! then re-discovers apps and rewrites the cache.

use std::collections::HashSet;
use std::fs;
use std::io::BufWriter;
use std::path::PathBuf;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::apps::{AppPayload, IconData};
use crate::log;

const CACHE_VERSION: u32 = 1;

#[derive(Serialize, Deserialize)]
struct Index {
    version: u32,
    apps: Vec<IndexEntry>,
}

#[derive(Serialize, Deserialize)]
struct IndexEntry {
    id: String,
    name: String,
    icon: Option<String>,
    full_bleed: bool,
}

pub fn data_dir() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA").map(|d| PathBuf::from(d).join("GridLauncher"))
}

pub fn cache_dir() -> Option<PathBuf> {
    data_dir().map(|d| d.join("cache"))
}

pub fn icon_file_name(id: &str) -> String {
    // FNV-1a 64-bit: stable across runs and Rust versions.
    let mut h: u64 = 0xcbf29ce484222325;
    for b in id.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    format!("{h:016x}.png")
}

pub fn load() -> Vec<AppPayload> {
    let Some(dir) = cache_dir() else { return Vec::new() };
    let Ok(text) = fs::read_to_string(dir.join("index.json")) else { return Vec::new() };
    let index: Index = match serde_json::from_str(&text) {
        Ok(i) => i,
        Err(e) => {
            log!("cache: invalid index.json ({e}), ignoring");
            return Vec::new();
        }
    };
    if index.version != CACHE_VERSION {
        return Vec::new();
    }
    index
        .apps
        .into_iter()
        .map(|e| AppPayload {
            icon: e
                .icon
                .as_ref()
                .and_then(|f| read_png(&dir.join("icons").join(f)))
                .map(Arc::new),
            id: e.id,
            name: e.name,
            full_bleed: e.full_bleed,
        })
        .collect()
}

#[allow(dead_code)]
pub fn save(apps: &[AppPayload]) {
    let Some(dir) = cache_dir() else { return };
    let icons_dir = dir.join("icons");
    if let Err(e) = fs::create_dir_all(&icons_dir) {
        log!("cache: cannot create {}: {e}", icons_dir.display());
        return;
    }

    let mut keep = HashSet::new();
    let mut entries = Vec::with_capacity(apps.len());
    for app in apps {
        let icon = app.icon.as_ref().and_then(|icon| {
            let name = icon_file_name(&app.id);
            match write_png(&icons_dir.join(&name), icon) {
                Ok(()) => {
                    keep.insert(name.clone());
                    Some(name)
                }
                Err(e) => {
                    log!("cache: failed to write icon for {}: {e}", app.name);
                    None
                }
            }
        });
        entries.push(IndexEntry {
            id: app.id.clone(),
            name: app.name.clone(),
            icon,
            full_bleed: app.full_bleed,
        });
    }

    let index = Index { version: CACHE_VERSION, apps: entries };
    let tmp = dir.join("index.json.tmp");
    let result = serde_json::to_vec_pretty(&index)
        .map_err(std::io::Error::other)
        .and_then(|bytes| fs::write(&tmp, bytes))
        .and_then(|()| fs::rename(&tmp, dir.join("index.json")));
    if let Err(e) = result {
        log!("cache: failed to write index: {e}");
        return;
    }

    // Remove icons of apps that no longer exist.
    if let Ok(rd) = fs::read_dir(&icons_dir) {
        for entry in rd.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if !keep.contains(&name) {
                let _ = fs::remove_file(entry.path());
            }
        }
    }
}

pub fn read_png(path: &PathBuf) -> Option<IconData> {
    let file = fs::File::open(path).ok()?;
    let mut decoder = png::Decoder::new(std::io::BufReader::new(file));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().ok()?;
    let mut buf = vec![0; reader.output_buffer_size()?];
    let info = reader.next_frame(&mut buf).ok()?;
    if info.color_type != png::ColorType::Rgba || info.bit_depth != png::BitDepth::Eight {
        return None;
    }
    buf.truncate(info.buffer_size());
    Some(IconData { width: info.width, height: info.height, rgba: buf })
}

pub fn write_png(path: &PathBuf, icon: &IconData) -> Result<(), Box<dyn std::error::Error>> {
    let file = fs::File::create(path)?;
    let mut encoder = png::Encoder::new(BufWriter::new(file), icon.width, icon.height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header()?;
    writer.write_image_data(&icon.rgba)?;
    writer.finish()?;
    Ok(())
}
