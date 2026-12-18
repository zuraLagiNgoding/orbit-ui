//! Temporary File Shelf for the Orbit Dynamic Notch.
//!
//! Files and folders dropped on the notch body are parked here by reference
//! (the originals are never moved or copied). The shelf lives for the current
//! session only; entries are dropped automatically if their source path no
//! longer exists. Items can be dragged back out natively via OLE (`CF_HDROP`)
//! through [`crate::notch_dnd::start_shelf_file_drag`].

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

/// Maximum number of items kept on the shelf (oldest are evicted first).
pub const MAX_SHELF_ITEMS: usize = 12;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShelfItem {
    pub id: String,
    pub path: PathBuf,
    pub name: String,
    pub kind: &'static str, // "folder" | "image" | "file"
}

#[derive(Clone, Debug)]
pub struct ShelfCard {
    pub id: String,
    pub path: PathBuf,
    pub name: String,
    pub kind: &'static str, // "folder" | "image" | "file"
    pub thumb: Option<Arc<crate::notch_screenshot::ScreenshotPreview>>,
}

#[derive(Default)]
struct ShelfStore {
    items: Vec<ShelfItem>,
    next_id: u64,
}

/// Returns the UI category for a path (`"folder"`, `"image"`, or `"file"`).
pub fn item_kind(path: &Path) -> &'static str {
    if path.is_dir() {
        return "folder";
    }
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match ext.as_str() {
        "png" | "jpg" | "jpeg" | "gif" | "bmp" | "webp" | "svg" | "ico" | "tif" | "tiff"
        | "avif" | "heic" => "image",
        _ => "file",
    }
}

fn display_name(path: &Path) -> String {
    path.file_name()
        .and_then(|n| n.to_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| path.to_string_lossy().trim().to_string())
}

impl ShelfStore {
    fn add_paths_returning(&mut self, paths: &[PathBuf]) -> Vec<ShelfItem> {
        let mut added = Vec::new();
        for path in paths {
            if !path.exists() {
                continue;
            }
            let key = path.to_string_lossy().to_ascii_lowercase();
            if self
                .items
                .iter()
                .chain(added.iter())
                .any(|it| it.path.to_string_lossy().to_ascii_lowercase() == key)
            {
                continue;
            }
            self.next_id = self.next_id.wrapping_add(1);
            added.push(ShelfItem {
                id: format!("shelf-{}", self.next_id),
                path: path.clone(),
                name: display_name(path),
                kind: item_kind(path),
            });
        }
        if !added.is_empty() {
            let mut next = added.clone();
            next.append(&mut self.items);
            self.items = next;
            self.items.truncate(MAX_SHELF_ITEMS);
        }
        added
    }

    fn add_paths(&mut self, paths: &[PathBuf]) -> usize {
        self.add_paths_returning(paths).len()
    }

    fn prune_missing(&mut self) -> bool {
        let before = self.items.len();
        self.items.retain(|it| it.path.exists());
        self.items.len() != before
    }

    fn remove(&mut self, id: &str) -> Option<ShelfItem> {
        let idx = self.items.iter().position(|it| it.id == id)?;
        Some(self.items.remove(idx))
    }
}

struct ShelfShared {
    store: ShelfStore,
    thumb_cache: HashMap<String, Arc<crate::notch_screenshot::ScreenshotPreview>>,
    seq: u64,
}

static SHELF: OnceLock<Mutex<ShelfShared>> = OnceLock::new();
static SEQ: AtomicU64 = AtomicU64::new(0);
static JUST_DROPPED: AtomicBool = AtomicBool::new(false);

fn shelf_state() -> &'static Mutex<ShelfShared> {
    SHELF.get_or_init(|| {
        Mutex::new(ShelfShared {
            store: ShelfStore::default(),
            thumb_cache: HashMap::new(),
            seq: 0,
        })
    })
}

