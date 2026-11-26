//! Asynchronous synchronized & unsynchronized lyrics provider for Orbit Dynamic Notch.
//!
//! Uses the public, open-source LRCLIB API (`https://lrclib.net/api/get`) via native
//! Windows WinHTTP (`winhttp.dll`) with zero extra crate dependencies.
//! - Supports synchronized LRC lyrics with timestamp highlighting.
//! - Falls back gracefully to plain (unsynchronized) lyrics or an explicit unavailable state.
//! - Never blocks the UI thread and caches up to 20 tracks in memory.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use windows::Win32::Networking::WinHttp::{
    WINHTTP_ACCESS_TYPE_DEFAULT_PROXY, WINHTTP_FLAG_SECURE, WINHTTP_QUERY_FLAG_NUMBER,
    WINHTTP_QUERY_STATUS_CODE, WinHttpCloseHandle, WinHttpConnect, WinHttpOpen,
    WinHttpOpenRequest, WinHttpQueryDataAvailable, WinHttpQueryHeaders, WinHttpReadData,
    WinHttpReceiveResponse, WinHttpSendRequest, WinHttpSetTimeouts,
};
use windows::core::{HSTRING, PCWSTR};

#[derive(Clone, Debug, PartialEq)]
pub struct LyricLine {
    /// Timestamp in seconds, or `-1.0` for unsynchronized plain lyrics.
    pub time_secs: f64,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq)]
pub enum LyricsState {
    Idle,
    Loading,
    Synced(Vec<LyricLine>),
    Plain(Vec<LyricLine>),
    Unavailable(String),
}

struct LyricsCache {
    entries: HashMap<String, LyricsState>,
    order: Vec<String>,
    in_flight: Option<String>,
}

impl LyricsCache {
    fn new() -> Self {
        Self {
            entries: HashMap::new(),
            order: Vec::new(),
            in_flight: None,
        }
    }

    fn insert(&mut self, key: String, state: LyricsState) {
        if !self.entries.contains_key(&key) {
            self.order.push(key.clone());
            if self.order.len() > 20 {
                let oldest = self.order.remove(0);
                self.entries.remove(&oldest);
            }
        }
        self.entries.insert(key, state);
    }
}

static LYRICS_CACHE: OnceLock<Arc<Mutex<LyricsCache>>> = OnceLock::new();

fn cache() -> &'static Arc<Mutex<LyricsCache>> {
    LYRICS_CACHE.get_or_init(|| Arc::new(Mutex::new(LyricsCache::new())))
}

pub fn track_key(title: &str, artist: &str) -> String {
    format!(
        "{}|{}",
        title.trim().to_ascii_lowercase(),
        artist.trim().to_ascii_lowercase()
    )
}

/// Returns the cached lyrics state for `(title, artist)`. If not cached yet and
/// `fetch_if_missing` is true, kicks off a non-blocking background WinHTTP lookup.
pub fn get_or_fetch_lyrics(
    title: &str,
    artist: &str,
    album: &str,
    duration_secs: f64,
    fetch_if_missing: bool,
) -> LyricsState {
    let title_clean = title.trim();
    let artist_clean = artist.trim();
    if title_clean.is_empty() {
        return LyricsState::Idle;
    }

    let key = track_key(title_clean, artist_clean);
    let c = cache();
    let mut guard = c.lock().unwrap();

    if let Some(existing) = guard.entries.get(&key) {
        return existing.clone();
    }
    if guard.in_flight.as_deref() == Some(key.as_str()) {
        return LyricsState::Loading;
    }
    if !fetch_if_missing {
        return LyricsState::Idle;
    }

    guard.in_flight = Some(key.clone());
    drop(guard);

    let title_owned = title_clean.to_string();
    let artist_owned = artist_clean.to_string();
    let album_owned = album.trim().to_string();
    let dur_i64 = duration_secs.round() as i64;
    let c_clone = c.clone();

    let _ = std::thread::Builder::new()
        .name("orbit-lyrics".to_string())
        .spawn(move || {
            let result = fetch_lrclib(&title_owned, &artist_owned, &album_owned, dur_i64);
            if let Ok(mut g) = c_clone.lock() {
                if g.in_flight.as_deref() == Some(key.as_str()) {
                    g.in_flight = None;
                }
                g.insert(key, result);
            }
        });

    LyricsState::Loading
}

