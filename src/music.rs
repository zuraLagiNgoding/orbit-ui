//! Windows Global System Media Transport Controls (GSMTC) integration for Orbit.
//!
//! Controls media playback across web browsers, Spotify, and native media applications.
//! Completely thread-safe and isolated from the UI thread to guarantee zero UI freezes or crashes.

#![allow(dead_code)]

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use windows::Media::Control::{
    GlobalSystemMediaTransportControlsSession,
    GlobalSystemMediaTransportControlsSessionManager,
    GlobalSystemMediaTransportControlsSessionPlaybackStatus,
};
use windows::Storage::Streams::{DataReader, InputStreamOptions};

#[derive(Clone, Debug, PartialEq)]
pub struct MediaThumbnailRgba {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct MediaTrackInfo {
    pub title: String,
    pub artist: String,
    pub album: String,
    pub source_app: String,
    pub raw_app_id: String,
    pub is_playing: bool,
    pub can_play_pause: bool,
    pub can_skip_next: bool,
    pub can_skip_prev: bool,
    pub has_media: bool,
    pub session_count: usize,
    pub active_session_index: usize,
    /// Shared so that the per-poll / per-tick `MediaTrackInfo` clones (worker
    /// state, UI refresh every second) do not copy the decoded RGBA each time.
    pub thumbnail: Option<Arc<MediaThumbnailRgba>>,
    /// Current playback position reported by GSMTC (seconds).
    pub position_secs: f64,
    /// Total track duration reported by GSMTC (seconds). 0.0 when unavailable.
    pub duration_secs: f64,
    /// Whether the active media session supports seeking.
    pub can_seek: bool,
    /// Monotonic timestamp of when `position_secs` was sampled, for smooth interpolation.
    pub timeline_sampled_at: Option<Instant>,
}

impl MediaTrackInfo {
    /// Returns the live estimated playback position in seconds, extrapolating
    /// forward when playing so progress bars and synced lyrics move smoothly
    /// without polling GSMTC more frequently.
    pub fn live_position_secs(&self) -> f64 {
        if !self.has_media {
            return 0.0;
        }
        let mut pos = self.position_secs;
        if self.is_playing {
            if let Some(t) = self.timeline_sampled_at {
                pos += t.elapsed().as_secs_f64();
            }
        }
        if self.duration_secs > 0.0 {
            pos.clamp(0.0, self.duration_secs)
        } else {
            pos.max(0.0)
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct MediaSessionEntry {
    pub id: String,
    pub name: String,
    pub is_current: bool,
}

struct MediaWorkerState {
    current: MediaTrackInfo,
    selected_app_id: String,
    last_query: Option<Instant>,
    needs_refresh: bool,
}

struct MediaController {
    state: Mutex<MediaWorkerState>,
    cvar: Condvar,
    worker_started: AtomicBool,
}

static CONTROLLER: OnceLock<Arc<MediaController>> = OnceLock::new();

fn get_controller() -> &'static Arc<MediaController> {
    CONTROLLER.get_or_init(|| {
        let ctrl = Arc::new(MediaController {
            state: Mutex::new(MediaWorkerState {
                current: MediaTrackInfo::default(),
                selected_app_id: String::new(),
                last_query: None,
                needs_refresh: true,
            }),
            cvar: Condvar::new(),
            worker_started: AtomicBool::new(false),
        });
        ensure_worker(&ctrl);
        ctrl
    })
}

fn ensure_worker(ctrl: &Arc<MediaController>) {
    if ctrl
        .worker_started
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_ok()
    {
        let ctrl_clone = ctrl.clone();
        let _ = std::thread::Builder::new()
            .name("orbit-gsmtc-worker".to_string())
            .spawn(move || {
                unsafe {
                    let _ = windows::Win32::System::Com::CoInitializeEx(
                        None,
                        windows::Win32::System::Com::COINIT_MULTITHREADED,
                    );
                }
                worker_loop(ctrl_clone);
            });
    }
}

fn worker_loop(ctrl: Arc<MediaController>) {
    // Consecutive polls that reported "no media" while media was showing.
    let mut empty_streak = 0u32;
    let mut manager_slot: Option<GlobalSystemMediaTransportControlsSessionManager> = None;
    loop {
        let (selected_id, prev) = {
            let mut state = ctrl.state.lock().unwrap();
            while !state.needs_refresh {
                let result = ctrl
                    .cvar
                    .wait_timeout(state, Duration::from_millis(1500))
                    .unwrap();
                state = result.0;
                if result.1.timed_out() {
                    break;
                }
            }
            state.needs_refresh = false;
            (state.selected_app_id.clone(), state.current.clone())
        };

        // Perform GSMTC query with catch_unwind to guard against any WinRT exceptions
        let query_res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            query_gsmtc(&selected_id, &prev, &mut manager_slot)
        }));