fn bump_seq(state: &mut ShelfShared) -> u64 {
    state.seq = state.seq.wrapping_add(1);
    SEQ.store(state.seq, Ordering::Release);
    state.seq
}

fn prune_thumb_cache(state: &mut ShelfShared) {
    let valid_ids: HashSet<&str> = state.store.items.iter().map(|it| it.id.as_str()).collect();
    state.thumb_cache.retain(|k, _| valid_ids.contains(k.as_str()));
}

fn spawn_image_thumb_decode(items: Vec<ShelfItem>) {
    if items.is_empty() {
        return;
    }
    let _ = std::thread::Builder::new()
        .name("orbit-shelf-thumbs".to_string())
        .spawn(move || {
            for item in items {
                let Some(thumb) =
                    crate::notch_screenshot::decode_square_thumbnail_from_file(&item.path)
                else {
                    continue;
                };
                if let Ok(mut st) = shelf_state().lock() {
                    if st.store.items.iter().any(|it| it.id == item.id) {
                        st.thumb_cache.insert(item.id, Arc::new(thumb));
                        bump_seq(&mut st);
                    }
                }
            }
        });
}

pub fn mark_just_dropped() {
    JUST_DROPPED.store(true, Ordering::Release);
}

pub fn take_just_dropped() -> bool {
    JUST_DROPPED.swap(false, Ordering::AcqRel)
}

/// Adds paths to the shelf. Missing paths and duplicates are ignored.
/// Returns the number of newly added items.
pub fn add_paths(paths: &[PathBuf]) -> usize {
    let added = {
        let Ok(mut st) = shelf_state().lock() else {
            return 0;
        };
        let added = st.store.add_paths_returning(paths);
        if !added.is_empty() {
            prune_thumb_cache(&mut st);
            bump_seq(&mut st);
        }
        added
    };
    let count = added.len();
    let image_items: Vec<ShelfItem> = added.into_iter().filter(|it| it.kind == "image").collect();
    spawn_image_thumb_decode(image_items);
    count
}

/// Adds a single path with an optional precomputed thumbnail (e.g. fresh screenshot).
pub fn add_path_with_thumb(
    path: PathBuf,
    thumb: Option<Arc<crate::notch_screenshot::ScreenshotPreview>>,
) -> bool {
    let added_item = {
        let Ok(mut st) = shelf_state().lock() else {
            return false;
        };
        let mut added = st.store.add_paths_returning(&[path]);
        let Some(item) = added.pop() else {
            return false;
        };
        if let Some(t) = thumb {
            st.thumb_cache.insert(item.id.clone(), t);
        }
        prune_thumb_cache(&mut st);
        bump_seq(&mut st);
        item
    };
    if added_item.kind == "image" {
        let has_thumb = shelf_state()
            .lock()
            .map(|st| st.thumb_cache.contains_key(&added_item.id))
            .unwrap_or(false);
        if !has_thumb {
            spawn_image_thumb_decode(vec![added_item]);
        }
    }
    true
}

/// Removes a single item from the shelf by id.
pub fn remove(id: &str) -> Option<PathBuf> {
    let Ok(mut st) = shelf_state().lock() else {
        return None;
    };
    let removed = st.store.remove(id);
    if removed.is_some() {
        st.thumb_cache.remove(id);
        bump_seq(&mut st);
    }
    removed.map(|it| it.path)
}

pub fn get_path(id: &str) -> Option<PathBuf> {
    let Ok(mut st) = shelf_state().lock() else {
        return None;
    };
    if st.store.prune_missing() {
        prune_thumb_cache(&mut st);
        bump_seq(&mut st);
    }
    st.store
        .items
        .iter()
        .find(|it| it.id == id)
        .map(|it| it.path.clone())
}

