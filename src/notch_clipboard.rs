//! Text clipboard history for the Orbit Dynamic Notch.
//!
//! Hooked into the notch window's existing `WM_CLIPBOARDUPDATE` listener. Every
//! non-empty Unicode text copy is ingested into a small de-duplicated history
//! (persisted as JSON under `%LOCALAPPDATA%\GridLauncher`). Items can be
//! searched, copied back to the clipboard, or pasted straight into the
//! previously focused application with a synthesized `Ctrl+V`.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use windows::Win32::Foundation::{HANDLE, HGLOBAL};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, IsClipboardFormatAvailable, OpenClipboard,
    SetClipboardData,
};
use windows::Win32::System::Memory::{
    GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_KEYBOARD, KEYBD_EVENT_FLAGS, KEYBDINPUT, KEYEVENTF_KEYUP, SendInput,
    VIRTUAL_KEY, VK_CONTROL,
};

const CF_UNICODETEXT: u32 = 13;

/// Maximum number of text snippets kept in history (oldest are dropped first).
pub const MAX_CLIPBOARD_ITEMS: usize = 30;
/// Maximum accepted character count for a single clipboard entry.
const MAX_TEXT_CHARS: usize = 32_768;
/// Safety window (ms) during which clipboard updates are treated as self-writes.
const SELF_COPY_WINDOW_MS: u64 = 1_500;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ClipboardEntry {
    pub id: String,
    pub text: String,
    #[serde(default)]
    pub ts: u64,
}

#[derive(Default)]
struct ClipboardStore {
    items: Vec<ClipboardEntry>,
    next_id: u64,
}

fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn persistence_enabled() -> bool {
    if std::env::var("ORBIT_DISABLE_PERSISTENCE").is_ok()
        || std::env::var("ORBIT_TEST_MODE").is_ok()
    {
        return false;
    }
    !std::env::current_exe()
        .map(|e| {
            let s = e.to_string_lossy().to_ascii_lowercase();
            s.contains("deps") || s.contains("test")
        })
        .unwrap_or(false)
}

fn history_file_path() -> Option<std::path::PathBuf> {
    crate::cache::data_dir().map(|d| d.join("clipboard_history.json"))
}

impl ClipboardStore {
    fn next_identifier(&mut self) -> String {
        self.next_id = self.next_id.wrapping_add(1);
        format!("clip-{}-{}", now_epoch_ms(), self.next_id)
    }

    /// Inserts `text` as the newest entry (de-duplicating exact matches and
    /// evicting the oldest item past the cap). Returns `true` if the history
    /// changed.
    fn ingest(&mut self, text: &str) -> bool {
        if text.trim().is_empty() {
            return false;
        }
        if text.chars().count() > MAX_TEXT_CHARS {
            return false;
        }

        let ts = now_epoch_ms();
        if let Some(pos) = self.items.iter().position(|e| e.text == text) {
            if pos == 0 {
                return false;
            }
            let mut entry = self.items.remove(pos);
            entry.ts = ts;
            self.items.insert(0, entry);
            return true;
        }

        let id = self.next_identifier();
        self.items.insert(
            0,
            ClipboardEntry {
                id,
                text: text.to_string(),
                ts,
            },
        );
        if self.items.len() > MAX_CLIPBOARD_ITEMS {
            self.items.truncate(MAX_CLIPBOARD_ITEMS);
        }
        true
    }

    fn remove(&mut self, id: &str) -> bool {
        let before = self.items.len();
        self.items.retain(|e| e.id != id);
        self.items.len() != before
    }

    fn clear(&mut self) {
        self.items.clear();
    }

    fn search<'a>(&'a self, query: &str, limit: usize) -> Vec<&'a ClipboardEntry> {
        let q = query.trim().to_lowercase();
        self.items
            .iter()
            .filter(|e| q.is_empty() || e.text.to_lowercase().contains(&q))
            .take(limit)
            .collect()
    }
}

struct Shared {
    store: ClipboardStore,
    seq: u64,
}