/// Finds the active lyric line index for a given playback position (seconds).
pub fn active_lyric_index(lines: &[LyricLine], position_secs: f64) -> i32 {
    if lines.is_empty() || lines[0].time_secs < 0.0 {
        return -1;
    }
    let mut active = -1i32;
    for (i, line) in lines.iter().enumerate() {
        if line.time_secs <= position_secs + 0.15 {
            active = i as i32;
        } else {
            break;
        }
    }
    active
}

/// Parses standard LRC format `[mm:ss.xx] lyric text` into sorted `LyricLine`s.
pub fn parse_lrc(lrc: &str) -> Vec<LyricLine> {
    let mut out = Vec::new();
    for raw_line in lrc.lines() {
        let line = raw_line.trim();
        if !line.starts_with('[') {
            continue;
        }
        let Some(close) = line.find(']') else { continue };
        let tag = &line[1..close];
        let text = line[close + 1..].trim();
        if let Some(secs) = parse_lrc_timestamp(tag) {
            let normalized = if text.is_empty() || text == "♪" || text == "♫" || text == "..." {
                "...."
            } else {
                text
            };
            // Avoid duplicate consecutive instrumental markers
            if normalized == "...." && out.last().map(|l: &LyricLine| l.text == "....").unwrap_or(false) {
                continue;
            }
            out.push(LyricLine {
                time_secs: secs,
                text: normalized.to_string(),
            });
        }
    }
    out.sort_by(|a, b| {
        a.time_secs
            .partial_cmp(&b.time_secs)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    out
}

fn parse_lrc_timestamp(tag: &str) -> Option<f64> {
    let mut parts = tag.split(':');
    let mins: f64 = parts.next()?.trim().parse().ok()?;
    let secs: f64 = parts.next()?.trim().parse().ok()?;
    if mins < 0.0 || secs < 0.0 {
        return None;
    }
    Some(mins * 60.0 + secs)
}

fn percent_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len() + 16);
    for b in input.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            b' ' => out.push_str("%20"),
            _ => out.push_str(&format!("%{:02X}", b)),
        }
    }
    out
}

fn fetch_lrclib(title: &str, artist: &str, album: &str, duration: i64) -> LyricsState {
    let mut path = format!(
        "/api/get?track_name={}&artist_name={}",
        percent_encode(title),
        percent_encode(artist)
    );
    if !album.is_empty() {
        path.push_str("&album_name=");
        path.push_str(&percent_encode(album));
    }
    if duration > 5 {
        path.push_str(&format!("&duration={duration}"));
    }

    let body = match winhttp_https_get("lrclib.net", &path) {
        Ok((200, text)) => text,
        Ok((404, _)) => {
            // Fallback: try search endpoint if exact match wasn't found
            let search_path = format!(
                "/api/search?track_name={}&artist_name={}",
                percent_encode(title),
                percent_encode(artist)
            );
            match winhttp_https_get("lrclib.net", &search_path) {
                Ok((200, arr_text)) => {
                    if let Ok(serde_json::Value::Array(arr)) = serde_json::from_str(&arr_text) {
                        if let Some(first) = arr.first() {
                            return parse_lrclib_entry(first);
                        }
                    }
                    return LyricsState::Unavailable("Lyrics not found for this track".to_string());
                }
                _ => return LyricsState::Unavailable("Lyrics not found for this track".to_string()),
            }
        }
        Ok((code, _)) => {
            return LyricsState::Unavailable(format!("Lyrics service unavailable (HTTP {code})"));
        }
        Err(_) => {
            return LyricsState::Unavailable("Offline or lyrics service unreachable".to_string());
        }
    };

    match serde_json::from_str::<serde_json::Value>(&body) {
        Ok(val) => parse_lrclib_entry(&val),
        Err(_) => LyricsState::Unavailable("Invalid lyrics response".to_string()),
    }
}