        if let Ok(Ok(track_info)) = query_res {
            // GSMTC briefly reports an empty session around track changes / app
            // hiccups. Showing that blip swaps the whole widget layout (art ->
            // placeholder -> art), so accept "no media" only once it persists.
            if prev.has_media && !track_info.has_media && track_info.session_count > 0 {
                empty_streak += 1;
                if empty_streak < 2 {
                    std::thread::sleep(Duration::from_millis(200));
                    continue;
                }
            } else {
                empty_streak = 0;
            }
            if let Ok(mut state) = ctrl.state.lock() {
                state.current = track_info;
                state.last_query = Some(Instant::now());
            }
        }

        // Small sleep to prevent tight looping
        std::thread::sleep(Duration::from_millis(200));
    }
}

pub fn trigger_worker_refresh() {
    let ctrl = get_controller();
    if let Ok(mut state) = ctrl.state.lock() {
        state.needs_refresh = true;
        ctrl.cvar.notify_one();
    }
}

/// Retrieves the current media status instantly from cache without blocking the UI thread.
pub fn get_current_media_track(selected_id: &str) -> MediaTrackInfo {
    let ctrl = get_controller();
    let mut state = ctrl.state.lock().unwrap();
    // Never let an unselected caller ("") overwrite an explicitly chosen media session
    // from another surface (e.g. Music Widget vs Dynamic Notch).
    if !selected_id.is_empty() && state.selected_app_id != selected_id {
        state.selected_app_id = selected_id.to_string();
        state.needs_refresh = true;
        ctrl.cvar.notify_one();
    }
    state.current.clone()
}

/// Signals an immediate background GSMTC refresh and returns the current cache.
pub fn refresh_media_now(selected_id: &str) -> MediaTrackInfo {
    let ctrl = get_controller();
    if let Ok(mut state) = ctrl.state.lock() {
        state.selected_app_id = selected_id.to_string();
        state.needs_refresh = true;
        ctrl.cvar.notify_one();
        state.current.clone()
    } else {
        MediaTrackInfo::default()
    }
}

fn clean_app_name(raw_id: &str) -> String {
    let s = raw_id.trim();
    if s.is_empty() {
        return "Media App".to_string();
    }
    let lower = s.to_ascii_lowercase();
    if lower.contains("spotify") {
        return "Spotify".to_string();
    }
    if lower.contains("chrome") {
        return "Google Chrome".to_string();
    }
    if lower.contains("msedge") || lower.contains("edge") {
        return "Microsoft Edge".to_string();
    }
    if lower.contains("firefox") {
        return "Firefox".to_string();
    }
    if lower.contains("brave") {
        return "Brave".to_string();
    }
    if lower.contains("opera") {
        return "Opera".to_string();
    }
    if lower.contains("apple") || lower.contains("itunes") {
        return "Apple Music".to_string();
    }
    if lower.contains("foobar") {
        return "foobar2000".to_string();
    }
    if lower.contains("vlc") {
        return "VLC".to_string();
    }
    // Take stem or last part of AppUserModelId
    if let Some(pos) = s.rfind('\\').or_else(|| s.rfind('/')) {
        let tail = &s[pos + 1..];
        tail.strip_suffix(".exe").unwrap_or(tail).to_string()
    } else if let Some(pos) = s.rfind('!') {
        let tail = &s[pos + 1..];
        tail.to_string()
    } else {
        s.to_string()
    }
}