static SHARED: OnceLock<Mutex<Shared>> = OnceLock::new();
static SEQ: AtomicU64 = AtomicU64::new(0);
static SELF_COPY_UNTIL_MS: AtomicU64 = AtomicU64::new(0);
static UPDATE_TX: OnceLock<Sender<()>> = OnceLock::new();

fn shared() -> &'static Mutex<Shared> {
    SHARED.get_or_init(|| {
        Mutex::new(Shared {
            store: ClipboardStore::default(),
            seq: 0,
        })
    })
}

fn bump_seq(state: &mut Shared) {
    state.seq = state.seq.wrapping_add(1);
    SEQ.store(state.seq, Ordering::Release);
}

fn save_entries(entries: &[ClipboardEntry]) {
    if !persistence_enabled() {
        return;
    }
    let Some(path) = history_file_path() else {
        return;
    };
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    match serde_json::to_string(entries) {
        Ok(json) => {
            if let Err(err) = std::fs::write(&path, json) {
                crate::log!("notch_clipboard: failed to save history: {err}");
            }
        }
        Err(err) => crate::log!("notch_clipboard: failed to serialize history: {err}"),
    }
}

fn load_persisted_entries() -> Vec<ClipboardEntry> {
    if !persistence_enabled() {
        return Vec::new();
    }
    let Some(path) = history_file_path() else {
        return Vec::new();
    };
    let Ok(raw) = std::fs::read_to_string(&path) else {
        return Vec::new();
    };
    let Ok(mut entries) = serde_json::from_str::<Vec<ClipboardEntry>>(&raw) else {
        return Vec::new();
    };
    entries.retain(|e| !e.text.trim().is_empty() && e.text.chars().count() <= MAX_TEXT_CHARS);
    entries.truncate(MAX_CLIPBOARD_ITEMS);
    entries
}

/// Loads persisted clipboard history and starts the background ingest worker.
pub fn init() {
    static INIT: OnceLock<()> = OnceLock::new();
    if INIT.set(()).is_err() {
        return;
    }

    let loaded = load_persisted_entries();
    if let Ok(mut guard) = shared().lock() {
        if !loaded.is_empty() {
            guard.store.items = loaded;
            bump_seq(&mut guard);
        }
    }

    let (tx, rx) = mpsc::channel::<()>();
    let _ = UPDATE_TX.set(tx);
    let _ = std::thread::Builder::new()
        .name("orbit-clipboard".to_string())
        .spawn(move || {
            while rx.recv().is_ok() {
                // Coalesce bursts of clipboard notifications.
                while rx.try_recv().is_ok() {}
                std::thread::sleep(Duration::from_millis(18));

                if now_epoch_ms() < SELF_COPY_UNTIL_MS.load(Ordering::Acquire) {
                    continue;
                }

                let mut text = None;
                for _ in 0..12 {
                    if now_epoch_ms() < SELF_COPY_UNTIL_MS.load(Ordering::Acquire) {
                        break;
                    }
                    if let Some(t) = read_clipboard_text() {
                        text = Some(t);
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(15));
                }
                if let Some(t) = text {
                    ingest_text(&t);
                }
            }
        });
}

/// Called from the notch window's `WM_CLIPBOARDUPDATE` handler.
pub fn on_clipboard_update() {
    if let Some(tx) = UPDATE_TX.get() {
        let _ = tx.send(());
    }
}

/// Reads the current clipboard Unicode text (if any).
fn read_clipboard_text() -> Option<String> {
    unsafe {
        if IsClipboardFormatAvailable(CF_UNICODETEXT).is_err() {
            return None;
        }
        if OpenClipboard(None).is_err() {
            return None;
        }
        let result = (|| {
            let h = GetClipboardData(CF_UNICODETEXT).ok()?;
            let hmem = HGLOBAL(h.0);
            let size = GlobalSize(hmem);
            if size < 2 {
                return None;
            }
            let ptr = GlobalLock(hmem) as *const u16;
            if ptr.is_null() {
                return None;
            }
            let units = std::slice::from_raw_parts(ptr, (size as usize) / 2);
            let nul = units.iter().position(|&u| u == 0).unwrap_or(units.len());
            let text = String::from_utf16_lossy(&units[..nul]);
            let _ = GlobalUnlock(hmem);
            Some(text)
        })();
        let _ = CloseClipboard();
        result
    }
}