fn parse_lrclib_entry(val: &serde_json::Value) -> LyricsState {
    if val
        .get("instrumental")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
    {
        return LyricsState::Unavailable("Instrumental track".to_string());
    }
    if let Some(synced) = val.get("syncedLyrics").and_then(|v| v.as_str()) {
        let parsed = parse_lrc(synced);
        if !parsed.is_empty() {
            return LyricsState::Synced(parsed);
        }
    }
    if let Some(plain) = val.get("plainLyrics").and_then(|v| v.as_str()) {
        let lines: Vec<LyricLine> = plain
            .lines()
            .map(|l| l.trim())
            .filter(|l| !l.is_empty())
            .map(|l| LyricLine {
                time_secs: -1.0,
                text: l.to_string(),
            })
            .collect();
        if !lines.is_empty() {
            return LyricsState::Plain(lines);
        }
    }
    LyricsState::Unavailable("Lyrics not available".to_string())
}

fn winhttp_https_get(host: &str, path: &str) -> Result<(u32, String), ()> {
    unsafe {
        let ua = HSTRING::from("OrbitLauncher/1.0 (https://github.com/orbit-launcher)");
        let h_session = WinHttpOpen(
            PCWSTR(ua.as_ptr()),
            WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        );
        if h_session.is_null() {
            return Err(());
        }
        let _ = WinHttpSetTimeouts(h_session, 4000, 4000, 4000, 5000);

        let host_w = HSTRING::from(host);
        let h_connect = WinHttpConnect(h_session, PCWSTR(host_w.as_ptr()), 443, 0);
        if h_connect.is_null() {
            let _ = WinHttpCloseHandle(h_session);
            return Err(());
        }

        let verb_w = HSTRING::from("GET");
        let path_w = HSTRING::from(path);
        let h_req = WinHttpOpenRequest(
            h_connect,
            PCWSTR(verb_w.as_ptr()),
            PCWSTR(path_w.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            WINHTTP_FLAG_SECURE,
        );
        if h_req.is_null() {
            let _ = WinHttpCloseHandle(h_connect);
            let _ = WinHttpCloseHandle(h_session);
            return Err(());
        }

        let ok = WinHttpSendRequest(h_req, None, None, 0, 0, 0).is_ok()
            && WinHttpReceiveResponse(h_req, std::ptr::null_mut()).is_ok();

        let result = if ok {
            let mut status_code: u32 = 0;
            let mut status_len = std::mem::size_of::<u32>() as u32;
            let _ = WinHttpQueryHeaders(
                h_req,
                WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                PCWSTR::null(),
                Some(&mut status_code as *mut _ as *mut _),
                &mut status_len,
                std::ptr::null_mut(),
            );

            let mut buf = Vec::new();
            loop {
                let mut avail: u32 = 0;
                if WinHttpQueryDataAvailable(h_req, &mut avail).is_err() || avail == 0 {
                    break;
                }
                if buf.len() + (avail as usize) > 512 * 1024 {
                    break; // safety cap 512 KB
                }
                let start = buf.len();
                buf.resize(start + avail as usize, 0);
                let mut read: u32 = 0;
                if WinHttpReadData(h_req, buf[start..].as_mut_ptr() as *mut _, avail, &mut read)
                    .is_err()
                {
                    break;
                }
                buf.truncate(start + read as usize);
                if read == 0 {
                    break;
                }
            }
            Ok((status_code, String::from_utf8_lossy(&buf).into_owned()))
        } else {
            Err(())
        };

        let _ = WinHttpCloseHandle(h_req);
        let _ = WinHttpCloseHandle(h_connect);
        let _ = WinHttpCloseHandle(h_session);
        result
    }
}