fn query_gsmtc(
    selected_id: &str,
    prev: &MediaTrackInfo,
    mgr_slot: &mut Option<GlobalSystemMediaTransportControlsSessionManager>,
) -> windows::core::Result<MediaTrackInfo> {
    if mgr_slot.is_none() {
        let manager_op = GlobalSystemMediaTransportControlsSessionManager::RequestAsync()?;
        *mgr_slot = Some(manager_op.get()?);
    }
    let manager = mgr_slot.as_ref().unwrap();
    let sessions = match manager.GetSessions() {
        Ok(s) => s,
        Err(e) => {
            *mgr_slot = None;
            return Err(e);
        }
    };
    let session_count = sessions.Size()? as usize;

    if session_count == 0 {
        return Ok(MediaTrackInfo::default());
    }

    // Find the target session or pick current / first
    let mut chosen_session: Option<GlobalSystemMediaTransportControlsSession> = None;
    let mut active_idx = 0;

    if !selected_id.is_empty() {
        for (i, s) in sessions.clone().into_iter().enumerate() {
            if let Ok(app_id) = s.SourceAppUserModelId() {
                if app_id.to_string_lossy() == selected_id {
                    chosen_session = Some(s);
                    active_idx = i;
                    break;
                }
            }
        }
    }

    if chosen_session.is_none() {
        // Stabilize multi-source selection so sessions never oscillate:
        // 1. Prefer an actively Playing session (keeping `prev.source_app` if it is playing).
        // 2. Otherwise keep `prev.source_app` if it still exists.
        // 3. Fallback to GSMTC GetCurrentSession() or session 0.
        let mut first_playing: Option<(usize, GlobalSystemMediaTransportControlsSession)> = None;
        let mut prev_match: Option<(usize, GlobalSystemMediaTransportControlsSession)> = None;

        for (i, s) in sessions.clone().into_iter().enumerate() {
            let app_name = s
                .SourceAppUserModelId()
                .map(|h| clean_app_name(&h.to_string_lossy()))
                .unwrap_or_default();
            let playing = s
                .GetPlaybackInfo()
                .ok()
                .and_then(|p| p.PlaybackStatus().ok())
                .map(|st| st == GlobalSystemMediaTransportControlsSessionPlaybackStatus::Playing)
                .unwrap_or(false);

            if playing {
                if !prev.source_app.is_empty() && app_name == prev.source_app {
                    chosen_session = Some(s);
                    active_idx = i;
                    break;
                }
                if first_playing.is_none() {
                    first_playing = Some((i, s));
                    continue;
                }
            } else if !prev.source_app.is_empty() && app_name == prev.source_app && prev_match.is_none() {
                prev_match = Some((i, s));
            }
        }

        if chosen_session.is_none() {
            if let Some((i, s)) = first_playing {
                chosen_session = Some(s);
                active_idx = i;
            } else if let Some((i, s)) = prev_match {
                chosen_session = Some(s);
                active_idx = i;
            } else if let Ok(current) = manager.GetCurrentSession() {
                chosen_session = Some(current);
            } else if session_count > 0 {
                chosen_session = sessions.GetAt(0).ok();
            }
        }
    }

    let Some(session) = chosen_session else {
        return Ok(MediaTrackInfo::default());
    };

    let raw_app_id = session
        .SourceAppUserModelId()
        .map(|h| h.to_string_lossy())
        .unwrap_or_default();
    let source_app = clean_app_name(&raw_app_id);

    // Read PlaybackInfo
    let mut is_playing = false;
    let mut can_play_pause = true;
    let mut can_skip_next = true;
    let mut can_skip_prev = true;
    let mut can_seek = false;

    if let Ok(playback) = session.GetPlaybackInfo() {
        if let Ok(status) = playback.PlaybackStatus() {
            is_playing = status == GlobalSystemMediaTransportControlsSessionPlaybackStatus::Playing;
        }
        if let Ok(controls) = playback.Controls() {
            can_play_pause = controls.IsPlayPauseToggleEnabled().unwrap_or(true)
                || controls.IsPlayEnabled().unwrap_or(true)
                || controls.IsPauseEnabled().unwrap_or(true);
            can_skip_next = controls.IsNextEnabled().unwrap_or(true);
            can_skip_prev = controls.IsPreviousEnabled().unwrap_or(true);
            can_seek = controls.IsPlaybackPositionEnabled().unwrap_or(false);
        }
    }

    // Read TimelineProperties (position & duration)
    let mut position_secs = 0.0f64;
    let mut duration_secs = 0.0f64;
    let mut timeline_sampled_at = None;
    if let Ok(timeline) = session.GetTimelineProperties() {
        let start_ticks = timeline.StartTime().map(|t| t.Duration).unwrap_or(0);
        let end_ticks = timeline.EndTime().map(|t| t.Duration).unwrap_or(0);
        let pos_ticks = timeline.Position().map(|t| t.Duration).unwrap_or(0);
        if end_ticks > start_ticks {
            duration_secs = (end_ticks - start_ticks) as f64 / 10_000_000.0;
            position_secs = ((pos_ticks - start_ticks).max(0) as f64 / 10_000_000.0)
                .clamp(0.0, duration_secs);
            // Only treat the sample timestamp as fresh when the timeline actually
            // moved or playback just started/changed track, preventing drift when
            // a player updates Position lazily.
            timeline_sampled_at = Some(Instant::now());
        }
    }

    // Read MediaProperties
    let mut title = String::new();
    let mut artist = String::new();
    let mut album = String::new();
    let mut thumbnail_data = None;

    if let Ok(prop_op) = session.TryGetMediaPropertiesAsync() {
        if let Ok(props) = prop_op.get() {
            title = props
                .Title()
                .map(|h| h.to_string_lossy())
                .unwrap_or_default();
            artist = props
                .Artist()
                .map(|h| h.to_string_lossy())
                .unwrap_or_default();
            album = props
                .AlbumTitle()
                .map(|h| h.to_string_lossy())
                .unwrap_or_default();

            let same_track = prev.title == title
                && prev.artist == artist
                && prev.album == album
                && prev.source_app == source_app;
            if same_track && prev.thumbnail.is_some() {
                // Same track: keep the decoded art instead of re-reading and
                // re-decoding it every poll (CPU, and a failed read would blank it).
            } else if let Ok(thumb_ref) = props.Thumbnail() {
                if let Ok(stream_op) = thumb_ref.OpenReadAsync() {
                    if let Ok(stream) = stream_op.get() {
                        if let Ok(size) = stream.Size() {
                            if size > 0 && size < 5 * 1024 * 1024 {
                                let len = size as u32;
                                if let Ok(reader) = DataReader::CreateDataReader(&stream) {
                                    reader.SetInputStreamOptions(InputStreamOptions::None).ok();
                                    if let Ok(load_op) = reader.LoadAsync(len) {
                                        if load_op.get().is_ok() {
                                            let mut bytes = vec![0u8; len as usize];
                                            if reader.ReadBytes(&mut bytes).is_ok() {
                                                thumbnail_data = Some(bytes);
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    let has_media = !title.is_empty() || !artist.is_empty() || is_playing;
    let same_track = prev.title == title
        && prev.artist == artist
        && prev.album == album
        && prev.source_app == source_app;
    if same_track
        && is_playing
        && prev.is_playing
        && (position_secs - prev.position_secs).abs() < 0.01
        && prev.timeline_sampled_at.is_some()
    {
        timeline_sampled_at = prev.timeline_sampled_at;
    }
    let thumbnail = match thumbnail_data.as_deref().and_then(decode_thumbnail_bytes) {
        Some(t) => Some(Arc::new(t)),
        None if same_track => prev.thumbnail.clone(),
        None => None,
    };

    Ok(MediaTrackInfo {
        title,
        artist,
        album,
        source_app,
        raw_app_id,
        is_playing,
        can_play_pause,
        can_skip_next,
        can_skip_prev,
        has_media,
        session_count,
        active_session_index: active_idx,
        thumbnail,
        position_secs,
        duration_secs,
        can_seek,
        timeline_sampled_at,
    })
}

pub fn decode_thumbnail_bytes(bytes: &[u8]) -> Option<MediaThumbnailRgba> {
    if bytes.is_empty() || bytes.len() > 10 * 1024 * 1024 {
        return None;
    }
    // 1. Try direct in-memory PNG decoding if magic bytes match
    if bytes.starts_with(&[0x89, 0x50, 0x4E, 0x47]) {
        let cursor = std::io::Cursor::new(bytes);
        let decoder = png::Decoder::new(cursor);
        if let Ok(mut reader) = decoder.read_info() {
            let buf_size = reader.output_buffer_size()?;
            let mut buf = vec![0u8; buf_size];
            if let Ok(info) = reader.next_frame(&mut buf) {
                buf.truncate(info.buffer_size());
                let (width, height) = (info.width, info.height);
                if width == 0 || height == 0 || width > 2048 || height > 2048 {
                    return None;
                }
                let rgba = match info.color_type {
                    png::ColorType::Rgba => buf,
                    png::ColorType::Rgb => {
                        let mut out = Vec::with_capacity((width * height * 4) as usize);
                        for chunk in buf.chunks_exact(3) {
                            out.extend_from_slice(&[chunk[0], chunk[1], chunk[2], 255]);
                        }
                        out
                    }
                    png::ColorType::Grayscale => {
                        let mut out = Vec::with_capacity((width * height * 4) as usize);
                        for &g in &buf {
                            out.extend_from_slice(&[g, g, g, 255]);
                        }
                        out
                    }
                    png::ColorType::GrayscaleAlpha => {
                        let mut out = Vec::with_capacity((width * height * 4) as usize);
                        for chunk in buf.chunks_exact(2) {
                            out.extend_from_slice(&[chunk[0], chunk[0], chunk[0], chunk[1]]);
                        }
                        out
                    }
                    _ => return None,
                };
                if rgba.len() == (width * height * 4) as usize {
                    return Some(MediaThumbnailRgba { width, height, rgba });
                }
            }
        }
    }

    // 2. Fallback to Windows Shell item image factory for JPEG or other formats
    let pid = std::process::id();
    let now_nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let temp_file = std::env::temp_dir().join(format!("orbit_music_thumb_{pid}_{now_nanos}.jpg"));
    if std::fs::write(&temp_file, bytes).is_ok() {
        let res = crate::widgets::decode_via_shell_image_factory_sized(&temp_file, 400);
        let _ = std::fs::remove_file(&temp_file);
        if let Some(d) = res {
            if d.width > 0 && d.height > 0 && d.rgba.len() == (d.width * d.height * 4) as usize {
                return Some(MediaThumbnailRgba {
                    width: d.width,
                    height: d.height,
                    rgba: d.rgba,
                });
            }
        }
    }
    None
}

/// Lists all currently active GSMTC media sessions.
pub fn get_media_sessions() -> Vec<MediaSessionEntry> {
    let Ok(manager_op) = GlobalSystemMediaTransportControlsSessionManager::RequestAsync() else {
        return Vec::new();
    };
    let Ok(manager) = manager_op.get() else {
        return Vec::new();
    };
    let Ok(sessions) = manager.GetSessions() else {
        return Vec::new();
    };
    let current_id = manager
        .GetCurrentSession()
        .and_then(|s| s.SourceAppUserModelId())
        .map(|h| h.to_string_lossy())
        .unwrap_or_default();

    let mut list = Vec::new();
    for s in sessions.into_iter() {
        if let Ok(h) = s.SourceAppUserModelId() {
            let id = h.to_string_lossy();
            let name = clean_app_name(&id);
            let is_current = id == current_id;
            list.push(MediaSessionEntry {
                id,
                name,
                is_current,
            });
        }
    }
    list
}

/// Commands the active media session to toggle play/pause safely in the background.
pub fn media_play_pause(selected_id: &str) -> bool {
    let id = selected_id.to_string();
    std::thread::spawn(move || {
        unsafe {
            let _ = windows::Win32::System::Com::CoInitializeEx(
                None,
                windows::Win32::System::Com::COINIT_MULTITHREADED,
            );
        }
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            execute_session_cmd(&id, |session| {
                if let Ok(op) = session.TryTogglePlayPauseAsync() {
                    if let Ok(success) = op.get() {
                        if success {
                            return true;
                        }
                    }
                }
                if let Ok(playback) = session.GetPlaybackInfo() {
                    if let Ok(status) = playback.PlaybackStatus() {
                        if status == GlobalSystemMediaTransportControlsSessionPlaybackStatus::Playing {
                            if let Ok(op) = session.TryPauseAsync() {
                                return op.get().unwrap_or(false);
                            }
                        } else if let Ok(op) = session.TryPlayAsync() {
                            return op.get().unwrap_or(false);
                        }
                    }
                }
                false
            });
        }));
        trigger_worker_refresh();
    });
    true
}

/// Commands the active media session to skip to the next track safely in the background.
pub fn media_skip_next(selected_id: &str) -> bool {
    let id = selected_id.to_string();
    std::thread::spawn(move || {
        unsafe {
            let _ = windows::Win32::System::Com::CoInitializeEx(
                None,
                windows::Win32::System::Com::COINIT_MULTITHREADED,
            );
        }
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            execute_session_cmd(&id, |session| {
                if let Ok(op) = session.TrySkipNextAsync() {
                    op.get().unwrap_or(false)
                } else {
                    false
                }
            });
        }));
        trigger_worker_refresh();
    });
    true
}

/// Commands the active media session to skip to the previous track safely in the background.
pub fn media_skip_prev(selected_id: &str) -> bool {
    let id = selected_id.to_string();
    std::thread::spawn(move || {
        unsafe {
            let _ = windows::Win32::System::Com::CoInitializeEx(
                None,
                windows::Win32::System::Com::COINIT_MULTITHREADED,
            );
        }
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            execute_session_cmd(&id, |session| {
                if let Ok(op) = session.TrySkipPreviousAsync() {
                    op.get().unwrap_or(false)
                } else {
                    false
                }
            });
        }));
        trigger_worker_refresh();
    });
    true
}

/// Cycles to the next available media session.
/// Commands the active media session to seek to a playback position (in seconds).
pub fn media_seek(selected_id: &str, position_secs: f64) -> bool {
    let id = selected_id.to_string();
    let ticks = (position_secs.max(0.0) * 10_000_000.0) as i64;
    std::thread::spawn(move || {
        unsafe {
            let _ = windows::Win32::System::Com::CoInitializeEx(
                None,
                windows::Win32::System::Com::COINIT_MULTITHREADED,
            );
        }
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            execute_session_cmd(&id, |session| {
                let start_ticks = session
                    .GetTimelineProperties()
                    .ok()
                    .and_then(|tl| tl.StartTime().ok())
                    .map(|t| t.Duration)
                    .unwrap_or(0);
                if let Ok(op) = session.TryChangePlaybackPositionAsync(start_ticks + ticks) {
                    op.get().unwrap_or(false)
                } else {
                    false
                }
            });
        }));
        trigger_worker_refresh();
    });
    true
}