fn write_clipboard_text(text: &str) -> bool {
    let mut wide: Vec<u16> = text.encode_utf16().collect();
    wide.push(0);
    let bytes = wide.len() * std::mem::size_of::<u16>();

    unsafe {
        let mut opened = false;
        for _ in 0..8 {
            if OpenClipboard(None).is_ok() {
                opened = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        if !opened {
            return false;
        }
        let _ = EmptyClipboard();
        let Ok(hmem) = GlobalAlloc(GMEM_MOVEABLE, bytes) else {
            let _ = CloseClipboard();
            return false;
        };
        let ptr = GlobalLock(hmem) as *mut u16;
        if ptr.is_null() {
            let _ = CloseClipboard();
            return false;
        }
        std::ptr::copy_nonoverlapping(wide.as_ptr(), ptr, wide.len());
        let _ = GlobalUnlock(hmem);
        SELF_COPY_UNTIL_MS.store(now_epoch_ms().saturating_add(SELF_COPY_WINDOW_MS), Ordering::Release);
        let ok = SetClipboardData(CF_UNICODETEXT, Some(HANDLE(hmem.0))).is_ok();
        let _ = CloseClipboard();
        ok
    }
}

fn send_ctrl_v() {
    let make = |vk: VIRTUAL_KEY, flags: KEYBD_EVENT_FLAGS| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: 0,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };
    let vk_v = VIRTUAL_KEY(0x56);
    let inputs = [
        make(VK_CONTROL, KEYBD_EVENT_FLAGS(0)),
        make(vk_v, KEYBD_EVENT_FLAGS(0)),
        make(vk_v, KEYEVENTF_KEYUP),
        make(VK_CONTROL, KEYEVENTF_KEYUP),
    ];
    unsafe {
        let _ = SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
    }
}

fn ingest_text(text: &str) -> bool {
    let Ok(mut guard) = shared().lock() else {
        return false;
    };
    if !guard.store.ingest(text) {
        return false;
    }
    bump_seq(&mut guard);
    let snapshot = guard.store.items.clone();
    drop(guard);
    save_entries(&snapshot);
    true
}

/// Case-insensitive search across history, returning up to `limit` newest matches.
pub fn search(query: &str, limit: usize) -> Vec<ClipboardEntry> {
    shared()
        .lock()
        .map(|g| g.store.search(query, limit).into_iter().cloned().collect())
        .unwrap_or_default()
}

pub fn count() -> usize {
    shared().lock().map(|g| g.store.items.len()).unwrap_or(0)
}

/// Monotonic revision number bumped on every history mutation.
pub fn seq() -> u64 {
    SEQ.load(Ordering::Acquire)
}

fn entry_text(id: &str) -> Option<String> {
    shared()
        .lock()
        .ok()
        .and_then(|g| g.store.items.iter().find(|e| e.id == id).map(|e| e.text.clone()))
}

/// Copies arbitrary plain text to the Windows clipboard without pasting.
pub fn copy_text(text: &str) -> bool {
    if text.is_empty() {
        return false;
    }
    write_clipboard_text(text)
}

/// Copies an entry back to the Windows clipboard without pasting.
pub fn copy_item(id: &str) -> bool {
    let Some(text) = entry_text(id) else {
        return false;
    };
    write_clipboard_text(&text)
}

/// Copies an entry to the clipboard and pastes it into the foreground app.
pub fn paste_item(id: &str) -> bool {
    let Some(text) = entry_text(id) else {
        return false;
    };
    if !write_clipboard_text(&text) {
        return false;
    }
    let _ = std::thread::Builder::new()
        .name("orbit-clip-paste".to_string())
        .spawn(|| {
            std::thread::sleep(Duration::from_millis(45));
            send_ctrl_v();
        });
    true
}

/// Removes one entry from history.
pub fn remove(id: &str) -> bool {
    let Ok(mut guard) = shared().lock() else {
        return false;
    };
    if !guard.store.remove(id) {
        return false;
    }
    bump_seq(&mut guard);
    let snapshot = guard.store.items.clone();
    drop(guard);
    save_entries(&snapshot);
    true
}

/// Clears all clipboard history entries.
pub fn clear() {
    let Ok(mut guard) = shared().lock() else {
        return;
    };
    if guard.store.items.is_empty() {
        return;
    }
    guard.store.clear();
    bump_seq(&mut guard);
    drop(guard);
    save_entries(&[]);
}

/// Collapses whitespace/newlines into a single-line UI preview.
pub fn make_preview(text: &str) -> String {
    let mut collapsed = String::new();
    let mut prev_space = false;
    for ch in text.chars() {
        if ch.is_whitespace() {
            if !prev_space && !collapsed.is_empty() {
                collapsed.push(' ');
            }
            prev_space = true;
        } else {
            collapsed.push(ch);
            prev_space = false;
        }
    }
    let trimmed = collapsed.trim();
    const PREVIEW_CHARS: usize = 120;
    let mut preview: String = trimmed.chars().take(PREVIEW_CHARS).collect();
    if trimmed.chars().count() > PREVIEW_CHARS {
        preview.push('…');
    }
    preview
}

/// Short metadata label shown beneath the preview (kind + size).
pub fn make_meta(text: &str) -> String {
    let chars = text.chars().count();
    let trimmed = text.trim();
    let is_url = (trimmed.starts_with("http://") || trimmed.starts_with("https://"))
        && !trimmed.chars().any(|c| c.is_whitespace());
    let lines = text.lines().count().max(1);
    if is_url {
        format!("Link · {chars} chars")
    } else if lines > 1 {
        format!("{} lines · {chars} chars", lines)
    } else {
        format!("Text · {chars} chars")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clipboard_store_ingests_dedupes_caps_and_searches() {
        let mut store = ClipboardStore::default();
        assert!(store.ingest("hello world"));
        assert!(store.ingest("second line\nwith newline"));
        assert!(store.ingest("https://example.com/path"));
        assert_eq!(store.items.len(), 3);

        // Exact duplicate moves to the top without growing.
        assert!(store.ingest("hello world"));
        assert_eq!(store.items.len(), 3);
        assert_eq!(store.items[0].text, "hello world");
        // Newest duplicate at top is a no-op.
        assert!(!store.ingest("hello world"));

        // Empty and oversized values are rejected.
        assert!(!store.ingest("   \n\t "));
        assert!(!store.ingest(&"x".repeat(MAX_TEXT_CHARS + 1)));

        // Case-insensitive search.
        let hits = store.search("EXAMPLE", 10);
        assert_eq!(hits.len(), 1);
        assert!(hits[0].text.contains("example.com"));
        assert_eq!(store.search("", 2).len(), 2);

        // Remove.
        let id = store.items[1].id.clone();
        assert!(store.remove(&id));
        assert!(!store.items.iter().any(|e| e.id == id));
        assert!(!store.remove(&id));

        // Cap evicts oldest entries.
        for i in 0..(MAX_CLIPBOARD_ITEMS + 5) {
            store.ingest(&format!("bulk item {i}"));
        }
        assert_eq!(store.items.len(), MAX_CLIPBOARD_ITEMS);
        assert_eq!(store.items[0].text, format!("bulk item {}", MAX_CLIPBOARD_ITEMS + 4));

        store.clear();
        assert!(store.items.is_empty());
    }

    #[test]
    fn clipboard_preview_and_meta_formatting() {
        let preview = make_preview("  first line\n\tsecond   line  ");
        assert_eq!(preview, "first line second line");

        let long = "a".repeat(200);
        let preview_long = make_preview(&long);
        assert_eq!(preview_long.chars().count(), 121);
        assert!(preview_long.ends_with('…'));

        assert_eq!(make_meta("https://orbit.test/x"), "Link · 20 chars");
        assert_eq!(make_meta("one\ntwo\nthree"), "3 lines · 13 chars");
        assert_eq!(make_meta("plain text"), "Text · 10 chars");
    }
}