/// Returns a snapshot of current shelf items, pruning entries whose source no
/// longer exists.
pub fn items() -> Vec<ShelfItem> {
    let Ok(mut st) = shelf_state().lock() else {
        return Vec::new();
    };
    if st.store.prune_missing() {
        prune_thumb_cache(&mut st);
        bump_seq(&mut st);
    }
    st.store.items.clone()
}

/// Returns up to `max_items` newest-first cards with cached image thumbnails.
pub fn cards(max_items: usize) -> Vec<ShelfCard> {
    let Ok(mut st) = shelf_state().lock() else {
        return Vec::new();
    };
    if st.store.prune_missing() {
        prune_thumb_cache(&mut st);
        bump_seq(&mut st);
    }
    st.store
        .items
        .iter()
        .take(max_items)
        .map(|it| ShelfCard {
            id: it.id.clone(),
            path: it.path.clone(),
            name: it.name.clone(),
            kind: it.kind,
            thumb: st.thumb_cache.get(&it.id).cloned(),
        })
        .collect()
}

pub fn has_items() -> bool {
    !items().is_empty()
}

/// Monotonic revision number bumped on every shelf mutation.
pub fn seq() -> u64 {
    SEQ.load(Ordering::Acquire)
}

/// Opens the shelved file or folder with the Windows shell default handler.
pub fn open_item(id: &str) {
    use std::os::windows::ffi::OsStrExt;
    let Some(path) = get_path(id) else {
        return;
    };
    let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
    wide.push(0);
    let result = unsafe {
        windows::Win32::UI::Shell::ShellExecuteW(
            None,
            windows::core::w!("open"),
            windows::core::PCWSTR(wide.as_ptr()),
            windows::core::PCWSTR::null(),
            windows::core::PCWSTR::null(),
            windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL,
        )
    };
    if result.0 as isize <= 32 {
        crate::log!(
            "notch_shelf: failed to open {:?} (code {})",
            path,
            result.0 as isize
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shelf_store_add_dedupe_remove_and_cap() {
        let base = std::env::temp_dir().join("orbit-shelf-test");
        let _ = std::fs::create_dir_all(&base);
        let f1 = base.join("alpha.txt");
        let f2 = base.join("beta.png");
        let dir = base.join("folder");
        let _ = std::fs::create_dir_all(&dir);
        let _ = std::fs::write(&f1, b"a");
        let _ = std::fs::write(&f2, b"b");

        let mut store = ShelfStore::default();
        assert_eq!(store.add_paths(&[f1.clone(), f2.clone(), f1.clone()]), 2);
        assert_eq!(store.items.len(), 2);
        assert_eq!(store.items[0].kind, "file");
        assert_eq!(store.items[1].kind, "image");

        // Adding a newer item places it at the front (newest first).
        assert_eq!(store.add_paths(&[dir.clone()]), 1);
        assert_eq!(store.items[0].kind, "folder");

        let removed = store.remove(&store.items[0].id.clone());
        assert!(removed.is_some());
        assert_eq!(store.items.len(), 2);

        // Missing files are ignored.
        assert_eq!(store.add_paths(&[base.join("does-not-exist.bin")]), 0);

        // Cap evicts oldest entries at the tail.
        let mut many = Vec::new();
        for i in 0..(MAX_SHELF_ITEMS + 3) {
            let p = base.join(format!("bulk-{i}.txt"));
            let _ = std::fs::write(&p, b"x");
            many.push(p);
        }
        store.add_paths(&many);
        assert_eq!(store.items.len(), MAX_SHELF_ITEMS);
        assert_eq!(store.items[0].name, "bulk-0.txt");

        let doomed = store.items[0].path.clone();
        let _ = std::fs::remove_file(&doomed);
        assert!(store.prune_missing());
        assert!(store.items.iter().all(|it| it.path != doomed));

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn just_dropped_flag_round_trips() {
        let _ = take_just_dropped();
        assert!(!take_just_dropped());
        mark_just_dropped();
        assert!(take_just_dropped());
        assert!(!take_just_dropped());
    }
}