pub fn cycle_media_session(current_selected_id: &str, delta: i32) -> String {
    let Ok(manager_op) = GlobalSystemMediaTransportControlsSessionManager::RequestAsync() else {
        return String::new();
    };
    let Ok(manager) = manager_op.get() else {
        return String::new();
    };
    let Ok(sessions) = manager.GetSessions() else {
        return String::new();
    };
    let count = match sessions.Size() {
        Ok(s) => s as usize,
        Err(_) => return String::new(),
    };
    if count == 0 {
        return String::new();
    }

    let mut app_ids = Vec::with_capacity(count);
    for s in sessions.into_iter() {
        if let Ok(h) = s.SourceAppUserModelId() {
            app_ids.push(h.to_string_lossy());
        }
    }
    if app_ids.is_empty() {
        return String::new();
    }

    let cur_pos = app_ids
        .iter()
        .position(|id| id == current_selected_id)
        .unwrap_or(0);
    let next_pos = (cur_pos as i32 + delta).rem_euclid(app_ids.len() as i32) as usize;
    let next_id = app_ids[next_pos].clone();
    let ctrl = get_controller();
    if let Ok(mut state) = ctrl.state.lock() {
        state.selected_app_id = next_id.clone();
        state.needs_refresh = true;
        ctrl.cvar.notify_one();
    }
    next_id
}

fn execute_session_cmd<F>(selected_id: &str, action: F) -> bool
where
    F: FnOnce(&GlobalSystemMediaTransportControlsSession) -> bool,
{
    let Ok(manager_op) = GlobalSystemMediaTransportControlsSessionManager::RequestAsync() else {
        return false;
    };
    let Ok(manager) = manager_op.get() else {
        return false;
    };

    let session = if !selected_id.is_empty() {
        if let Ok(sessions) = manager.GetSessions() {
            sessions.into_iter().find(|s| {
                s.SourceAppUserModelId()
                    .map(|h| h.to_string_lossy() == selected_id)
                    .unwrap_or(false)
            })
        } else {
            None
        }
    } else {
        None
    };

    let target_session = match session {
        Some(s) => Some(s),
        None => manager.GetCurrentSession().ok(),
    };

    if let Some(s) = target_session {
        action(&s)
    } else {
        false
    }
}


// ============================================================================
// Native Windows Master Audio Volume Control (WASAPI IAudioEndpointVolume)
// ============================================================================

fn with_endpoint_volume<T, F>(f: F) -> Option<T>
where
    F: FnOnce(&windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume) -> windows::core::Result<T>,
{
    use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
    use windows::Win32::Media::Audio::{
        IMMDeviceEnumerator, MMDeviceEnumerator, eMultimedia, eRender,
    };
    use windows::Win32::System::Com::{
        CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
    };

    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
        let device = enumerator
            .GetDefaultAudioEndpoint(eRender, eMultimedia)
            .ok()?;
        let vol: IAudioEndpointVolume = device.Activate(CLSCTX_ALL, None).ok()?;
        f(&vol).ok()
    }
}

/// Resolves the lowercase executable stem (e.g. `"spotify"`, `"spotifast"`, `"chrome"`)
/// for a given PID using `QueryFullProcessImageNameW`.
fn process_exe_stem(pid: u32) -> Option<String> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{
        OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
        QueryFullProcessImageNameW,
    };
    use windows::core::PWSTR;

    if pid == 0 {
        return None;
    }
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 512];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_WIN32,
            PWSTR(buf.as_mut_ptr()),
            &mut len,
        )
        .is_ok();
        let _ = CloseHandle(handle);
        if !ok || len == 0 {
            return None;
        }
        let full = String::from_utf16_lossy(&buf[..len as usize]);
        let stem = std::path::Path::new(&full)
            .file_stem()
            .and_then(|s| s.to_str())?
            .to_ascii_lowercase();
        Some(stem)
    }
}

/// Checks whether a WASAPI audio session's process exe stem matches the active media app.
fn matches_media_app(exe_stem: &str, raw_app_id: &str, source_app: &str) -> bool {
    let raw_l = raw_app_id.to_ascii_lowercase();
    let src_l = source_app.to_ascii_lowercase();

    // Extract stem from raw_app_id (e.g. "Spotify.exe" -> "spotify", "...!App" -> ...)
    let raw_stem = raw_l
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or(&raw_l)
        .strip_suffix(".exe")
        .unwrap_or(&raw_l);

    if !raw_stem.is_empty() && (exe_stem == raw_stem || raw_stem.contains(exe_stem) || exe_stem.contains(raw_stem)) {
        return true;
    }
    // Common friendly-name -> exe-stem mappings
    if src_l.contains("spotify") && (exe_stem.contains("spotify") || exe_stem.contains("spotifast")) {
        return true;
    }
    if src_l.contains("chrome") && exe_stem.contains("chrome") {
        return true;
    }
    if src_l.contains("edge") && exe_stem.contains("msedge") {
        return true;
    }
    if src_l.contains("firefox") && exe_stem.contains("firefox") {
        return true;
    }
    if src_l.contains("brave") && exe_stem.contains("brave") {
        return true;
    }
    if src_l.contains("opera") && exe_stem.contains("opera") {
        return true;
    }
    if src_l.contains("vlc") && exe_stem.contains("vlc") {
        return true;
    }
    if src_l.contains("foobar") && exe_stem.contains("foobar") {
        return true;
    }
    if !src_l.is_empty() && src_l != "media app" && (exe_stem.contains(&src_l) || src_l.contains(exe_stem)) {
        return true;
    }
    false
}

/// Finds all active WASAPI `ISimpleAudioVolume` sessions matching `(raw_app_id, source_app)`.
fn find_app_audio_volumes(
    raw_app_id: &str,
    source_app: &str,
) -> Vec<windows::Win32::Media::Audio::ISimpleAudioVolume> {
    use windows::Win32::Media::Audio::{
        IAudioSessionControl2, IAudioSessionManager2, IMMDeviceEnumerator, ISimpleAudioVolume,
        MMDeviceEnumerator, eMultimedia, eRender,
    };
    use windows::Win32::System::Com::{
        CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
    };
    use windows::core::Interface;

    let mut out = Vec::new();
    if raw_app_id.trim().is_empty() && source_app.trim().is_empty() {
        return out;
    }
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let Ok(enumerator) =
            CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL)
        else {
            return out;
        };
        let Ok(device) = enumerator.GetDefaultAudioEndpoint(eRender, eMultimedia) else {
            return out;
        };
        let Ok(mgr) = device.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) else {
            return out;
        };
        let Ok(session_enum) = mgr.GetSessionEnumerator() else {
            return out;
        };
        let Ok(count) = session_enum.GetCount() else {
            return out;
        };
        for i in 0..count {
            let Ok(ctrl) = session_enum.GetSession(i) else { continue };
            let Ok(ctrl2) = ctrl.cast::<IAudioSessionControl2>() else { continue };
            let Ok(pid) = ctrl2.GetProcessId() else { continue };
            if let Some(stem) = process_exe_stem(pid) {
                if matches_media_app(&stem, raw_app_id, source_app) {
                    if let Ok(svol) = ctrl.cast::<ISimpleAudioVolume>() {
                        out.push(svol);
                    }
                }
            }
        }
    }
    out
}

/// Returns `(volume_0_to_1, is_muted)` for the specific active media app's WASAPI
/// session (e.g. Spotifast / Spotify / Chrome), falling back to master volume if absent.
pub fn get_app_volume(raw_app_id: &str, source_app: &str) -> (f32, bool) {
    let sessions = find_app_audio_volumes(raw_app_id, source_app);
    if let Some(svol) = sessions.first() {
        unsafe {
            let level = svol.GetMasterVolume().unwrap_or(1.0);
            let muted = svol.GetMute().map(|b| b.as_bool()).unwrap_or(false);
            return (level.clamp(0.0, 1.0), muted);
        }
    }
    get_system_volume()
}

/// Sets the volume (`0.0..=1.0`) for ONLY the active media app's WASAPI sessions.
pub fn set_app_volume(raw_app_id: &str, source_app: &str, level: f32) {
    let clamped = level.clamp(0.0, 1.0);
    let sessions = find_app_audio_volumes(raw_app_id, source_app);
    if !sessions.is_empty() {
        unsafe {
            for svol in &sessions {
                let _ = svol.SetMasterVolume(clamped, std::ptr::null());
                if clamped > 0.0 {
                    let _ = svol.SetMute(false, std::ptr::null());
                }
            }
        }
        return;
    }
    set_system_volume(clamped);
}

/// Adjusts the active media app's volume by `delta` (e.g. `+0.05` or `-0.05`).
pub fn adjust_app_volume(raw_app_id: &str, source_app: &str, delta: f32) -> (f32, bool) {
    let (cur, _) = get_app_volume(raw_app_id, source_app);
    let next = (cur + delta).clamp(0.0, 1.0);
    set_app_volume(raw_app_id, source_app, next);
    (next, next <= 0.001)
}

/// Toggles mute for ONLY the active media app's WASAPI sessions.
pub fn toggle_app_mute(raw_app_id: &str, source_app: &str) -> bool {
    let sessions = find_app_audio_volumes(raw_app_id, source_app);
    if !sessions.is_empty() {
        unsafe {
            let cur = sessions[0].GetMute().map(|b| b.as_bool()).unwrap_or(false);
            let next = !cur;
            for svol in &sessions {
                let _ = svol.SetMute(next, std::ptr::null());
            }
            return next;
        }
    }
    toggle_system_mute()
}

/// Returns `(volume_0_to_1, is_muted)` for the default Windows audio output endpoint.
pub fn get_system_volume() -> (f32, bool) {
    with_endpoint_volume(|vol| unsafe {
        let level = vol.GetMasterVolumeLevelScalar().unwrap_or(0.5);
        let muted = vol.GetMute().map(|b| b.as_bool()).unwrap_or(false);
        Ok((level.clamp(0.0, 1.0), muted))
    })
    .unwrap_or((0.5, false))
}

/// Sets the Windows master output volume (`0.0..=1.0`) and unmutes if setting > 0.
pub fn set_system_volume(level: f32) {
    let clamped = level.clamp(0.0, 1.0);
    let _ = with_endpoint_volume(|vol| unsafe {
        vol.SetMasterVolumeLevelScalar(clamped, std::ptr::null())?;
        if clamped > 0.0 {
            let _ = vol.SetMute(false, std::ptr::null());
        }
        Ok(())
    });
}

/// Adjusts the Windows master output volume by `delta` (e.g. `+0.05` or `-0.05`).
pub fn adjust_system_volume(delta: f32) -> (f32, bool) {
    let (cur, _) = get_system_volume();
    let next = (cur + delta).clamp(0.0, 1.0);
    set_system_volume(next);
    (next, next <= 0.001)
}

/// Toggles mute on the default Windows audio output endpoint. Returns the new mute state.
pub fn toggle_system_mute() -> bool {
    with_endpoint_volume(|vol| unsafe {
        let cur = vol.GetMute().map(|b| b.as_bool()).unwrap_or(false);
        let next = !cur;
        vol.SetMute(next, std::ptr::null())?;
        Ok(next)
    })
    .unwrap_or(false)
}
