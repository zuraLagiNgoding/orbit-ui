//! Live AI Agent Monitor Shared Service.
//!
//! Provides a unified, lightweight, event-driven background service that:
//! - Listens on local HTTP port 28842 (`/api/agent-event`) for lifecycle events.
//! - Integrates with Claude Code, OpenAI Codex CLI, Gemini CLI, Aider, and custom tools.
//! - Normalizes incoming events into a shared `AgentSession` model.
//! - Dispatches native Windows notifications when an agent requires human attention/approval.
//! - Provides an `Open Session` action to activate the terminal window or working directory.
//! - Manages safe, non-destructive Claude Code hook installation & removal.

use std::collections::{HashMap, HashSet, VecDeque};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::log;

pub const DEFAULT_AI_MONITOR_PORT: u16 = 28842;

// ---------------------------------------------------------------------------
// 1. Normalized Status & Session Models
// ---------------------------------------------------------------------------

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum AgentStatus {
    Working,
    Thinking,
    NeedsInput,
    Idle,
    Error,
    Completed,
    Unknown,
}

impl AgentStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Working => "Working",
            Self::Thinking => "Thinking",
            Self::NeedsInput => "Needs Input",
            Self::Idle => "Idle",
            Self::Error => "Error",
            Self::Completed => "Completed",
            Self::Unknown => "Unknown",
        }
    }

    pub fn from_str(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "working" | "executing" | "running" | "tool_use" => Self::Working,
            "thinking" | "processing" | "generating" | "model" | "reviewing" => Self::Thinking,
            "needs input" | "needs_input" | "waiting_approval" | "permission" | "prompt" => {
                Self::NeedsInput
            }
            "idle" | "waiting" | "ready" => Self::Idle,
            "error" | "failed" | "crashed" => Self::Error,
            "completed" | "done" | "finished" | "stopped" => Self::Completed,
            _ => Self::Unknown,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AgentSession {
    pub id: String,
    pub provider_id: String,
    pub provider_name: String,
    pub project_name: String,
    pub working_dir: String,
    pub status: AgentStatus,
    pub activity: String,
    pub start_time: u64,
    pub last_update: u64,
    pub needs_attention: bool,
    pub attention_reason: String,
    pub pid: Option<u32>,
    pub transcript_path: Option<String>,
    /// Process chain (nearest first) that delivered the latest hook event:
    /// the hook helper, the agent, its shell and the terminal / IDE above it.
    /// Used to bring the hosting window to the front.
    #[serde(default)]
    pub origin_pids: Vec<u32>,
    #[serde(skip)]
    pub completed_at: Option<Instant>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ProviderConfig {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    pub hook_installed: bool,
    pub status_summary: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct AiPendingPrompt {
    pub id: String,
    pub session_id: String,
    pub provider_id: String,
    pub provider_name: String,
    pub project_name: String,
    /// `"question"` | `"approval"` | `"input"`
    pub kind: String,
    pub title: String,
    pub prompt_text: String,
    pub options: Vec<String>,
    pub is_test: bool,
    pub created_at: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum AiNotificationKind {
    Attention,
    Error,
    Completed,
    Activity,
}

impl AiNotificationKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Attention => "attention",
            Self::Error => "error",
            Self::Completed => "completed",
            Self::Activity => "activity",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AiNotchNotification {
    pub id: String,
    pub kind: AiNotificationKind,
    pub session_id: String,
    pub provider_id: String,
    pub provider_name: String,
    pub project_name: String,
    pub title: String,
    pub message: String,
    pub prompt_id: Option<String>,
    pub created_at: u64,
}

// ---------------------------------------------------------------------------
// 2. Shared Monitoring Service State
// ---------------------------------------------------------------------------

pub struct AiMonitorService {
    pub sessions: HashMap<String, AgentSession>,
    pub notified_requests: HashSet<String>,
    pub disabled_providers: HashSet<String>,
    pub pending_prompts: Vec<AiPendingPrompt>,
    pub prompt_responses: Vec<(String, String, u64)>,
    pub pending_notifications: VecDeque<AiNotchNotification>,
    pub next_notif_id: u64,
    pub port: u16,
    pub dirty: bool,
}

static SERVICE: OnceLock<Arc<Mutex<AiMonitorService>>> = OnceLock::new();
static DIRTY_FLAG: AtomicBool = AtomicBool::new(false);
static SHUTDOWN_FLAG: AtomicBool = AtomicBool::new(false);
static LISTENER_STOPPED: AtomicBool = AtomicBool::new(false);
static NOTCH_ENABLED: AtomicBool = AtomicBool::new(false);

pub fn set_notch_enabled(enabled: bool) {
    NOTCH_ENABLED.store(enabled, Ordering::SeqCst);
}

pub fn is_notch_enabled() -> bool {
    NOTCH_ENABLED.load(Ordering::SeqCst)
}

/// Maps legacy/alias provider IDs (`gemini`, `antigravity`) to the unified `agy` provider.
pub fn canonical_provider_id(raw: &str) -> String {
    let lower = raw.trim().to_ascii_lowercase();
    match lower.as_str() {
        "gemini" | "antigravity" => "agy".to_string(),
        _ => lower,
    }
}

pub fn get_service() -> Arc<Mutex<AiMonitorService>> {
    SERVICE
        .get_or_init(|| {
            Arc::new(Mutex::new(AiMonitorService {
                sessions: HashMap::new(),
                notified_requests: HashSet::new(),
                disabled_providers: HashSet::new(),
                pending_prompts: Vec::new(),
                prompt_responses: Vec::new(),
                pending_notifications: VecDeque::new(),
                next_notif_id: 1,
                port: DEFAULT_AI_MONITOR_PORT,
                dirty: true,
            }))
        })
        .clone()
}

pub fn check_and_clear_dirty() -> bool {
    DIRTY_FLAG.swap(false, Ordering::Relaxed)
}

pub fn mark_dirty() {
    DIRTY_FLAG.store(true, Ordering::Relaxed);
}

pub fn sync_disabled_providers(disabled: &[String]) {
    let svc = get_service();
    let mut guard = svc.lock().unwrap();
    guard.disabled_providers.clear();
    for d in disabled {
        guard.disabled_providers.insert(canonical_provider_id(d));
    }
    let disabled_set = guard.disabled_providers.clone();
    // Remove any active sessions and prompts that belong to currently disabled providers
    guard.sessions.retain(|_, s| {
        !disabled_set.contains(&canonical_provider_id(&s.provider_id))
    });
    guard.pending_prompts.retain(|p| {
        p.is_test || !disabled_set.contains(&canonical_provider_id(&p.provider_id))
    });
    guard.dirty = true;
    mark_dirty();
}

pub fn set_provider_enabled(provider_id: &str, enabled: bool) {
    let pid = canonical_provider_id(provider_id);
    let svc = get_service();
    let mut guard = svc.lock().unwrap();
    if enabled {
        guard.disabled_providers.remove(&pid);
    } else {
        guard.disabled_providers.insert(pid.clone());
        guard.sessions.retain(|_, s| canonical_provider_id(&s.provider_id) != pid);
        guard.pending_prompts.retain(|p| p.is_test || canonical_provider_id(&p.provider_id) != pid);
    }
    guard.dirty = true;
    mark_dirty();
}

#[allow(dead_code)]
pub fn is_provider_enabled(provider_id: &str) -> bool {
    let svc = get_service();
    let guard = svc.lock().unwrap();
    !guard.disabled_providers.contains(&canonical_provider_id(provider_id))
}

pub fn dismiss_session(session_id: &str) {
    let svc = get_service();
    let mut guard = svc.lock().unwrap();
    guard.sessions.remove(session_id);
    guard.notified_requests.retain(|k| !k.starts_with(&format!("{}:", session_id)));
    guard.pending_prompts.retain(|p| p.session_id != session_id);
    guard.dirty = true;
    mark_dirty();
}

pub fn get_pending_prompts() -> Vec<AiPendingPrompt> {
    let svc = get_service();
    let guard = svc.lock().unwrap();
    guard.pending_prompts.clone()
}

pub fn dismiss_pending_prompt(id: &str) {
    let svc = get_service();
    let mut guard = svc.lock().unwrap();
    let mut removed_sid: Option<String> = None;
    guard.pending_prompts.retain(|p| {
        if p.id == id {
            removed_sid = Some(p.session_id.clone());
            false
        } else {
            true
        }
    });
    if let Some(sid) = removed_sid {
        if !guard.pending_prompts.iter().any(|p| p.session_id == sid) {
            if let Some(sess) = guard.sessions.get_mut(&sid) {
                sess.needs_attention = false;
                if sid.starts_with("test-") {
                    guard.sessions.remove(&sid);
                }
            }
        }
        guard.dirty = true;
        mark_dirty();
    }
}

pub fn clear_pending_prompts() {
    let svc = get_service();
    let mut guard = svc.lock().unwrap();
    if !guard.pending_prompts.is_empty() {
        let sids: HashSet<String> = guard.pending_prompts.iter().map(|p| p.session_id.clone()).collect();
        guard.pending_prompts.clear();
        for sid in sids {
            if sid.starts_with("test-") {
                guard.sessions.remove(&sid);
            } else if let Some(s) = guard.sessions.get_mut(&sid) {
                s.needs_attention = false;
            }
        }
        guard.dirty = true;
        mark_dirty();
    }
}

/// Sends a user reply from the Notch back to the originating AI session.
/// For test prompts (`is_test == true`), records the response and emits an
/// isolated confirmation toast without affecting any real AI session or window.
pub fn respond_to_prompt(prompt_id: &str, response_text: &str) -> bool {
    let reply = response_text.trim().to_string();
    if reply.is_empty() {
        return false;
    }

    let (prompt, target_chain, target_project, target_provider) = {
        let svc = get_service();
        let mut guard = svc.lock().unwrap();
        let Some(pos) = guard.pending_prompts.iter().position(|p| p.id == prompt_id) else {
            return false;
        };
        let prompt = guard.pending_prompts.remove(pos);
        let now = now_epoch_secs();
        guard.prompt_responses.push((prompt.id.clone(), reply.clone(), now));
        if guard.prompt_responses.len() > 20 {
            let overflow = guard.prompt_responses.len() - 20;
            guard.prompt_responses.drain(0..overflow);
        }

        let still_has_prompt = guard.pending_prompts.iter().any(|p| p.session_id == prompt.session_id);
        let mut chain = Vec::new();
        let mut proj = prompt.project_name.clone();
        let mut pid = prompt.provider_id.clone();

        if prompt.is_test {
            if !still_has_prompt {
                guard.sessions.remove(&prompt.session_id);
            }
            push_notch_notification_locked(
                &mut guard,
                AiNotificationKind::Activity,
                &prompt.session_id,
                &prompt.provider_id,
                &prompt.provider_name,
                &prompt.project_name,
                "Test reply delivered".to_string(),
                format!("Sent \"{}\" (isolated test)", sanitize_single_line(&reply)),
                None,
            );
        } else {
            if let Some(sess) = guard.sessions.get_mut(&prompt.session_id) {
                chain = session_focus_chain(sess);
                if !sess.project_name.is_empty() {
                    proj = sess.project_name.clone();
                }
                pid = sess.provider_id.clone();
                if !still_has_prompt {
                    sess.needs_attention = false;
                    sess.attention_reason.clear();
                    sess.status = AgentStatus::Thinking;
                    sess.activity = format!("Reply sent: {}", sanitize_single_line(&reply));
                    sess.last_update = now;
                }
            }
            guard.notified_requests.retain(|k| !k.starts_with(&format!("{}:", prompt.session_id)));
        }

        guard.dirty = true;
        (prompt, chain, proj, pid)
    };

    mark_dirty();

    if prompt.is_test {
        log!("ai_monitor: test prompt '{}' answered with '{}'", prompt.id, reply);
        return true;
    }

    log!("ai_monitor: delivering Notch reply to session '{}' ({})", prompt.session_id, reply);
    std::thread::spawn(move || {
        let mut focused = crate::focus::focus_process_chain(&target_chain, &target_project);
        if !focused && (target_provider == "agy" || target_provider == "gemini") {
            focused = focus_window_by_title_keyword("antigravity");
        }
        if focused {
            crate::focus::send_text_and_enter(&reply);
        } else {
            log!("ai_monitor: could not focus window for session '{}' to deliver reply", prompt.session_id);
        }
    });

    true
}

pub fn take_pending_notifications() -> Vec<AiNotchNotification> {
    let svc = get_service();
    let mut guard = svc.lock().unwrap();
    guard.pending_notifications.drain(..).collect()
}

#[allow(clippy::too_many_arguments)]
fn push_notch_notification_locked(
    guard: &mut AiMonitorService,
    kind: AiNotificationKind,
    session_id: &str,
    provider_id: &str,
    provider_name: &str,
    project_name: &str,
    title: String,
    message: String,
    prompt_id: Option<String>,
) {
    let id = format!("notif-{}", guard.next_notif_id);
    guard.next_notif_id = guard.next_notif_id.saturating_add(1);
    guard.pending_notifications.push_back(AiNotchNotification {
        id,
        kind,
        session_id: session_id.to_string(),
        provider_id: provider_id.to_string(),
        provider_name: provider_name.to_string(),
        project_name: project_name.to_string(),
        title,
        message,
        prompt_id,
        created_at: now_epoch_secs(),
    });
    while guard.pending_notifications.len() > 24 {
        guard.pending_notifications.pop_front();
    }
}

#[allow(clippy::too_many_arguments)]
fn upsert_pending_prompt_locked(
    guard: &mut AiMonitorService,
    session_id: &str,
    provider_id: &str,
    provider_name: &str,
    project_name: &str,
    kind: &str,
    title: &str,
    prompt_text: &str,
    options: Vec<String>,
    is_test: bool,
) -> String {
    let text_clean = sanitize_prompt_text(prompt_text, 900);
    let title_clean = sanitize_single_line(title);
    let opts_clean: Vec<String> = options
        .into_iter()
        .map(|o| sanitize_single_line(&o))
        .filter(|o| !o.is_empty())
        .take(3)
        .collect();

    if let Some(existing) = guard
        .pending_prompts
        .iter_mut()
        .find(|p| p.session_id == session_id && p.prompt_text == text_clean && p.kind == kind)
    {
        existing.title = if title_clean.is_empty() { existing.title.clone() } else { title_clean };
        if !opts_clean.is_empty() {
            existing.options = opts_clean;
        }
        return existing.id.clone();
    }

    let id = format!("prompt-{}-{}", now_epoch_secs(), guard.next_notif_id);
    guard.next_notif_id = guard.next_notif_id.saturating_add(1);
    guard.pending_prompts.insert(
        0,
        AiPendingPrompt {
            id: id.clone(),
            session_id: session_id.to_string(),
            provider_id: provider_id.to_string(),
            provider_name: provider_name.to_string(),
            project_name: project_name.to_string(),
            kind: kind.to_string(),
            title: if title_clean.is_empty() {
                format!("{provider_name} needs input")
            } else {
                title_clean
            },
            prompt_text: if text_clean.is_empty() {
                "Waiting for your response to continue.".to_string()
            } else {
                text_clean
            },
            options: opts_clean,
            is_test,
            created_at: now_epoch_secs(),
        },
    );
    guard.pending_prompts.truncate(8);
    guard.dirty = true;
    id
}

fn remove_prompts_for_session_locked(guard: &mut AiMonitorService, session_id: &str) -> bool {
    let before = guard.pending_prompts.len();
    guard
        .pending_prompts
        .retain(|p| p.is_test || p.session_id != session_id);
    guard.pending_prompts.len() != before
}

fn sanitize_prompt_text(raw: &str, max_chars: usize) -> String {
    let normalized = raw.replace("\r\n", "\n").replace('\r', "\n");
    let trimmed = normalized.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let mut out = String::new();
    let mut prev_blank = false;
    for line in trimmed.lines() {
        let l = line.trim_end();
        if l.trim().is_empty() {
            if !out.is_empty() && !prev_blank {
                out.push('\n');
                prev_blank = true;
            }
        } else {
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str(l);
            prev_blank = false;
        }
    }
    if out.chars().count() > max_chars {
        let truncated: String = out.chars().take(max_chars.saturating_sub(1)).collect();
        format!("{}…", truncated.trim_end())
    } else {
        out
    }
}

// ---------------------------------------------------------------------------
// 3. Service Initialization & Background HTTP Listener
// ---------------------------------------------------------------------------

pub fn init_service() {
    let service = get_service();
    register_focus_protocol();
    ensure_agy_statusline_if_available();

    // Check hook status on startup
    {
        let mut svc = service.lock().unwrap();
        svc.dirty = true;
    }
    mark_dirty();

    // Spawn HTTP listener thread
    std::thread::spawn(move || {
        start_listener_loop();
    });

    // Spawn periodic maintenance thread (prunes completed sessions)
    std::thread::spawn(move || {
        start_maintenance_loop();
    });

    // Antigravity (`agy`) quota is delivered by its statusLine bridge (installed
    // above) whenever agy runs. Orbit intentionally does not spawn `agy` in the
    // background: each invocation boots the full CLI, spawns sidecar tabs and
    // writes log files, which is too costly just to read limit info.
}

#[cfg(not(test))]
fn ensure_agy_statusline_if_available() {
    let agy_dir = home_dir().map(|h| h.join(".gemini").join("antigravity-cli"));
    if agy_dir.map_or(false, |d| d.exists()) && !is_agy_statusline_installed() && !has_foreign_agy_statusline() {
        if let Err(e) = install_agy_statusline_only() {
            log!("ai_monitor: failed to auto-configure Antigravity statusLine: {e}");
        }
    }
}

#[cfg(test)]
fn ensure_agy_statusline_if_available() {}

/// Signals the HTTP listener loop to stop and waits briefly for the socket to close
/// so a restarted Orbit instance can immediately re-bind port 28842.
pub fn shutdown_service() {
    SHUTDOWN_FLAG.store(true, Ordering::SeqCst);
    let port = {
        let svc = get_service();
        let guard = svc.lock().unwrap();
        guard.port
    };
    let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
    let _ = TcpStream::connect_timeout(&addr, Duration::from_millis(100));

    let deadline = Instant::now() + Duration::from_millis(500);
    while !LISTENER_STOPPED.load(Ordering::SeqCst) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn start_listener_loop() {
    SHUTDOWN_FLAG.store(false, Ordering::SeqCst);
    LISTENER_STOPPED.store(false, Ordering::SeqCst);

    let mut chosen_port = DEFAULT_AI_MONITOR_PORT;
    let mut listener = None;

    // Retry the primary port briefly so tray restarts or transient TIME_WAIT
    // sockets don't immediately push Orbit onto fallback port 28843.
    for attempt in 0..25 {
        if SHUTDOWN_FLAG.load(Ordering::SeqCst) {
            LISTENER_STOPPED.store(true, Ordering::SeqCst);
            return;
        }
        match TcpListener::bind(("127.0.0.1", DEFAULT_AI_MONITOR_PORT)) {
            Ok(l) => {
                chosen_port = DEFAULT_AI_MONITOR_PORT;
                listener = Some(l);
                break;
            }
            Err(e) => {
                if attempt == 0 {
                    log!("ai_monitor: port {DEFAULT_AI_MONITOR_PORT} unavailable: {e}");
                }
                std::thread::sleep(Duration::from_millis(200));
            }
        }
    }

    if listener.is_none() {
        for p in (DEFAULT_AI_MONITOR_PORT + 1)..(DEFAULT_AI_MONITOR_PORT + 5) {
            match TcpListener::bind(("127.0.0.1", p)) {
                Ok(l) => {
                    chosen_port = p;
                    listener = Some(l);
                    break;
                }
                Err(e) => {
                    log!("ai_monitor: port {p} unavailable: {e}");
                }
            }
        }
    }

    let Some(listener) = listener else {
        log!("ai_monitor: failed to bind any local port for AI monitor");
        LISTENER_STOPPED.store(true, Ordering::SeqCst);
        return;
    };

    {
        let svc = get_service();
        let mut guard = svc.lock().unwrap();
        guard.port = chosen_port;
    }

    log!("ai_monitor: listening for agent events on http://127.0.0.1:{chosen_port}/api/agent-event");

    for stream in listener.incoming() {
        if SHUTDOWN_FLAG.load(Ordering::SeqCst) {
            break;
        }
        match stream {
            Ok(stream) => {
                handle_http_connection(stream);
            }
            Err(e) => {
                log!("ai_monitor: incoming connection error: {e}");
            }
        }
    }

    drop(listener);
    LISTENER_STOPPED.store(true, Ordering::SeqCst);
}

fn handle_http_connection(mut stream: TcpStream) {
    const MAX_REQUEST: usize = 256 * 1024;
    let _ = stream.set_read_timeout(Some(Duration::from_millis(1500)));
    let _ = stream.set_write_timeout(Some(Duration::from_millis(1500)));

    let mut buf = vec![0u8; 16 * 1024];
    let mut total_read = 0;
    let mut sent_continue = false;
    let mut is_chunked = false;
    loop {
        if total_read == buf.len() {
            if buf.len() >= MAX_REQUEST {
                break;
            }
            buf.resize((buf.len() * 2).min(MAX_REQUEST), 0);
        }
        match stream.read(&mut buf[total_read..]) {
            Ok(0) => break,
            Ok(n) => {
                total_read += n;
                // Check if we reached end of HTTP headers
                if let Some(pos) = find_subsequence(&buf[..total_read], b"\r\n\r\n") {
                    let header_str = String::from_utf8_lossy(&buf[..pos]);
                    let mut content_length = 0;
                    let mut wants_continue = false;
                    is_chunked = false;
                    for line in header_str.lines() {
                        let lower = line.to_ascii_lowercase();
                        if lower.starts_with("content-length:") {
                            if let Some(val) = line.split(':').nth(1) {
                                content_length = val.trim().parse::<usize>().unwrap_or(0);
                            }
                        } else if lower.starts_with("expect:") && lower.contains("100-continue") {
                            wants_continue = true;
                        } else if lower.starts_with("transfer-encoding:") && lower.contains("chunked") {
                            is_chunked = true;
                        }
                    }
                    if wants_continue && !sent_continue {
                        let _ = stream.write_all(b"HTTP/1.1 100 Continue\r\n\r\n");
                        let _ = stream.flush();
                        sent_continue = true;
                    }
                    let body_start = pos + 4;
                    if is_chunked {
                        if find_subsequence(&buf[body_start..total_read], b"0\r\n\r\n").is_some() {
                            break;
                        }
                    } else {
                        let body_read = total_read.saturating_sub(body_start);
                        if body_read >= content_length {
                            break;
                        }
                    }
                }
            }
            Err(_) => break,
        }
    }

    if total_read == 0 {
        return;
    }

    let data = &buf[..total_read];
    if data.starts_with(b"GET /api/sessions") {
        let svc = get_service();
        let guard = svc.lock().unwrap();
        let sessions: Vec<&AgentSession> = guard.sessions.values().collect();
        let json_body = serde_json::to_string(&sessions).unwrap_or_else(|_| "[]".to_string());
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{}",
            json_body.len(),
            json_body
        );
        let _ = stream.write_all(response.as_bytes());
        return;
    }

    let raw_body = if let Some(pos) = find_subsequence(data, b"\r\n\r\n") {
        &data[pos + 4..]
    } else {
        &[]
    };
    let decoded_chunked = if is_chunked {
        decode_chunked_body(raw_body)
    } else {
        None
    };
    let body: &[u8] = decoded_chunked.as_deref().unwrap_or(raw_body);

    // Claude Code & Antigravity (agy) statusline bridge: the response body is the status text.
    if data.starts_with(b"POST /api/statusline") {
        let request_target = std::str::from_utf8(data)
            .ok()
            .and_then(|s| s.lines().next())
            .and_then(|line| line.split_whitespace().nth(1))
            .unwrap_or("");
        let provider_hint = request_target
            .split_once('?')
            .and_then(|(_, q)| {
                q.split('&')
                    .filter_map(|pair| pair.split_once('='))
                    .find(|(k, _)| *k == "provider")
                    .map(|(_, v)| v.to_string())
            });
        let text = if body.is_empty() {
            String::new()
        } else {
            match serde_json::from_slice::<serde_json::Value>(body) {
                Ok(v) => process_statusline_with_hint(&v, provider_hint.as_deref()),
                Err(e) => {
                    log!("ai_monitor: failed to parse statusline JSON: {e}");
                    String::new()
                }
            }
        };
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/plain; charset=utf-8\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{}",
            text.len(),
            text
        );
        let _ = stream.write_all(response.as_bytes());
        return;
    }

    // Resolve the sender while it is still alive (it waits for our response):
    // its ancestors include the terminal / IDE window hosting the agent.
    let origin = match (stream.peer_addr(), stream.local_addr()) {
        (Ok(peer), Ok(local)) if peer.ip().is_loopback() => crate::focus::loopback_peer_pid(peer.port(), local.port())
            .map(crate::focus::ancestor_chain)
            .unwrap_or_default(),
        _ => Vec::new(),
    };

    // Antigravity CLI (`agy`) command hook endpoint: returns empty JSON `{}` so
    // protojson parsing in `agy` never rejects unknown fields or alters decisions.
    if data.starts_with(b"POST /api/agy-hook") {
        if !body.is_empty() {
            if let Ok(mut json_val) = serde_json::from_slice::<serde_json::Value>(body) {
                if let Some(obj) = json_val.as_object_mut() {
                    obj.entry("provider").or_insert_with(|| serde_json::json!("agy"));
                }
                process_incoming_event_with_origin(json_val, origin);
            }
        }
        let response = "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: 2\r\n\r\n{}";
        let _ = stream.write_all(response.as_bytes());
        return;
    }

    if !body.is_empty() {
        if let Ok(json_val) = serde_json::from_slice::<serde_json::Value>(body) {
            process_incoming_event_with_origin(json_val, origin);
        }
    }

    // Return clean HTTP 200 JSON
    let response = "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: 11\r\n\r\n{\"ok\":true}";
    let _ = stream.write_all(response.as_bytes());
}

fn find_subsequence(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

fn decode_chunked_body(raw: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let mut idx = 0usize;
    while idx < raw.len() {
        let line_rel = find_subsequence(&raw[idx..], b"\r\n")?;
        let size_line = std::str::from_utf8(&raw[idx..idx + line_rel]).ok()?;
        let hex_part = size_line.split(';').next()?.trim();
        let chunk_len = usize::from_str_radix(hex_part, 16).ok()?;
        idx += line_rel + 2;
        if chunk_len == 0 {
            return Some(out);
        }
        let end = idx.checked_add(chunk_len)?;
        if end + 2 > raw.len() || &raw[end..end + 2] != b"\r\n" {
            return None;
        }
        out.extend_from_slice(&raw[idx..end]);
        idx = end + 2;
    }
    None
}

fn start_maintenance_loop() {
    loop {
        let mut changed = false;
        {
            let svc = get_service();
            let mut guard = svc.lock().unwrap();
            let now = Instant::now();

            // Retain active sessions or sessions completed within the last 5 seconds
            guard.sessions.retain(|_, s| {
                if let Some(comp_time) = s.completed_at {
                    if now.duration_since(comp_time) > Duration::from_secs(5) {
                        changed = true;
                        return false;
                    }
                }
                true
            });

            // Poll live Antigravity Desktop/IDE & CLI sessions if unified Antigravity (`agy`) provider is enabled
            if !guard.disabled_providers.contains("agy") {
                if let Some((session, prompt_opt, usage_opt)) = scan_antigravity_session_with_prompt() {
                    if let Some((model, ctx_pct, ts)) = usage_opt {
                        update_agy_transcript_usage(&model, ctx_pct, &session.project_name, ts);
                    }
                    let sid = session.id.clone();
                    if apply_scanned_antigravity_locked(&mut guard, session, &sid, true, prompt_opt) {
                        changed = true;
                    }
                } else {
                    let to_remove: Vec<String> = guard
                        .sessions
                        .iter()
                        .filter(|(k, s)| {
                            canonical_provider_id(&s.provider_id) == "agy"
                                && k.starts_with("antigravity-")
                        })
                        .map(|(k, _)| k.clone())
                        .collect();
                    for k in to_remove {
                        guard.sessions.remove(&k);
                        remove_prompts_for_session_locked(&mut guard, &k);
                        changed = true;
                    }
                }

                let now_s = now_epoch_secs();
                if let Some((session, prompt_opt, usage_opt)) = scan_agy_session_with_prompt() {
                    if let Some((model, ctx_pct, ts)) = usage_opt {
                        update_agy_transcript_usage(&model, ctx_pct, &session.project_name, ts);
                    }
                    let sid = session.id.clone();
                    let conv_id = sid.strip_prefix("agy-").unwrap_or(&sid).to_string();
                    let has_fresh_hook = guard.sessions.get(&conv_id).map_or(false, |s| {
                        canonical_provider_id(&s.provider_id) == "agy" && now_s.saturating_sub(s.last_update) <= 15
                    });
                    if has_fresh_hook {
                        if guard.sessions.remove(&sid).is_some() {
                            changed = true;
                        }
                    }
                    let target_sid = if has_fresh_hook { conv_id } else { sid };
                    if apply_scanned_antigravity_locked(
                        &mut guard,
                        session,
                        &target_sid,
                        !has_fresh_hook,
                        prompt_opt,
                    ) {
                        changed = true;
                    }
                } else {
                    let to_remove: Vec<String> = guard
                        .sessions
                        .iter()
                        .filter(|(k, s)| canonical_provider_id(&s.provider_id) == "agy" && k.starts_with("agy-"))
                        .map(|(k, _)| k.clone())
                        .collect();
                    for k in to_remove {
                        guard.sessions.remove(&k);
                        remove_prompts_for_session_locked(&mut guard, &k);
                        changed = true;
                    }
                }
            }
        }
        if changed {
            mark_dirty();
        }
        std::thread::sleep(Duration::from_secs(2));
    }
}

fn apply_scanned_antigravity_locked(
    guard: &mut AiMonitorService,
    session: AgentSession,
    target_sid: &str,
    update_session: bool,
    prompt_opt: Option<ScannedPrompt>,
) -> bool {
    let mut changed = false;
    let should_update = if update_session {
        match guard.sessions.get(target_sid) {
            Some(prev) => {
                prev.status != session.status
                    || prev.activity != session.activity
                    || prev.needs_attention != session.needs_attention
                    || prev.attention_reason != session.attention_reason
            }
            None => true,
        }
    } else {
        false
    };

    if session.needs_attention {
        let prompt_id = prompt_opt.as_ref().map(|p| {
            upsert_pending_prompt_locked(
                guard,
                target_sid,
                &session.provider_id,
                &session.provider_name,
                &session.project_name,
                &p.kind,
                &p.title,
                &p.prompt_text,
                p.options.clone(),
                false,
            )
        });
        if prompt_id.is_some() {
            changed = true;
        }
        if should_update {
            let key = format!("{}:{}", target_sid, session.attention_reason);
            if !guard.notified_requests.contains(&key) {
                guard.notified_requests.insert(key);
                let title = prompt_opt
                    .as_ref()
                    .map(|p| p.title.clone())
                    .unwrap_or_else(|| format!("{} needs input", session.provider_name));
                push_notch_notification_locked(
                    guard,
                    AiNotificationKind::Attention,
                    target_sid,
                    &session.provider_id,
                    &session.provider_name,
                    &session.project_name,
                    title,
                    session.attention_reason.clone(),
                    prompt_id,
                );
            }
        }
    } else {
        guard
            .notified_requests
            .retain(|k| !k.starts_with(&format!("{target_sid}:")));
        if remove_prompts_for_session_locked(guard, target_sid) {
            changed = true;
        }
    }

    if should_update {
        changed = true;
        guard.sessions.insert(target_sid.to_string(), session);
    }
    changed
}

// ---------------------------------------------------------------------------
// 3b. Native Antigravity / Gemini Transcript Scanner
// ---------------------------------------------------------------------------

fn home_dir() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
}

fn read_tail_text(path: &Path, max_bytes: u64) -> Option<String> {
    use std::io::{Read, Seek, SeekFrom};
    let mut file = std::fs::OpenOptions::new().read(true).open(path).ok()?;
    let meta = file.metadata().ok()?;
    let len = meta.len();
    if len == 0 {
        return None;
    }
    let chunk_size = len.min(max_bytes) as usize;
    file.seek(SeekFrom::End(-(chunk_size as i64))).ok()?;
    let mut buf = vec![0u8; chunk_size];
    file.read_exact(&mut buf).ok()?;
    Some(String::from_utf8_lossy(&buf).to_string())
}

fn read_tail_json_chunk(path: &Path) -> Option<(String, String)> {
    let text = read_tail_text(path, 32768)?;
    let mut found_last = None;
    for line in text.lines().rev() {
        let trimmed = line.trim();
        if !trimmed.is_empty() && trimmed.starts_with('{') && trimmed.ends_with('}') {
            found_last = Some(trimmed.to_string());
            break;
        }
    }
    found_last.map(|last| (text, last))
}

struct ScannedPrompt {
    kind: String,
    title: String,
    prompt_text: String,
    options: Vec<String>,
}

fn format_agy_model_display(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.contains(' ') {
        return trimmed.to_string();
    }
    let mut parts: Vec<&str> = trimmed.split('-').filter(|p| !p.is_empty()).collect();
    if parts.is_empty() {
        return trimmed.to_string();
    }
    let effort = parts
        .last()
        .copied()
        .filter(|last| {
            matches!(
                last.to_ascii_lowercase().as_str(),
                "low" | "medium" | "high" | "xhigh" | "max" | "minimal"
            )
        })
        .map(|s| {
            parts.pop();
            let mut ch = s.chars();
            match ch.next() {
                Some(first) => format!("{}{}", first.to_ascii_uppercase(), ch.as_str().to_ascii_lowercase()),
                None => String::new(),
            }
        });

    let mut out = Vec::new();
    let mut i = 0;
    while i < parts.len() {
        let cur = parts[i];
        if i + 1 < parts.len()
            && cur.len() == 1
            && parts[i + 1].len() == 1
            && cur.bytes().all(|b| b.is_ascii_digit())
            && parts[i + 1].bytes().all(|b| b.is_ascii_digit())
        {
            out.push(format!("{cur}.{}", parts[i + 1]));
            i += 2;
            continue;
        }
        let mut ch = cur.chars();
        if let Some(first) = ch.next() {
            if first.is_ascii_alphabetic() {
                out.push(format!("{}{}", first.to_ascii_uppercase(), ch.as_str()));
            } else {
                out.push(cur.to_string());
            }
        }
        i += 1;
    }

    let mut formatted = out.join(" ");
    if let Some(eff) = effort {
        if !eff.is_empty() {
            if formatted.is_empty() {
                formatted = eff;
            } else {
                formatted.push_str(&format!(" ({eff})"));
            }
        }
    }
    formatted
}

fn extract_antigravity_transcript_usage(path: &Path) -> Option<(String, f32, u64)> {
    let text = read_tail_text(path, 262_144)?;
    for line in text.lines().rev() {
        let trimmed = line.trim();
        if !trimmed.starts_with('{') || !trimmed.ends_with('}') {
            continue;
        }
        let Ok(val) = serde_json::from_str::<serde_json::Value>(trimmed) else {
            continue;
        };
        let step_type = val.get("type").and_then(|t| t.as_str()).unwrap_or("");
        if step_type != "PLANNER_RESPONSE" {
            continue;
        }
        let input_tokens = val.get("input_tokens").and_then(|v| v.as_u64()).unwrap_or(0);
        let cache_read_tokens = val.get("cache_read_tokens").and_then(|v| v.as_u64()).unwrap_or(0);
        let output_tokens = val.get("output_tokens").and_then(|v| v.as_u64()).unwrap_or(0);
        let total_tokens = input_tokens + cache_read_tokens + output_tokens;
        if total_tokens == 0 {
            continue;
        }
        let raw_model = val.get("model").and_then(|v| v.as_str()).unwrap_or("");
        let model_name = if raw_model.is_empty() {
            "Antigravity".to_string()
        } else {
            format_agy_model_display(raw_model)
        };
        let window = if raw_model.to_ascii_lowercase().contains("claude") {
            200_000.0
        } else {
            1_048_576.0
        };
        let ctx_pct = ((total_tokens as f64 / window) * 100.0).clamp(0.0, 100.0) as f32;
        let ts = val
            .get("created_at")
            .and_then(parse_epoch)
            .unwrap_or_else(now_epoch_secs);
        return Some((model_name, ctx_pct, ts));
    }
    None
}

fn update_agy_transcript_usage(model_name: &str, context_pct: f32, project_name: &str, updated_at: u64) {
    let now = now_epoch_secs();
    let Ok(mut guard) = usage_state().lock() else {
        return;
    };
    let prev = guard.0.get("agy").cloned();
    let should_apply = match &prev {
        None => true,
        Some(p) => updated_at >= p.updated_at || p.context_percent.is_none(),
    };
    if !should_apply {
        return;
    }

    let mut snap = prev.clone().unwrap_or_else(|| UsageSnapshot {
        provider_id: "agy".to_string(),
        provider_name: "Antigravity".to_string(),
        ..Default::default()
    });
    snap.provider_id = "agy".to_string();
    snap.provider_name = "Antigravity".to_string();
    snap.context_percent = Some(context_pct.clamp(0.0, 100.0));
    if !model_name.trim().is_empty() {
        snap.model_name = model_name.trim().to_string();
    }
    if !project_name.trim().is_empty() {
        snap.project_name = project_name.trim().to_string();
    }
    snap.updated_at = updated_at.max(prev.as_ref().map_or(0, |p| p.updated_at));

    let changed = prev.as_ref().map_or(true, |p| {
        p.context_percent != snap.context_percent
            || p.model_name != snap.model_name
            || p.project_name != snap.project_name
            || p.updated_at != snap.updated_at
    });
    let last_write = guard.1;
    guard.0.insert("agy".to_string(), snap);
    let write = changed || now.saturating_sub(last_write) >= 60;
    if write {
        guard.1 = now;
    }
    let snapshot_json = if write {
        serde_json::to_string(&guard.0).ok()
    } else {
        None
    };
    drop(guard);

    if let (Some(path), Some(json)) = (usage_store_path(), snapshot_json) {
        let _ = std::fs::write(path, json);
    }
    if changed {
        mark_dirty();
    }
}

fn scan_antigravity_session_with_prompt() -> Option<(AgentSession, Option<ScannedPrompt>, Option<(String, f32, u64)>)> {
    let gemini_dir = home_dir()?.join(".gemini").join("antigravity");
    scan_antigravity_dir_with_prompt(&gemini_dir, "antigravity", "agy", "Antigravity")
}

fn scan_agy_session_with_prompt() -> Option<(AgentSession, Option<ScannedPrompt>, Option<(String, f32, u64)>)> {
    let agy_dir = home_dir()?.join(".gemini").join("antigravity-cli");
    scan_antigravity_dir_with_prompt(&agy_dir, "agy", "agy", "Antigravity")
}

fn scan_antigravity_dir_with_prompt(
    gemini_dir: &Path,
    id_prefix: &str,
    provider_id: &str,
    provider_name: &str,
) -> Option<(AgentSession, Option<ScannedPrompt>, Option<(String, f32, u64)>)> {
    if !gemini_dir.exists() {
        return None;
    }

    let presence_dir = gemini_dir.join("presence");
    let brain_dir = gemini_dir.join("brain");

    let mut candidate_conv_id: Option<String> = None;
    let mut newest_time = SystemTime::UNIX_EPOCH;

    // 1. Check presence lock files first (indicates active sessions)
    if presence_dir.exists() {
        if let Ok(entries) = std::fs::read_dir(&presence_dir) {
            for entry in entries.flatten() {
                let p = entry.path();
                if p.extension().map(|e| e == "lock").unwrap_or(false) {
                    if let Some(stem) = p.file_stem().and_then(|s| s.to_str()) {
                        let transcript = brain_dir
                            .join(stem)
                            .join(".system_generated")
                            .join("logs")
                            .join("transcript.jsonl");
                        if let Ok(meta) = std::fs::metadata(&transcript) {
                            if let Ok(mtime) = meta.modified() {
                                if mtime > newest_time {
                                    newest_time = mtime;
                                    candidate_conv_id = Some(stem.to_string());
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    // 2. If no presence lock found, check most recently modified transcript in brain/
    if candidate_conv_id.is_none() && brain_dir.exists() {
        if let Ok(entries) = std::fs::read_dir(&brain_dir) {
            for entry in entries.flatten() {
                let p = entry.path();
                if p.is_dir() {
                    let transcript = p
                        .join(".system_generated")
                        .join("logs")
                        .join("transcript.jsonl");
                    if let Ok(meta) = std::fs::metadata(&transcript) {
                        if let Ok(mtime) = meta.modified() {
                            if mtime > newest_time {
                                newest_time = mtime;
                                if let Some(name) = p.file_name().and_then(|f| f.to_str()) {
                                    candidate_conv_id = Some(name.to_string());
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    let conv_id = candidate_conv_id?;
    let transcript_path = brain_dir
        .join(&conv_id)
        .join(".system_generated")
        .join("logs")
        .join("transcript.jsonl");
    if !transcript_path.exists() {
        return None;
    }

    // Verify modified within last 45 minutes
    if let Ok(meta) = std::fs::metadata(&transcript_path) {
        if let Ok(mtime) = meta.modified() {
            if let Ok(elapsed) = SystemTime::now().duration_since(mtime) {
                if elapsed > Duration::from_secs(45 * 60) {
                    return None;
                }
            }
        }
    }

    // Read the tail chunk and last valid JSON line
    let (chunk_text, last_line) = read_tail_json_chunk(&transcript_path)?;
    let val: serde_json::Value = serde_json::from_str(&last_line).ok()?;

    let step_type = val.get("type").and_then(|t| t.as_str()).unwrap_or("");
    let source = val.get("source").and_then(|s| s.as_str()).unwrap_or("");

    let mut status = AgentStatus::Working;
    let mut activity = String::new();
    let mut needs_attention = false;
    let mut attention_reason = String::new();
    let mut working_dir = String::new();
    let mut project_name = String::new();
    let mut prompt_opt: Option<ScannedPrompt> = None;

    if step_type == "USER_INPUT" || source == "USER_EXPLICIT" {
        status = AgentStatus::Thinking;
        activity = "Processing user prompt...".to_string();
    } else if let Some(tc_arr) = val.get("tool_calls").and_then(|t| t.as_array()) {
        if !tc_arr.is_empty() {
            let first = &tc_arr[0];
            let tool_name = first.get("name").and_then(|n| n.as_str()).unwrap_or("tool");
            let args = first.get("args");
            let summary = args
                .and_then(|a| a.get("toolSummary"))
                .and_then(|s| s.as_str())
                .unwrap_or("");

            // Try extracting workspace path from args if available
            if let Some(p) = args.and_then(|a| a.get("Path")).and_then(|s| s.as_str()) {
                let clean_p = p.trim_matches('"');
                if let Some(idx) = clean_p.find("/src/").or_else(|| clean_p.find("\\src\\")) {
                    working_dir = clean_p[..idx].to_string();
                } else if let Some(parent) = Path::new(clean_p).parent() {
                    working_dir = parent.to_string_lossy().to_string();
                }
            }

            if tool_name == "ask_question" {
                status = AgentStatus::NeedsInput;
                needs_attention = true;
                let mut q_text = String::from("Clarification or decision required");
                let mut q_opts: Vec<String> = Vec::new();
                if let Some(first_q) = args
                    .and_then(|a| a.get("questions"))
                    .and_then(|q| q.as_array())
                    .and_then(|arr| arr.first())
                {
                    if let Some(qs) = first_q.get("question").and_then(|v| v.as_str()) {
                        let trimmed = qs.trim();
                        if !trimmed.is_empty() {
                            q_text = trimmed.to_string();
                        }
                    }
                    if let Some(opts) = first_q.get("options").and_then(|v| v.as_array()) {
                        for opt in opts.iter().take(3) {
                            if let Some(s) = opt.as_str() {
                                let t = s.trim();
                                if !t.is_empty() {
                                    q_opts.push(t.to_string());
                                }
                            } else if let Some(s) = opt.get("label").and_then(|v| v.as_str()) {
                                let t = s.trim();
                                if !t.is_empty() {
                                    q_opts.push(t.to_string());
                                }
                            }
                        }
                    }
                }
                attention_reason = q_text.clone();
                activity = "Waiting for user clarification".to_string();
                prompt_opt = Some(ScannedPrompt {
                    kind: "question".to_string(),
                    title: format!("{provider_name} asks a question"),
                    prompt_text: q_text,
                    options: q_opts,
                });
            } else {
                status = AgentStatus::Working;
                if !summary.is_empty() {
                    let cleaned = summary.trim_matches('"');
                    activity = format!("{}: {}", tool_name, cleaned);
                } else {
                    activity = format!("Executing {}", tool_name);
                }
            }
        } else if step_type == "PLANNER_RESPONSE" {
            status = AgentStatus::Idle;
            activity = "Awaiting user instructions".to_string();
        }
    } else if step_type == "CHECKPOINT" {
        status = AgentStatus::Working;
        activity = "Compacting context...".to_string();
    } else if step_type == "PLANNER_RESPONSE" {
        status = AgentStatus::Idle;
        activity = "Ready for instructions".to_string();
    } else {
        status = AgentStatus::Working;
        activity = "Agent active".to_string();
    }

    // Extract workspace directory from tail text if missing or system32
    if working_dir.is_empty() || working_dir.to_ascii_lowercase().contains("system32") {
        for word in chunk_text.split(|c: char| c == '"' || c == '\'' || c == ' ') {
            let clean = word.replace("\\\\", "\\");
            let lower = clean.to_ascii_lowercase();
            let is_abs_win = lower.len() >= 3
                && lower.as_bytes()[0].is_ascii_alphabetic()
                && lower.as_bytes()[1] == b':'
                && (lower.as_bytes()[2] == b'\\' || lower.as_bytes()[2] == b'/');
            let is_abs_posix = clean.starts_with('/') && !clean.starts_with("//");
            if (is_abs_win || is_abs_posix)
                && !lower.contains("system32")
                && !lower.contains(".gemini")
                && !lower.contains("appdata")
            {
                if let Some(idx) = lower.find("\\src\\").or_else(|| lower.find("/src/")) {
                    working_dir = clean[..idx].to_string();
                    break;
                } else if let Some(parent) = Path::new(&clean).parent() {
                    let parent_str = parent.to_string_lossy().to_string();
                    if parent_str.len() > 10 {
                        working_dir = parent_str;
                        break;
                    }
                }
            }
        }
    }

    if working_dir.is_empty() || working_dir.to_ascii_lowercase().contains("system32") {
        if let Ok(current) = std::env::current_dir() {
            working_dir = current.to_string_lossy().to_string();
        }
    }

    if let Some(fname) = Path::new(&working_dir).file_name().and_then(|f| f.to_str()) {
        project_name = fname.to_string();
    }
    if project_name.is_empty() || project_name.to_ascii_lowercase().contains("system32") {
        project_name = "project-grid-desktop".to_string();
    }

    let now_secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);

    let sid = format!("{id_prefix}-{conv_id}");
    let usage_opt = extract_antigravity_transcript_usage(&transcript_path);

    let session = AgentSession {
        id: sid,
        provider_id: provider_id.to_string(),
        provider_name: provider_name.to_string(),
        project_name,
        working_dir,
        status,
        activity: sanitize_single_line(&activity),
        needs_attention,
        attention_reason: sanitize_single_line(&attention_reason),
        start_time: newest_time
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(now_secs),
        last_update: now_secs,
        completed_at: None,
        pid: None,
        transcript_path: Some(transcript_path.to_string_lossy().to_string()),
        origin_pids: Vec::new(),
    };
    Some((session, prompt_opt, usage_opt))
}

// ---------------------------------------------------------------------------
// 4. Ingest & Normalize Incoming Agent Events
// ---------------------------------------------------------------------------

pub fn sanitize_single_line(s: &str) -> String {
    let collapsed = s.replace("\r\n", " ").replace('\n', " ").replace('\r', " ").replace('\t', " ");
    let mut clean = String::with_capacity(collapsed.len());
    let mut prev_space = false;
    for c in collapsed.chars() {
        if c.is_whitespace() {
            if !prev_space {
                clean.push(' ');
                prev_space = true;
            }
        } else {
            clean.push(c);
            prev_space = false;
        }
    }
    clean.trim().to_string()
}

pub fn process_incoming_event(val: serde_json::Value) {
    process_incoming_event_with_origin(val, Vec::new());
}

/// Ingests an event; `origin` is the sender's process chain (may be empty).
/// Classifies a Claude Code `Notification` hook: `Some(true)` = the user must
/// answer a prompt, `Some(false)` = the session is just idle, `None` = purely
/// informational (leave the session state alone).
fn claude_notification_needs_attention(val: &serde_json::Value, msg: &str) -> Option<bool> {
    let ntype = val.get("notification_type").and_then(|v| v.as_str()).unwrap_or("");
    match ntype {
        "permission_prompt" | "worker_permission_prompt" | "elicitation_dialog" | "elicitation_url_dialog"
        | "agent_needs_input" => Some(true),
        "idle_prompt" | "agent_completed" => Some(false),
        "" => {
            // Older Claude Code versions send no type; fall back to the text.
            let lower = msg.to_ascii_lowercase();
            Some(!(lower.contains("waiting for your input") || lower.contains("is idle")))
        }
        _ => None,
    }
}

pub fn process_incoming_event_with_origin(val: serde_json::Value, origin: Vec<u32>) {
    let now_secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);

    // 1. Identify provider and extract raw fields
    let hook_event_name = val
        .get("hook_event_name")
        .or_else(|| val.get("hookEventName"))
        .or_else(|| val.get("event"))
        .and_then(|v| v.as_str())
        .unwrap_or("");

    let raw_provider = val
        .get("provider")
        .or_else(|| val.get("provider_id"))
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let raw_lower = raw_provider.trim().to_ascii_lowercase();
    let model_str = val
        .get("model")
        .or_else(|| val.get("modelName"))
        .and_then(|m| m.as_str())
        .unwrap_or("")
        .to_ascii_lowercase();

    let raw_session_id = val
        .get("session_id")
        .or_else(|| val.get("conversation_id"))
        .or_else(|| val.get("conversationId"))
        .or_else(|| val.get("id"))
        .and_then(|v| v.as_str());

    let transcript_path_str = val
        .get("transcript_path")
        .or_else(|| val.get("transcriptPath"))
        .and_then(|v| v.as_str())
        .unwrap_or("");

    let existing_provider = if let Some(sid) = raw_session_id {
        let svc = get_service();
        let guard = svc.lock().unwrap();
        guard.sessions.get(sid).map(|s| s.provider_id.clone())
    } else {
        None
    };

    // Detect Antigravity / Gemini (IDE, CLI `agy`, or Gemini CLI) as a single unified provider.
    let is_agy = raw_lower == "agy"
        || raw_lower.contains("antigravity")
        || raw_lower.contains("gemini")
        || model_str.contains("gemini")
        || existing_provider.as_deref() == Some("agy")
        || existing_provider.as_deref() == Some("gemini")
        || val.get("hookEventName").is_some()
        || val.get("conversationId").is_some()
        || val.get("toolCall").is_some()
        || val.get("gemini").is_some()
        || val.get("gemini_cli").is_some()
        || transcript_path_str.to_ascii_lowercase().contains("antigravity");

    let is_codex = raw_lower.contains("codex")
        || raw_lower.contains("openai")
        || model_str.contains("codex")
        || model_str.contains("gpt")
        || (raw_lower.is_empty() && existing_provider.as_deref() == Some("codex"));
    let is_aider = raw_lower.contains("aider")
        || val.get("aider").is_some()
        || (raw_lower.is_empty() && existing_provider.as_deref() == Some("aider"));
    let is_claude = raw_lower.contains("claude")
        || raw_lower.contains("anthropic")
        || model_str.contains("claude")
        || (raw_lower.is_empty() && existing_provider.as_deref() == Some("claude_code"))
        || (raw_lower.is_empty()
            && existing_provider.is_none()
            && (val.get("transcript_path").is_some()
                || val.get("tool_input").is_some()
                || hook_event_name == "PreToolUse"
                || hook_event_name == "PostToolUse"
                || hook_event_name == "UserPromptSubmit"));

    // Hermes Agent emits snake_case lifecycle events (pre_tool_call, on_session_start, ...)
    // and its outbound webhook payloads carry a `profile` + `delivery_id`. Either marker is
    // definitive, so Hermes never falls through to Claude Code (which also sends `tool_input`)
    // or the generic "custom" bucket.
    const HERMES_EVENTS: [&str; 13] = [
        "pre_tool_call", "post_tool_call", "pre_llm_call", "post_llm_call",
        "on_session_start", "on_session_end", "on_session_finalize", "on_session_reset",
        "subagent_start", "subagent_stop", "on_human_input_request", "pre_approval_request",
        "post_approval_response",
    ];
    let is_hermes = raw_lower.contains("hermes")
        || val.get("delivery_id").is_some()
        || existing_provider.as_deref() == Some("hermes")
        || HERMES_EVENTS.contains(&hook_event_name);

    let (provider_id, provider_name) = if is_hermes {
        ("hermes", "Hermes")
    } else if is_agy {
        ("agy", "Antigravity")
    } else if is_claude {
        ("claude_code", "Claude Code")
    } else if is_codex {
        ("codex", "Codex")
    } else if is_aider {
        ("aider", "Aider")
    } else if !raw_lower.is_empty() {
        let p_name = val.get("provider_name").and_then(|v| v.as_str()).unwrap_or(raw_provider);
        ("custom", p_name)
    } else {
        let p_name = val.get("provider_name").and_then(|v| v.as_str()).unwrap_or("AI Agent");
        ("custom", p_name)
    };

    // If monitoring for this provider has been disabled by the user, ignore event completely
    {
        let svc = get_service();
        let guard = svc.lock().unwrap();
        if guard.disabled_providers.contains(&provider_id.to_ascii_lowercase()) {
            log!("ai_monitor: provider '{provider_id}' is disabled by user, dropping event");
            return;
        }
    }

    let cwd = val
        .get("cwd")
        .or_else(|| val.get("working_dir"))
        .or_else(|| val.get("workspacePaths").and_then(|w| w.as_array()).and_then(|a| a.first()))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();

    let project_name = if let Some(p) = val.get("project").and_then(|v| v.as_str()) {
        p.to_string()
    } else if !cwd.is_empty() {
        Path::new(&cwd)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("project")
            .to_string()
    } else {
        "workspace".to_string()
    };

    let session_id = raw_session_id
        .map(|s| s.to_string())
        .unwrap_or_else(|| {
            if !cwd.is_empty() {
                format!("{}-{}", provider_id, project_name)
            } else {
                format!("{}-default", provider_id)
            }
        });

    let pid = val
        .get("pid")
        .and_then(|v| v.as_u64())
        .map(|p| p as u32);

    let transcript_path = if !transcript_path_str.is_empty() {
        Some(transcript_path_str.to_string())
    } else {
        None
    };

    // 2. Normalize status and activity based on lifecycle event
    let (status, activity, needs_attention, attention_reason) = if is_hermes {
        match hook_event_name {
            "on_session_start" => (AgentStatus::Idle, "Session started. Ready for prompt.".to_string(), false, String::new()),
            "pre_llm_call" => (AgentStatus::Thinking, "Thinking / Planning response...".to_string(), false, String::new()),
            "pre_tool_call" => {
                let tool_name = val.get("tool_name").and_then(|v| v.as_str()).unwrap_or("Tool");
                let tool_input = val.get("tool_input");
                let detail = if let Some(cmd) = tool_input.and_then(|i| i.get("command")).and_then(|c| c.as_str()) {
                    format!("{tool_name}: {cmd}")
                } else if let Some(path) = tool_input.and_then(|i| i.get("file_path")).and_then(|f| f.as_str()) {
                    let short_file = Path::new(path).file_name().and_then(|n| n.to_str()).unwrap_or(path);
                    format!("{tool_name} {short_file}")
                } else {
                    format!("Running {tool_name}")
                };
                (AgentStatus::Working, detail, false, String::new())
            }
            "post_tool_call" => {
                let tool_name = val.get("tool_name").and_then(|v| v.as_str()).unwrap_or("Tool");
                (AgentStatus::Thinking, format!("Completed {tool_name}. Evaluating..."), false, String::new())
            }
            "post_llm_call" | "subagent_stop" => (AgentStatus::Idle, "Turn complete. Waiting for input.".to_string(), false, String::new()),
            "on_human_input_request" | "pre_approval_request" => {
                let msg = val.get("extra").and_then(|e| e.get("message")).and_then(|m| m.as_str())
                    .or_else(|| val.get("message").and_then(|m| m.as_str()))
                    .unwrap_or("Hermes needs your input or approval");
                (AgentStatus::NeedsInput, msg.to_string(), true, msg.to_string())
            }
            "on_session_end" | "on_session_finalize" => (AgentStatus::Completed, "Session finished.".to_string(), false, String::new()),
            "on_session_reset" => (AgentStatus::Idle, "Session reset. Ready for prompt.".to_string(), false, String::new()),
            _ => {
                if let Some(st) = val.get("status").and_then(|s| s.as_str()) {
                    let norm = AgentStatus::from_str(st);
                    let act = val.get("activity").and_then(|a| a.as_str()).unwrap_or("Active").to_string();
                    let attn = norm == AgentStatus::NeedsInput || val.get("needs_attention").and_then(|a| a.as_bool()).unwrap_or(false);
                    (norm, act, attn, String::new())
                } else {
                    (AgentStatus::Working, "Active".to_string(), false, String::new())
                }
            }
        }
    } else if is_agy {
        match hook_event_name {
            "SessionStart" => (AgentStatus::Idle, "Session started. Ready for prompt.".to_string(), false, String::new()),
            "PreInvocation" | "BeforeModel" | "UserPromptSubmit" | "prompt" => {
                (AgentStatus::Thinking, "Thinking / Planning response...".to_string(), false, String::new())
            }
            "PreToolUse" | "BeforeTool" | "pre_tool_execution" | "tool" => {
                let tc = val.get("toolCall");
                let tool_name = tc
                    .and_then(|t| t.get("name"))
                    .or_else(|| val.get("tool_name"))
                    .or_else(|| val.get("tool"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("Tool");
                let args = tc.and_then(|t| t.get("args")).or_else(|| val.get("tool_input"));
                if tool_name == "ask_question" {
                    (
                        AgentStatus::NeedsInput,
                        "Waiting for user clarification".to_string(),
                        true,
                        "Antigravity needs your input".to_string(),
                    )
                } else {
                    let summary = args
                        .and_then(|a| a.get("toolSummary"))
                        .and_then(|s| s.as_str())
                        .map(|s| s.trim_matches('"'))
                        .unwrap_or("");
                    let detail = if !summary.is_empty() {
                        format!("{tool_name}: {summary}")
                    } else if let Some(cmd) = args
                        .and_then(|a| a.get("CommandLine").or_else(|| a.get("command")))
                        .and_then(|c| c.as_str())
                    {
                        format!("{tool_name}: {cmd}")
                    } else if let Some(path) = args
                        .and_then(|a| a.get("Path").or_else(|| a.get("file_path")))
                        .and_then(|f| f.as_str())
                    {
                        let short_file = Path::new(path).file_name().and_then(|n| n.to_str()).unwrap_or(path);
                        format!("{tool_name} {short_file}")
                    } else {
                        format!("Running {tool_name}")
                    };
                    (AgentStatus::Working, detail, false, String::new())
                }
            }
            "PostToolUse" | "AfterTool" | "post_tool_execution" => {
                let tool_name = val
                    .get("toolCall")
                    .and_then(|t| t.get("name"))
                    .or_else(|| val.get("tool_name"))
                    .or_else(|| val.get("tool"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("Tool");
                let has_err = val
                    .get("error")
                    .and_then(|e| e.as_str())
                    .map(|s| !s.is_empty())
                    .unwrap_or(false);
                if has_err {
                    (AgentStatus::Thinking, format!("{tool_name} failed. Evaluating..."), false, String::new())
                } else {
                    (AgentStatus::Thinking, format!("Completed {tool_name}. Evaluating..."), false, String::new())
                }
            }
            "PostInvocation" => (AgentStatus::Thinking, "Evaluating tool results...".to_string(), false, String::new()),
            "Notification" | "needs_approval" | "permission" => {
                let msg = val
                    .get("message")
                    .or_else(|| val.get("notification"))
                    .and_then(|m| m.as_str())
                    .unwrap_or("Antigravity needs approval to execute action");
                (AgentStatus::NeedsInput, msg.to_string(), true, msg.to_string())
            }
            "AfterModel" | "Stop" | "idle" => {
                let reason = val.get("terminationReason").and_then(|r| r.as_str()).unwrap_or("");
                if reason == "ERROR" {
                    let err_msg = val
                        .get("error")
                        .and_then(|e| e.as_str())
                        .filter(|s| !s.is_empty())
                        .unwrap_or("Agent stopped with error");
                    (AgentStatus::Error, err_msg.to_string(), true, err_msg.to_string())
                } else {
                    (AgentStatus::Idle, "Turn completed. Waiting for input.".to_string(), false, String::new())
                }
            }
            "SessionEnd" | "completed" => (AgentStatus::Completed, "Antigravity session completed.".to_string(), false, String::new()),
            _ => {
                if let Some(st) = val
                    .get("status")
                    .or_else(|| val.get("agent_state"))
                    .and_then(|s| s.as_str())
                {
                    let norm = AgentStatus::from_str(st);
                    let act = val
                        .get("activity")
                        .and_then(|a| a.as_str())
                        .unwrap_or("Active")
                        .to_string();
                    let attn = norm == AgentStatus::NeedsInput
                        || val.get("needs_attention").and_then(|a| a.as_bool()).unwrap_or(false);
                    let reason = val.get("attention_reason").and_then(|r| r.as_str()).unwrap_or("").to_string();
                    (norm, act, attn, reason)
                } else {
                    (AgentStatus::Working, "Active".to_string(), false, String::new())
                }
            }
        }
    } else if is_claude {
        match hook_event_name {
            "SessionStart" => (AgentStatus::Idle, "Session started. Ready for prompt.".to_string(), false, String::new()),
            "UserPromptSubmit" => (AgentStatus::Thinking, "Thinking / Planning response...".to_string(), false, String::new()),
            "PreToolUse" => {
                let tool_name = val.get("tool_name").and_then(|v| v.as_str()).unwrap_or("Tool");
                let tool_input = val.get("tool_input");
                let detail = if let Some(cmd) = tool_input.and_then(|i| i.get("command")).and_then(|c| c.as_str()) {
                    format!("{tool_name}: {cmd}")
                } else if let Some(path) = tool_input.and_then(|i| i.get("file_path")).and_then(|f| f.as_str()) {
                    let short_file = Path::new(path).file_name().and_then(|n| n.to_str()).unwrap_or(path);
                    format!("{tool_name} {short_file}")
                } else {
                    format!("Running {tool_name}")
                };
                (AgentStatus::Working, detail, false, String::new())
            }
            "PostToolUse" => {
                let tool_name = val.get("tool_name").and_then(|v| v.as_str()).unwrap_or("Tool");
                (AgentStatus::Thinking, format!("Completed {tool_name}. Evaluating..."), false, String::new())
            }
            "Notification" => {
                let msg = val.get("message")
                    .or_else(|| val.get("notification"))
                    .and_then(|m| m.as_str())
                    .unwrap_or("Waiting for user input or approval");
                // Claude Code also sends a Notification when a session has merely
                // been idle for a while ("Claude is waiting for your input",
                // notification_type = idle_prompt). Only real prompts need attention.
                match claude_notification_needs_attention(&val, msg) {
                    Some(true) => (AgentStatus::NeedsInput, msg.to_string(), true, msg.to_string()),
                    Some(false) => (AgentStatus::Idle, "Waiting for your next prompt.".to_string(), false, String::new()),
                    // Informational (auth success, push notification, ...): keep the current state.
                    None => return,
                }
            }
            "Stop" => (AgentStatus::Idle, "Turn completed. Waiting for input.".to_string(), false, String::new()),
            "SessionEnd" => (AgentStatus::Completed, "Session finished.".to_string(), false, String::new()),
            _ => {
                if let Some(st) = val.get("status").and_then(|s| s.as_str()) {
                    let norm = AgentStatus::from_str(st);
                    let act = val.get("activity").and_then(|a| a.as_str()).unwrap_or("Active").to_string();
                    let attn = norm == AgentStatus::NeedsInput || val.get("needs_attention").and_then(|a| a.as_bool()).unwrap_or(false);
                    (norm, act, attn, String::new())
                } else {
                    (AgentStatus::Working, "Active".to_string(), false, String::new())
                }
            }
        }
    } else if is_codex {
        match hook_event_name {
            "SessionStart" => (AgentStatus::Idle, "Codex session started.".to_string(), false, String::new()),
            "PreModelRequest" | "UserPromptSubmit" => (AgentStatus::Thinking, "Thinking / Querying model...".to_string(), false, String::new()),
            "PreToolUse" => {
                let tool = val.get("tool").and_then(|t| t.as_str()).unwrap_or("Tool");
                (AgentStatus::Working, format!("Executing {tool}"), false, String::new())
            }
            "PermissionRequest" => (AgentStatus::NeedsInput, "Permission required to execute command".to_string(), true, "Permission approval required".to_string()),
            "Stop" => (AgentStatus::Idle, "Waiting for prompt.".to_string(), false, String::new()),
            "SessionEnd" => (AgentStatus::Completed, "Codex session ended.".to_string(), false, String::new()),
            _ => (AgentStatus::Working, "Processing".to_string(), false, String::new()),
        }
    } else if is_aider {
        match hook_event_name {
            "needs_input" => (AgentStatus::NeedsInput, "Waiting for instructions in terminal".to_string(), true, "Aider waiting for input".to_string()),
            "completed" => (AgentStatus::Idle, "Completed task.".to_string(), false, String::new()),
            _ => (AgentStatus::Working, "Editing files".to_string(), false, String::new()),
        }
    } else {
        // Generic / Custom provider format
        let st_str = val.get("status").and_then(|s| s.as_str()).unwrap_or("Working");
        let st = AgentStatus::from_str(st_str);
        let act = val.get("activity").and_then(|a| a.as_str()).unwrap_or("Agent active").to_string();
        let attn = st == AgentStatus::NeedsInput || val.get("needs_attention").and_then(|a| a.as_bool()).unwrap_or(false);
        let reason = val.get("attention_reason").and_then(|a| a.as_str()).unwrap_or("").to_string();
        (st, act, attn, reason)
    };

    // 3. Update in shared state
    let activity = sanitize_single_line(&activity);
    let attention_reason = sanitize_single_line(&attention_reason);
    let is_test = val
        .get("is_test")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
        || session_id.starts_with("test-");

    let mut prompt_text = val
        .get("question")
        .or_else(|| val.get("prompt"))
        .or_else(|| val.get("message"))
        .or_else(|| val.get("notification"))
        .or_else(|| {
            val.pointer("/toolCall/args/questions/0/question")
                .or_else(|| val.pointer("/tool_input/questions/0/question"))
        })
        .and_then(|v| v.as_str())
        .map(str::trim)
        .unwrap_or("")
        .to_string();
    if prompt_text.is_empty() {
        prompt_text = attention_reason.clone();
    }

    let mut prompt_options: Vec<String> = val
        .get("options")
        .or_else(|| val.pointer("/toolCall/args/questions/0/options"))
        .or_else(|| val.pointer("/tool_input/questions/0/options"))
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|item| {
                    item.as_str()
                        .map(|s| s.to_string())
                        .or_else(|| item.get("label").and_then(|l| l.as_str()).map(|s| s.to_string()))
                })
                .collect()
        })
        .unwrap_or_default();

    let prompt_kind = val
        .get("prompt_kind")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .unwrap_or_else(|| {
            let ntype = val.get("notification_type").and_then(|v| v.as_str()).unwrap_or("");
            if ntype.contains("permission")
                || matches!(hook_event_name, "PermissionRequest" | "needs_approval" | "permission" | "pre_approval_request")
            {
                "approval".to_string()
            } else if val.get("question").is_some()
                || hook_event_name == "PreToolUse" && val.pointer("/toolCall/name").and_then(|v| v.as_str()) == Some("ask_question")
            {
                "question".to_string()
            } else {
                "input".to_string()
            }
        });
    if prompt_kind == "approval" && prompt_options.is_empty() {
        prompt_options = vec!["Yes, allow".to_string(), "No, deny".to_string()];
    }

    let custom_title = val
        .get("title")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let mut should_notify = false;
    let mut notif_title = String::new();
    let mut notif_msg = String::new();
    let mut notif_launch = String::new();

    {
        let svc = get_service();
        let mut guard = svc.lock().unwrap();

        let prev_status = guard.sessions.get(&session_id).map(|s| s.status);
        let session = guard.sessions.entry(session_id.clone()).or_insert_with(|| {
            AgentSession {
                id: session_id.clone(),
                provider_id: provider_id.to_string(),
                provider_name: provider_name.to_string(),
                project_name: project_name.clone(),
                working_dir: cwd.clone(),
                status,
                activity: activity.clone(),
                start_time: now_secs,
                last_update: now_secs,
                needs_attention,
                attention_reason: attention_reason.clone(),
                pid,
                transcript_path: transcript_path.clone(),
                origin_pids: Vec::new(),
                completed_at: None,
            }
        });
        if !origin.is_empty() {
            session.origin_pids = origin;
        }

        session.status = status;
        session.activity = activity.clone();
        session.last_update = now_secs;
        session.needs_attention = needs_attention;
        session.attention_reason = attention_reason.clone();
        if !cwd.is_empty() {
            session.working_dir = cwd;
        }
        if pid.is_some() {
            session.pid = pid;
        }
        if transcript_path.is_some() {
            session.transcript_path = transcript_path.clone();
        }

        if status == AgentStatus::Completed {
            if session.completed_at.is_none() {
                session.completed_at = Some(Instant::now());
            }
        } else {
            session.completed_at = None;
        }

        // Unified Notch notifications for Error / Completed transitions
        if status == AgentStatus::Error && prev_status != Some(AgentStatus::Error) {
            push_notch_notification_locked(
                &mut guard,
                AiNotificationKind::Error,
                &session_id,
                provider_id,
                provider_name,
                &project_name,
                format!("{provider_name} error ({project_name})"),
                if !attention_reason.is_empty() {
                    attention_reason.clone()
                } else {
                    activity.clone()
                },
                None,
            );
        } else if status == AgentStatus::Completed && prev_status != Some(AgentStatus::Completed) {
            push_notch_notification_locked(
                &mut guard,
                AiNotificationKind::Completed,
                &session_id,
                provider_id,
                provider_name,
                &project_name,
                format!("{provider_name} finished"),
                format!("{project_name} · Session completed"),
                None,
            );
        }

        // Interactive prompt & attention notification check with deduplication
        if needs_attention {
            let prompt_title = custom_title.clone().unwrap_or_else(|| {
                if is_test {
                    format!("[Test] {provider_name} asks ({project_name})")
                } else if prompt_kind == "approval" {
                    format!("{provider_name} needs approval ({project_name})")
                } else {
                    format!("{provider_name} needs input ({project_name})")
                }
            });
            let prompt_id = upsert_pending_prompt_locked(
                &mut guard,
                &session_id,
                provider_id,
                provider_name,
                &project_name,
                &prompt_kind,
                &prompt_title,
                &prompt_text,
                prompt_options,
                is_test,
            );
            let key = format!("{}:{}", session_id, attention_reason);
            if !guard.notified_requests.contains(&key) {
                guard.notified_requests.insert(key);
                should_notify = true;
                notif_title = prompt_title;
                notif_msg = if !prompt_text.is_empty() {
                    sanitize_single_line(&prompt_text)
                } else if !attention_reason.is_empty() {
                    attention_reason
                } else {
                    "An agent is waiting for your input or confirmation.".to_string()
                };
                push_notch_notification_locked(
                    &mut guard,
                    AiNotificationKind::Attention,
                    &session_id,
                    provider_id,
                    provider_name,
                    &project_name,
                    notif_title.clone(),
                    notif_msg.clone(),
                    Some(prompt_id),
                );
                if let Some(s) = guard.sessions.get(&session_id) {
                    notif_launch = focus_uri(&session_focus_chain(s), &s.project_name);
                }
            }
        } else {
            // Clear prior notification keys & resolved non-test prompts once session moves on
            guard.notified_requests.retain(|k| !k.starts_with(&format!("{}:", session_id)));
            remove_prompts_for_session_locked(&mut guard, &session_id);
        }

        guard.dirty = true;
    }

    mark_dirty();

    if should_notify && !is_notch_enabled() && !is_test {
        show_windows_notification_with_launch(&notif_title, &notif_msg, &notif_launch);
    }
}

// ---------------------------------------------------------------------------
// 5. Windows Native Notification Helper
// ---------------------------------------------------------------------------

#[allow(dead_code)]
pub fn show_windows_notification(title: &str, message: &str) {
    show_windows_notification_with_launch(title, message, "");
}

/// Shows a toast; when `launch` is a `orbit-ai:` URI, clicking the toast
/// starts Orbit with it, which focuses the agent's terminal / IDE window.
/// Suppressed whenever the Dynamic Notch is enabled so notifications route through the Notch.
pub fn show_windows_notification_with_launch(title: &str, message: &str, launch: &str) {
    if is_notch_enabled() {
        log!("ai_monitor: Notch enabled, routing notification via Notch instead of Windows toast ({title})");
        return;
    }
    let t = title.replace('\'', "''").replace('"', "`\"");
    let m = message.replace('\'', "''").replace('"', "`\"");
    // The URI only ever contains [a-z0-9:?=&,-] (see `focus_uri`), so it is safe to embed.
    let activation = if launch.starts_with(FOCUS_SCHEME) && launch.chars().all(|c| c.is_ascii_alphanumeric() || ":?=&,-".contains(c)) {
        format!(
            "$template.DocumentElement.SetAttribute('activationType', 'protocol'); \
             $template.DocumentElement.SetAttribute('launch', '{launch}'); "
        )
    } else {
        String::new()
    };

    std::thread::spawn(move || {
        let ps_script = format!(
            "[Windows.UI.Notifications.ToastNotificationManager, Windows.UI.Notifications, ContentType = WindowsRuntime] > $null; \
             $template = [Windows.UI.Notifications.ToastNotificationManager]::GetTemplateContent([Windows.UI.Notifications.ToastTemplateType]::ToastText02); \
             $textNodes = $template.GetElementsByTagName('text'); \
             $textNodes.Item(0).AppendChild($template.CreateTextNode('{t}')) > $null; \
             $textNodes.Item(1).AppendChild($template.CreateTextNode('{m}')) > $null; \
             {activation}\
             $notifier = [Windows.UI.Notifications.ToastNotificationManager]::CreateToastNotifier('Orbit AI Monitor'); \
             $toast = [Windows.UI.Notifications.ToastNotification]::new($template); \
             $notifier.Show($toast);"
        );

        let _ = std::process::Command::new("powershell")
            .args(["-NoProfile", "-WindowStyle", "Hidden", "-Command", &ps_script])
            .creation_flags(0x08000000) // CREATE_NO_WINDOW
            .output();
    });
}

#[cfg(windows)]
use std::os::windows::process::CommandExt;

// ---------------------------------------------------------------------------
// 6. Open Session Action (Window Activation & Working Directory Fallback)
// ---------------------------------------------------------------------------

pub fn open_session(session_id: &str) {
    let (working_dir, chain, provider_id, project_name) = {
        let svc = get_service();
        let guard = svc.lock().unwrap();
        if let Some(s) = guard.sessions.get(session_id) {
            (s.working_dir.clone(), session_focus_chain(s), s.provider_id.clone(), s.project_name.clone())
        } else {
            return;
        }
    };

    // Bring the terminal / IDE hosting the agent to the front.
    let mut brought_to_front = crate::focus::focus_process_chain(&chain, &project_name);

    if !brought_to_front && (provider_id == "gemini" || provider_id == "agy") {
        brought_to_front = focus_window_by_title_keyword("antigravity");
    }

    // Fallback: open Windows Terminal or Explorer at working directory
    if !brought_to_front && !working_dir.is_empty() && Path::new(&working_dir).exists() {
        log!("ai_monitor: no window found for session {session_id}; opening terminal at {working_dir}");
        let wt_res = std::process::Command::new("wt.exe")
            .args(["-d", &working_dir])
            .spawn();

        if wt_res.is_err() {
            let _ = std::process::Command::new("explorer.exe")
                .arg(&working_dir)
                .spawn();
        }
    }
}

/// Candidate processes whose windows may host the session, nearest first:
/// an explicitly reported PID (and its ancestors), then the hook sender chain.
fn session_focus_chain(s: &AgentSession) -> Vec<u32> {
    let mut chain = s.pid.map(crate::focus::ancestor_chain).unwrap_or_default();
    for &p in &s.origin_pids {
        if !chain.contains(&p) {
            chain.push(p);
        }
    }
    chain
}

const FOCUS_SCHEME: &str = "orbit-ai:";

/// `orbit-ai:focus?pids=1,2,3&hint=<hex utf-8>` - kept to a URI-safe alphabet.
fn focus_uri(chain: &[u32], hint: &str) -> String {
    if chain.is_empty() {
        return String::new();
    }
    let pids: Vec<String> = chain.iter().map(|p| p.to_string()).collect();
    let hex: String = hint.bytes().map(|b| format!("{b:02x}")).collect();
    format!("{FOCUS_SCHEME}focus?pids={}&hint={hex}", pids.join(","))
}

/// Handles a toast activation URI (Orbit is started with it by the shell,
/// which grants that new process the right to set the foreground window).
pub fn handle_focus_uri(uri: &str) -> bool {
    let Some(query) = uri.trim().trim_matches('"').strip_prefix(FOCUS_SCHEME).and_then(|r| r.split_once('?')).map(|(_, q)| q) else {
        return false;
    };
    let mut chain = Vec::new();
    let mut hint = String::new();
    for pair in query.split('&') {
        match pair.split_once('=') {
            Some(("pids", v)) => chain = v.split(',').filter_map(|p| p.trim().parse::<u32>().ok()).collect(),
            Some(("hint", v)) => {
                let bytes: Vec<u8> = (0..v.len() / 2).filter_map(|i| u8::from_str_radix(v.get(i * 2..i * 2 + 2)?, 16).ok()).collect();
                hint = String::from_utf8_lossy(&bytes).into_owned();
            }
            _ => {}
        }
    }
    log!("ai_monitor: toast activation, focusing chain {chain:?} (hint '{hint}')");
    crate::focus::focus_process_chain(&chain, &hint)
}

/// Registers the per-user `orbit-ai:` URI scheme pointing at this executable,
/// so clicking an attention toast can focus the agent's window.
#[cfg(windows)]
fn register_focus_protocol() {
    use windows::Win32::System::Registry::{HKEY_CURRENT_USER, REG_SZ, RegSetKeyValueW};
    use windows::core::{PCWSTR, w};
    let Ok(exe) = std::env::current_exe() else { return };
    let wide = |s: &str| s.encode_utf16().chain(std::iter::once(0)).collect::<Vec<u16>>();
    let set = |key: PCWSTR, name: PCWSTR, value: &str| unsafe {
        let v = wide(value);
        RegSetKeyValueW(HKEY_CURRENT_USER, key, name, REG_SZ.0, Some(v.as_ptr() as *const _), (v.len() * 2) as u32)
    };
    let command = format!("\"{}\" --focus-ai \"%1\"", exe.display());
    let r1 = set(w!("Software\\Classes\\orbit-ai"), PCWSTR::null(), "URL:Orbit AI Monitor");
    let r2 = set(w!("Software\\Classes\\orbit-ai"), w!("URL Protocol"), "");
    let r3 = set(w!("Software\\Classes\\orbit-ai\\shell\\open\\command"), PCWSTR::null(), &command);
    if r1.is_err() || r2.is_err() || r3.is_err() {
        log!("ai_monitor: failed to register orbit-ai: protocol ({r1:?} {r2:?} {r3:?})");
    }
}

#[cfg(not(windows))]
fn register_focus_protocol() {}

#[cfg(windows)]
fn focus_window_by_title_keyword(keyword: &str) -> bool {
    use windows::Win32::Foundation::{FALSE, HWND, LPARAM, TRUE};
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetWindowTextW, IsWindowVisible, SW_RESTORE, SetForegroundWindow, ShowWindow,
    };
    use windows::core::BOOL;

    struct TitleData<'a> {
        keyword: &'a str,
        found_hwnd: Option<HWND>,
    }

    unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let data = unsafe { &mut *(lparam.0 as *mut TitleData) };
        if !unsafe { IsWindowVisible(hwnd) }.as_bool() {
            return TRUE;
        }
        let mut buf = [0u16; 512];
        let len = unsafe { GetWindowTextW(hwnd, &mut buf) };
        if len > 0 {
            let title = String::from_utf16_lossy(&buf[..len as usize]).to_ascii_lowercase();
            if title.contains(data.keyword) {
                data.found_hwnd = Some(hwnd);
                return FALSE;
            }
        }
        TRUE
    }

    let lower = keyword.to_ascii_lowercase();
    let mut data = TitleData {
        keyword: &lower,
        found_hwnd: None,
    };

    unsafe {
        let _ = EnumWindows(Some(enum_proc), LPARAM(&mut data as *mut _ as isize));
        if let Some(hwnd) = data.found_hwnd {
            let _ = ShowWindow(hwnd, SW_RESTORE);
            let _ = SetForegroundWindow(hwnd);
            return true;
        }
    }

    false
}

#[cfg(not(windows))]
fn focus_window_by_title_keyword(_keyword: &str) -> bool {
    false
}

// ---------------------------------------------------------------------------
// 7. Claude Code Safe Hooks Installation & Removal
// ---------------------------------------------------------------------------

pub fn claude_settings_path() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE")
        .map(PathBuf::from)
        .map(|p| p.join(".claude").join("settings.json"))
}

pub fn is_claude_hook_installed() -> bool {
    let Some(path) = claude_settings_path() else {
        return false;
    };
    if !path.exists() {
        return false;
    }
    let Ok(content) = std::fs::read_to_string(&path) else {
        return false;
    };
    content.contains("127.0.0.1:28842") || content.contains("Orbit")
}

pub fn install_claude_hook() -> Result<(), String> {
    let Some(path) = claude_settings_path() else {
        return Err("Could not locate user profile directory".to_string());
    };

    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }

    // Read existing settings or create empty object
    let mut root: serde_json::Value = if path.exists() {
        let content = std::fs::read_to_string(&path)
            .map_err(|e| format!("Failed to read Claude settings: {e}"))?;
        // Create a safety backup
        let backup_path = path.with_extension("json.bak");
        let _ = std::fs::write(&backup_path, &content);
        serde_json::from_str(&content).unwrap_or(serde_json::json!({}))
    } else {
        serde_json::json!({})
    };

    if !root.is_object() {
        root = serde_json::json!({});
    }

    let obj = root.as_object_mut().unwrap();
    if !obj.contains_key("hooks") || !obj["hooks"].is_object() {
        obj.insert("hooks".to_string(), serde_json::json!({}));
    }

    let hooks_obj = obj["hooks"].as_object_mut().unwrap();

    let target_events = [
        "SessionStart",
        "UserPromptSubmit",
        "PreToolUse",
        "PostToolUse",
        "Notification",
        "Stop",
        "SessionEnd",
    ];

    let hook_command = "curl.exe -s -X POST http://127.0.0.1:28842/api/agent-event -H \"Content-Type: application/json\" --data-binary @-";

    for event in target_events {
        let entry = hooks_obj.entry(event.to_string()).or_insert_with(|| serde_json::json!([]));
        if !entry.is_array() {
            *entry = serde_json::json!([]);
        }
        let arr = entry.as_array_mut().unwrap();

        // Check if an Orbit hook command is already present
        let already_present = arr.iter().any(|group| {
            if let Some(sub_hooks) = group.get("hooks").and_then(|h| h.as_array()) {
                sub_hooks.iter().any(|h| {
                    h.get("command")
                        .and_then(|c| c.as_str())
                        .map(|c| c.contains("127.0.0.1:28842"))
                        .unwrap_or(false)
                })
            } else {
                false
            }
        });

        if !already_present {
            let new_group = serde_json::json!({
                "matcher": "",
                "hooks": [
                    {
                        "type": "command",
                        "command": hook_command
                    }
                ]
            });
            arr.push(new_group);
        }
    }

    // Usage meter: Claude Code's statusLine receives plan rate limits
    // (5-hour / weekly) and session cost. Never replace a user's own
    // statusLine.
    let has_status = obj.get("statusLine").map_or(false, |v| !v.is_null());
    if !has_status {
        obj.insert(
            "statusLine".to_string(),
            serde_json::json!({
                "type": "command",
                "command": STATUSLINE_COMMAND,
                "refreshInterval": 60
            }),
        );
    }

    let serialized = serde_json::to_string_pretty(&root)
        .map_err(|e| format!("Failed to serialize Claude settings: {e}"))?;

    // Safe atomic replacement
    let temp_path = path.with_extension("json.tmp");
    std::fs::write(&temp_path, serialized)
        .map_err(|e| format!("Failed to write temporary settings: {e}"))?;
    std::fs::rename(&temp_path, &path)
        .map_err(|e| format!("Failed to update settings file: {e}"))?;

    mark_dirty();
    log!("ai_monitor: safely installed Claude Code hooks into {}", path.display());
    Ok(())
}

pub fn uninstall_claude_hook() -> Result<(), String> {
    let Some(path) = claude_settings_path() else {
        return Err("Could not locate user profile directory".to_string());
    };
    if !path.exists() {
        return Ok(());
    }

    let content = std::fs::read_to_string(&path)
        .map_err(|e| format!("Failed to read Claude settings: {e}"))?;

    let Ok(mut root) = serde_json::from_str::<serde_json::Value>(&content) else {
        return Ok(());
    };

    if let Some(hooks_obj) = root.get_mut("hooks").and_then(|h| h.as_object_mut()) {
        for (_event, arr_val) in hooks_obj.iter_mut() {
            if let Some(arr) = arr_val.as_array_mut() {
                arr.retain(|group| {
                    if let Some(sub_hooks) = group.get("hooks").and_then(|h| h.as_array()) {
                        !sub_hooks.iter().any(|h| {
                            h.get("command")
                                .and_then(|c| c.as_str())
                                .map(|c| c.contains("127.0.0.1:28842"))
                                .unwrap_or(false)
                        })
                    } else {
                        true
                    }
                });
            }
        }
    }

    if let Some(obj) = root.as_object_mut() {
        if obj.get("statusLine").map_or(false, is_orbit_statusline) {
            obj.remove("statusLine");
        }
    }

    let serialized = serde_json::to_string_pretty(&root)
        .map_err(|e| format!("Failed to serialize Claude settings: {e}"))?;

    let temp_path = path.with_extension("json.tmp");
    std::fs::write(&temp_path, serialized)
        .map_err(|e| format!("Failed to write temporary settings: {e}"))?;
    std::fs::rename(&temp_path, &path)
        .map_err(|e| format!("Failed to update settings file: {e}"))?;

    mark_dirty();
    log!("ai_monitor: safely uninstalled Claude Code hooks from {}", path.display());
    Ok(())
}

// ---------------------------------------------------------------------------
// 8. Codex CLI Hooks Support
// ---------------------------------------------------------------------------

pub fn codex_hooks_path() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE")
        .map(PathBuf::from)
        .map(|p| p.join(".codex").join("hooks.json"))
}

pub fn is_codex_hook_installed() -> bool {
    let Some(path) = codex_hooks_path() else {
        return false;
    };
    if !path.exists() {
        return false;
    }
    let Ok(content) = std::fs::read_to_string(&path) else {
        return false;
    };
    content.contains("127.0.0.1:28842")
}

#[allow(dead_code)]
pub fn install_codex_hook() -> Result<(), String> {
    let Some(path) = codex_hooks_path() else {
        return Err("Could not locate user profile directory".to_string());
    };

    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }

    let hook_command = "curl.exe -s -X POST http://127.0.0.1:28842/api/agent-event -H \"Content-Type: application/json\" --data-binary @-";

    let mut root: serde_json::Value = if path.exists() {
        let content = std::fs::read_to_string(&path)
            .map_err(|e| format!("Failed to read Codex hooks: {e}"))?;
        serde_json::from_str(&content).unwrap_or(serde_json::json!({}))
    } else {
        serde_json::json!({})
    };

    if !root.is_object() {
        root = serde_json::json!({});
    }

    let obj = root.as_object_mut().unwrap();
    let events = ["SessionStart", "PreToolUse", "PermissionRequest", "Stop", "SessionEnd"];

    for event in events {
        let arr_val = obj.entry(event.to_string()).or_insert_with(|| serde_json::json!([]));
        if let Some(arr) = arr_val.as_array_mut() {
            let present = arr.iter().any(|v| {
                v.as_str().map(|s| s.contains("127.0.0.1:28842")).unwrap_or(false)
            });
            if !present {
                arr.push(serde_json::Value::String(hook_command.to_string()));
            }
        }
    }

    let serialized = serde_json::to_string_pretty(&root).unwrap();
    let _ = std::fs::write(&path, serialized);
    mark_dirty();
    log!("ai_monitor: installed Codex CLI hooks into {}", path.display());
    Ok(())
}

#[allow(dead_code)]
pub fn uninstall_codex_hook() -> Result<(), String> {
    let Some(path) = codex_hooks_path() else {
        return Ok(());
    };
    if !path.exists() {
        return Ok(());
    }

    let Ok(content) = std::fs::read_to_string(&path) else {
        return Ok(());
    };
    let Ok(mut root) = serde_json::from_str::<serde_json::Value>(&content) else {
        return Ok(());
    };

    if let Some(obj) = root.as_object_mut() {
        for (_event, arr_val) in obj.iter_mut() {
            if let Some(arr) = arr_val.as_array_mut() {
                arr.retain(|v| {
                    !v.as_str().map(|s| s.contains("127.0.0.1:28842")).unwrap_or(false)
                });
            }
        }
    }

    let serialized = serde_json::to_string_pretty(&root).unwrap();
    let _ = std::fs::write(&path, serialized);
    mark_dirty();
    log!("ai_monitor: uninstalled Codex CLI hooks from {}", path.display());
    Ok(())
}

// ---------------------------------------------------------------------------
// 8b. Antigravity CLI (`agy`) Hooks & StatusLine Installation / Removal
// ---------------------------------------------------------------------------

#[cfg(windows)]
const CURL_BIN: &str = "curl.exe";
#[cfg(not(windows))]
const CURL_BIN: &str = "curl";

fn agy_hook_command() -> String {
    format!(
        "{CURL_BIN} -s --max-time 2 -X POST http://127.0.0.1:28842/api/agy-hook -H \"Content-Type: application/json\" --data-binary @- || echo {{}}"
    )
}

fn agy_statusline_command() -> String {
    #[cfg(windows)]
    {
        format!(
            "{CURL_BIN} -s --max-time 2 -X POST \"http://127.0.0.1:28842/api/statusline?provider=agy\" -H \"Content-Type: application/json\" --data-binary @- || exit /b 0"
        )
    }
    #[cfg(not(windows))]
    {
        format!(
            "{CURL_BIN} -s --max-time 2 -X POST \"http://127.0.0.1:28842/api/statusline?provider=agy\" -H \"Content-Type: application/json\" --data-binary @- || true"
        )
    }
}

pub fn agy_settings_path() -> Option<PathBuf> {
    home_dir().map(|h| h.join(".gemini").join("antigravity-cli").join("settings.json"))
}

pub fn agy_hooks_path() -> Option<PathBuf> {
    home_dir().map(|h| h.join(".gemini").join("config").join("hooks.json"))
}

pub fn is_agy_hook_installed() -> bool {
    let Some(path) = agy_hooks_path() else {
        return false;
    };
    is_agy_hook_installed_at(&path)
}

fn is_agy_hook_installed_at(path: &Path) -> bool {
    if !path.exists() {
        return false;
    }
    let Ok(content) = std::fs::read_to_string(path) else {
        return false;
    };
    content.contains("orbit-ai-monitor") || content.contains("127.0.0.1:28842")
}

fn agy_statusline_value_at(path: &Path) -> Option<serde_json::Value> {
    let content = std::fs::read_to_string(path).ok()?;
    serde_json::from_str::<serde_json::Value>(&content)
        .ok()?
        .get("statusLine")
        .cloned()
}

pub fn is_agy_statusline_installed() -> bool {
    agy_settings_path()
        .and_then(|p| agy_statusline_value_at(&p))
        .map_or(false, |v| is_orbit_statusline(&v))
}

pub fn has_foreign_agy_statusline() -> bool {
    agy_settings_path()
        .and_then(|p| agy_statusline_value_at(&p))
        .map_or(false, |v| !v.is_null() && !is_orbit_statusline(&v))
}

fn atomic_write_json(path: &Path, val: &serde_json::Value, label: &str) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let serialized = serde_json::to_string_pretty(val)
        .map_err(|e| format!("Failed to serialize {label}: {e}"))?;
    let temp_path = path.with_extension("json.tmp");
    std::fs::write(&temp_path, serialized)
        .map_err(|e| format!("Failed to write temporary {label}: {e}"))?;
    std::fs::rename(&temp_path, path)
        .map_err(|e| format!("Failed to update {label}: {e}"))?;
    Ok(())
}

fn read_json_object_with_backup(path: &Path, label: &str) -> Result<serde_json::Value, String> {
    if !path.exists() {
        return Ok(serde_json::json!({}));
    }
    let content = std::fs::read_to_string(path)
        .map_err(|e| format!("Failed to read {label}: {e}"))?;
    let backup_path = path.with_extension("json.bak");
    let _ = std::fs::write(&backup_path, &content);
    let parsed = serde_json::from_str::<serde_json::Value>(&content).unwrap_or(serde_json::json!({}));
    Ok(if parsed.is_object() { parsed } else { serde_json::json!({}) })
}

#[cfg(not(test))]
pub fn install_agy_statusline_only() -> Result<(), String> {
    let settings_path = agy_settings_path().ok_or_else(|| "Could not locate user profile directory".to_string())?;
    install_agy_statusline_only_at(&settings_path)
}

fn install_agy_statusline_only_at(settings_path: &Path) -> Result<(), String> {
    let statusline_cmd = agy_statusline_command();
    let mut settings_root = read_json_object_with_backup(settings_path, "Antigravity CLI settings")?;
    let settings_obj = settings_root.as_object_mut().unwrap();
    let existing_status = settings_obj.get("statusLine").cloned();
    let can_write_status = match existing_status {
        None => true,
        Some(ref v) if v.is_null() => true,
        Some(ref v) => is_orbit_statusline(v),
    };
    if can_write_status {
        settings_obj.insert(
            "statusLine".to_string(),
            serde_json::json!({
                "type": "command",
                "command": statusline_cmd,
                "enabled": true,
                "stack_with_default": true
            }),
        );
        atomic_write_json(settings_path, &settings_root, "Antigravity CLI settings")?;
    }
    Ok(())
}

pub fn install_agy_hook() -> Result<(), String> {
    let hooks_path = agy_hooks_path().ok_or_else(|| "Could not locate user profile directory".to_string())?;
    let settings_path = agy_settings_path().ok_or_else(|| "Could not locate user profile directory".to_string())?;
    install_agy_hook_at(&hooks_path, &settings_path)?;
    mark_dirty();
    log!("ai_monitor: safely installed Antigravity (agy) hooks into {}", hooks_path.display());
    Ok(())
}

pub fn install_agy_hook_at(hooks_path: &Path, settings_path: &Path) -> Result<(), String> {
    let hook_cmd = agy_hook_command();

    let mut hooks_root = read_json_object_with_backup(hooks_path, "Antigravity hooks")?;
    let hooks_obj = hooks_root.as_object_mut().unwrap();
    let handler = serde_json::json!({
        "type": "command",
        "command": hook_cmd,
        "timeout": 5
    });
    // Omit PreToolUse so Orbit's passive monitor can never block tool execution if Orbit is stopped/restarting.
    hooks_obj.insert(
        "orbit-ai-monitor".to_string(),
        serde_json::json!({
            "SessionStart": [handler.clone()],
            "PreInvocation": [handler.clone()],
            "PostToolUse": [{
                "matcher": "*",
                "hooks": [handler.clone()]
            }],
            "PostInvocation": [handler.clone()],
            "Stop": [handler]
        }),
    );
    atomic_write_json(hooks_path, &hooks_root, "Antigravity hooks")?;
    install_agy_statusline_only_at(settings_path)?;
    Ok(())
}

pub fn uninstall_agy_hook() -> Result<(), String> {
    let hooks_path = agy_hooks_path().ok_or_else(|| "Could not locate user profile directory".to_string())?;
    let settings_path = agy_settings_path().ok_or_else(|| "Could not locate user profile directory".to_string())?;
    uninstall_agy_hook_at(&hooks_path, &settings_path)?;
    mark_dirty();
    log!("ai_monitor: safely uninstalled Antigravity (agy) hooks");
    Ok(())
}

pub fn uninstall_agy_hook_at(hooks_path: &Path, settings_path: &Path) -> Result<(), String> {
    if hooks_path.exists() {
        if let Ok(content) = std::fs::read_to_string(hooks_path) {
            if let Ok(mut root) = serde_json::from_str::<serde_json::Value>(&content) {
                if let Some(obj) = root.as_object_mut() {
                    if obj.remove("orbit-ai-monitor").is_some() {
                        atomic_write_json(hooks_path, &root, "Antigravity hooks")?;
                    }
                }
            }
        }
    }

    if settings_path.exists() {
        if let Ok(content) = std::fs::read_to_string(settings_path) {
            if let Ok(mut root) = serde_json::from_str::<serde_json::Value>(&content) {
                if let Some(obj) = root.as_object_mut() {
                    if obj.get("statusLine").map_or(false, is_orbit_statusline) {
                        obj.remove("statusLine");
                        atomic_write_json(settings_path, &root, "Antigravity CLI settings")?;
                    }
                }
            }
        }
    }

    Ok(())
}

// ---------------------------------------------------------------------------
// 9. Provider Status Discovery
// ---------------------------------------------------------------------------

/// Resolve the active Hermes profile's `config.yaml` (env overrides, then the
/// Windows and POSIX defaults), mirroring how Hermes locates its own home.
fn hermes_config_path() -> Option<PathBuf> {
    let candidates = [
        std::env::var_os("HERMES_HOME").map(PathBuf::from),
        std::env::var_os("LOCALAPPDATA").map(|l| PathBuf::from(l).join("hermes")),
        std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")).map(|h| PathBuf::from(h).join(".hermes")),
    ];
    candidates.into_iter().flatten().map(|d| d.join("config.yaml")).find(|p| p.exists())
}

/// Best-effort: has the integration been wired? True when the Hermes config
/// declares an outbound webhook pointing at this monitor.
fn is_hermes_webhook_installed() -> bool {
    let Some(path) = hermes_config_path() else {
        return false;
    };
    std::fs::read_to_string(&path)
        .map(|c| c.contains("127.0.0.1:28842") || c.contains("api/agent-event"))
        .unwrap_or(false)
}

pub fn get_available_providers() -> Vec<ProviderConfig> {
    let claude_installed = is_claude_hook_installed();
    let claude_cli_found = claude_settings_path().map(|p| p.exists()).unwrap_or(false);

    let codex_installed = is_codex_hook_installed();
    let codex_found = codex_hooks_path().map(|p| p.parent().map(|d| d.exists()).unwrap_or(false)).unwrap_or(false);

    let agy_installed = is_agy_hook_installed();
    let agy_found = agy_settings_path()
        .map(|p| p.parent().map(|d| d.exists()).unwrap_or(false))
        .unwrap_or(false);

    vec![
        ProviderConfig {
            id: "claude_code".to_string(),
            name: "Claude Code".to_string(),
            enabled: true,
            hook_installed: claude_installed,
            status_summary: if claude_installed && is_claude_statusline_installed() {
                "Hooks + usage meter installed".to_string()
            } else if claude_installed && has_foreign_statusline() {
                "Hooks installed · usage meter off (custom statusLine in use)".to_string()
            } else if claude_installed {
                "Hooks installed · click Install Hooks to add usage meter".to_string()
            } else if claude_cli_found {
                "Ready to install hooks".to_string()
            } else {
                "Hooks supported via ~/.claude".to_string()
            },
        },
        ProviderConfig {
            id: "codex".to_string(),
            name: "OpenAI Codex CLI".to_string(),
            enabled: true,
            hook_installed: codex_installed,
            status_summary: if codex_installed {
                "Hooks installed · Listening for events".to_string()
            } else if codex_found {
                "Ready to install hooks".to_string()
            } else {
                "Hooks supported via ~/.codex".to_string()
            },
        },
        ProviderConfig {
            id: "agy".to_string(),
            name: "Antigravity".to_string(),
            enabled: true,
            hook_installed: agy_installed,
            status_summary: if agy_installed && is_agy_statusline_installed() {
                "Hooks, usage meter & live transcript monitor active".to_string()
            } else if agy_installed && has_foreign_agy_statusline() {
                "Hooks + transcript active · usage meter off (custom statusLine in use)".to_string()
            } else if agy_installed {
                "Hooks + live transcript active · click Install Hooks to add usage meter".to_string()
            } else if agy_found {
                "Live transcript active · click Install Hooks for CLI hooks + usage meter".to_string()
            } else {
                "Live transcript & hooks monitor (~/.gemini/antigravity)".to_string()
            },
        },
        ProviderConfig {
            id: "aider".to_string(),
            name: "Aider".to_string(),
            enabled: true,
            hook_installed: false,
            status_summary: "Uses --notifications-command webhook integration".to_string(),
        },
        ProviderConfig {
            id: "hermes".to_string(),
            name: "Hermes Agent".to_string(),
            enabled: true,
            hook_installed: is_hermes_webhook_installed(),
            status_summary: if is_hermes_webhook_installed() {
                "Outbound webhook installed · Listening for events".to_string()
            } else {
                "Enable via hooks.outbound in ~/.hermes/config.yaml".to_string()
            },
        },
        ProviderConfig {
            id: "custom".to_string(),
            name: "Custom / Webhook".to_string(),
            enabled: true,
            hook_installed: true,
            status_summary: "HTTP POST http://127.0.0.1:28842/api/agent-event".to_string(),
        },
    ]
}

// ---------------------------------------------------------------------------
// 10. Test Event Helpers (Immediate verification from settings UI)
// ---------------------------------------------------------------------------

pub fn inject_test_attention_session() {
    process_incoming_event(serde_json::json!({
        "session_id": "test-claude-session",
        "provider": "claude_code",
        "project": "orbit-launcher",
        "cwd": "E:\\File-Azis\\Coding\\project-grid-desktop",
        "hook_event_name": "Notification",
        "message": "Waiting for command approval: cargo build --release",
        "transcript_path": "transcript.jsonl"
    }));
}

#[allow(dead_code)]
pub fn inject_test_working_session() {
    process_incoming_event(serde_json::json!({
        "session_id": "test-codex-session",
        "provider": "codex",
        "project": "portfolio-site",
        "cwd": "C:\\Projects\\portfolio",
        "event": "PreToolUse",
        "tool": "Edit src/components/Header.tsx",
    }));
}

// ---------------------------------------------------------------------------
// 11. Plan / API Usage Meter (Claude Code & Antigravity `agy` statusline bridge)
// ---------------------------------------------------------------------------
//
// Both Claude Code and Antigravity CLI (`agy`) pipe a JSON snapshot to their
// `statusLine` command on refresh.
// - Claude Code: `rate_limits.five_hour` / `rate_limits.seven_day`
//   (`used_percentage`, `resets_at`) and `cost.total_cost_usd`.
// - Antigravity (`agy`): `quota.<bucket>` (`remaining_fraction`, `reset_time`,
//   `reset_in_seconds`), `context_window`, `model`, `agent_state`.
// Snapshots are stored per-provider in `USAGE` and persisted to `ai_usage.json`.

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct UsageWindow {
    pub used_percentage: f32,
    /// Epoch seconds.
    pub resets_at: Option<u64>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct UsageSnapshot {
    pub provider_id: String,
    pub provider_name: String,
    pub five_hour: Option<UsageWindow>,
    pub seven_day: Option<UsageWindow>,
    pub context_percent: Option<f32>,
    pub session_cost_usd: Option<f64>,
    pub model_name: String,
    pub project_name: String,
    /// Epoch seconds of the last statusline update.
    pub updated_at: u64,
}

impl UsageSnapshot {
    /// Subscription mode: plan rate-limit windows are known.
    pub fn has_plan_limits(&self) -> bool {
        self.five_hour.is_some() || self.seven_day.is_some()
    }
}

pub const STATUSLINE_COMMAND: &str = "curl.exe -s --max-time 2 -X POST http://127.0.0.1:28842/api/statusline -H \"Content-Type: application/json\" --data-binary @-";

/// (per-provider latest snapshots keyed by `provider_id`, epoch seconds of the last disk write)
static USAGE: OnceLock<Mutex<(HashMap<String, UsageSnapshot>, u64)>> = OnceLock::new();

fn usage_store_path() -> Option<PathBuf> {
    #[cfg(test)]
    {
        None
    }
    #[cfg(not(test))]
    {
        crate::cache::data_dir().map(|d| d.join("ai_usage.json"))
    }
}

fn usage_state() -> &'static Mutex<(HashMap<String, UsageSnapshot>, u64)> {
    USAGE.get_or_init(|| {
        let mut map = HashMap::new();
        let mut modified = false;
        if let Some(path) = usage_store_path() {
            if let Ok(text) = std::fs::read_to_string(&path) {
                if let Ok(loaded_map) = serde_json::from_str::<HashMap<String, UsageSnapshot>>(&text) {
                    map = loaded_map;
                } else if let Ok(single) = serde_json::from_str::<UsageSnapshot>(&text) {
                    if !single.provider_id.is_empty() {
                        map.insert(single.provider_id.clone(), single);
                    }
                }
            }
            // Migrate any legacy "gemini" usage entry into unified "agy" ("Antigravity")
            if let Some(mut legacy) = map.remove("gemini") {
                modified = true;
                let replace = map
                    .get("agy")
                    .map_or(true, |cur| legacy.updated_at > cur.updated_at);
                if replace {
                    legacy.provider_id = "agy".to_string();
                    legacy.provider_name = "Antigravity".to_string();
                    map.insert("agy".to_string(), legacy);
                }
            }
            // Drop known stale unit-test snapshot that previously polluted real ai_usage.json
            if let Some(agy) = map.get("agy") {
                if agy.updated_at == 1795779858
                    && agy.model_name == "Gemini 4 Neon"
                    && agy.project_name == "orbit"
                {
                    map.remove("agy");
                    modified = true;
                }
            }
            if modified {
                if let Ok(json) = serde_json::to_string(&map) {
                    let _ = std::fs::write(&path, json);
                }
            }
        }
        Mutex::new((map, 0))
    })
}

pub fn all_usage() -> Vec<UsageSnapshot> {
    let Ok(guard) = usage_state().lock() else {
        return Vec::new();
    };
    let mut list: Vec<UsageSnapshot> = guard.0.values().cloned().collect();
    list.sort_by(|a, b| a.provider_id.cmp(&b.provider_id));
    list
}

#[allow(dead_code)]
pub fn usage_for_provider(provider_id: &str) -> Option<UsageSnapshot> {
    usage_state()
        .lock()
        .ok()
        .and_then(|g| g.0.get(provider_id).cloned())
}

#[allow(dead_code)]
pub fn current_usage() -> Option<UsageSnapshot> {
    usage_state()
        .lock()
        .ok()
        .and_then(|g| g.0.values().max_by_key(|u| u.updated_at).cloned())
}

fn now_epoch_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// Days since 1970-01-01 for a proleptic Gregorian date.
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

/// Parses `YYYY-MM-DDTHH:MM:SS[.fff](Z|+HH:MM|-HH:MM)` into epoch seconds.
fn parse_iso8601(s: &str) -> Option<u64> {
    let s = s.trim();
    if s.len() < 19 || !s.is_ascii() {
        return None;
    }
    let num = |r: std::ops::Range<usize>| s.get(r)?.parse::<i64>().ok();
    let (y, mo, d) = (num(0..4)?, num(5..7)?, num(8..10)?);
    let (h, mi, se) = (num(11..13)?, num(14..16)?, num(17..19)?);
    let mut rest = &s[19..];
    if let Some(r) = rest.strip_prefix('.') {
        rest = r.trim_start_matches(|c: char| c.is_ascii_digit());
    }
    let offset = match rest {
        "" | "Z" | "z" => 0,
        r if r.len() >= 6 && (r.starts_with('+') || r.starts_with('-')) => {
            let oh = r.get(1..3)?.parse::<i64>().ok()?;
            let om = r.get(4..6)?.parse::<i64>().ok()?;
            let v = oh * 3600 + om * 60;
            if r.starts_with('-') { -v } else { v }
        }
        _ => return None,
    };
    let secs = days_from_civil(y, mo, d) * 86400 + h * 3600 + mi * 60 + se - offset;
    u64::try_from(secs).ok()
}

fn parse_epoch(v: &serde_json::Value) -> Option<u64> {
    match v {
        serde_json::Value::Number(n) => {
            let f = n.as_f64()?;
            if !f.is_finite() || f <= 0.0 {
                return None;
            }
            // Milliseconds when far beyond any plausible epoch-seconds value.
            Some(if f > 1e11 { (f / 1000.0) as u64 } else { f as u64 })
        }
        serde_json::Value::String(s) => s.trim().parse::<u64>().ok().or_else(|| parse_iso8601(s)),
        _ => None,
    }
}

fn parse_window(v: Option<&serde_json::Value>) -> Option<UsageWindow> {
    let v = v?;
    let pct = v
        .get("used_percentage")
        .or_else(|| v.get("utilization"))
        .and_then(|p| p.as_f64())?;
    Some(UsageWindow {
        used_percentage: (pct as f32).clamp(0.0, 100.0),
        resets_at: v.get("resets_at").and_then(parse_epoch),
    })
}

fn agy_model_family(model_name: &str) -> Option<&'static str> {
    let lower = model_name.to_ascii_lowercase();
    if lower.contains("claude")
        || lower.contains("gpt")
        || lower.contains("opus")
        || lower.contains("sonnet")
        || lower.contains("haiku")
        || lower.contains("o1")
        || lower.contains("o3")
        || lower.contains("o4")
    {
        Some("3p")
    } else if lower.contains("gemini") || lower.contains("orchestrator") {
        Some("gemini")
    } else {
        None
    }
}

fn parse_agy_quota_windows(
    quota: Option<&serde_json::Value>,
    model_name: &str,
    now: u64,
) -> (Option<UsageWindow>, Option<UsageWindow>) {
    let Some(obj) = quota.and_then(|q| q.as_object()) else {
        return (None, None);
    };
    let model_family = agy_model_family(model_name);

    let mut best_5h: Option<(bool, UsageWindow)> = None;
    let mut best_7d: Option<(bool, UsageWindow)> = None;

    let pick_better = |slot: &mut Option<(bool, UsageWindow)>, family_match: bool, win: UsageWindow| {
        let replace = match slot {
            None => true,
            Some((prev_match, prev_win)) => {
                (family_match && !*prev_match)
                    || (family_match == *prev_match && win.used_percentage > prev_win.used_percentage)
            }
        };
        if replace {
            *slot = Some((family_match, win));
        }
    };

    for (bucket_id, bval) in obj {
        if bval.get("disabled").and_then(|v| v.as_bool()).unwrap_or(false) {
            continue;
        }
        let used_pct = bval
            .get("used_percentage")
            .and_then(|v| v.as_f64())
            .or_else(|| {
                bval.get("remaining_fraction")
                    .and_then(|v| v.as_f64())
                    .map(|rf| (1.0 - rf) * 100.0)
            });
        let Some(used_pct) = used_pct else { continue };
        if !used_pct.is_finite() {
            continue;
        }
        let reset_secs = bval.get("reset_in_seconds").and_then(|v| v.as_u64());
        let resets_at = bval
            .get("reset_time")
            .or_else(|| bval.get("resets_at"))
            .and_then(parse_epoch)
            .or_else(|| reset_secs.filter(|&s| s > 0).map(|s| now + s));

        let win = UsageWindow {
            used_percentage: (used_pct as f32).clamp(0.0, 100.0),
            resets_at,
        };
        let lower = bucket_id.to_ascii_lowercase();
        let family_match = match model_family {
            Some("3p") => lower.contains("3p") || lower.contains("claude") || lower.contains("gpt"),
            Some("gemini") => lower.contains("gemini"),
            _ => false,
        };
        let is_weekly = lower.contains("week")
            || lower.contains("7d")
            || lower.contains("long")
            || reset_secs.map(|s| s > 86400).unwrap_or(false)
            || resets_at.map(|r| r.saturating_sub(now) > 86400).unwrap_or(false);

        if is_weekly {
            pick_better(&mut best_7d, family_match, win);
        } else {
            pick_better(&mut best_5h, family_match, win);
        }
    }

    (best_5h.map(|(_, w)| w), best_7d.map(|(_, w)| w))
}

#[cfg(test)]
fn parse_agy_cli_usage_json(
    val: &serde_json::Value,
    model_name: &str,
    now: u64,
) -> (Option<UsageWindow>, Option<UsageWindow>) {
    let Some(groups) = val
        .pointer("/command/data/groups")
        .or_else(|| val.pointer("/data/groups"))
        .or_else(|| val.get("groups"))
        .and_then(|v| v.as_array())
    else {
        return (None, None);
    };

    let base_model = model_name
        .split('(')
        .next()
        .unwrap_or(model_name)
        .trim()
        .to_ascii_lowercase();
    let family = agy_model_family(model_name);

    let mut chosen_group: Option<(u8, &serde_json::Value)> = None;
    for group in groups {
        let Some(buckets) = group.get("buckets").and_then(|b| b.as_array()) else {
            continue;
        };
        let has_active_bucket = buckets.iter().any(|b| {
            !b.get("disabled").and_then(|v| v.as_bool()).unwrap_or(false)
                && (b.get("used_percentage").and_then(|v| v.as_f64()).is_some()
                    || b.get("remaining_fraction").and_then(|v| v.as_f64()).is_some())
        });
        if !has_active_bucket {
            continue;
        }

        let g_name = group
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let g_desc = group
            .get("description")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let bucket_has = |needle: &str| {
            buckets.iter().any(|b| {
                b.get("id")
                    .and_then(|v| v.as_str())
                    .map_or(false, |id| id.to_ascii_lowercase().contains(needle))
            })
        };

        let priority = if !base_model.is_empty() && g_desc.contains(&base_model) {
            3
        } else {
            match family {
                Some("3p") if g_name.contains("claude") || g_name.contains("gpt") || bucket_has("3p") || bucket_has("claude") => 2,
                Some("gemini") if g_name.contains("gemini") || bucket_has("gemini") => 2,
                None if g_name.contains("gemini") || bucket_has("gemini") => 1,
                _ => 0,
            }
        };

        if chosen_group.map_or(true, |(best_prio, _)| priority > best_prio) {
            chosen_group = Some((priority, group));
        }
    }

    let Some((_, group)) = chosen_group else {
        return (None, None);
    };
    let Some(buckets) = group.get("buckets").and_then(|b| b.as_array()) else {
        return (None, None);
    };

    let mut five_hour: Option<UsageWindow> = None;
    let mut seven_day: Option<UsageWindow> = None;

    for b in buckets {
        if b.get("disabled").and_then(|v| v.as_bool()).unwrap_or(false) {
            continue;
        }
        let used_pct = b
            .get("used_percentage")
            .and_then(|v| v.as_f64())
            .or_else(|| {
                b.get("remaining_fraction")
                    .and_then(|v| v.as_f64())
                    .map(|rf| (1.0 - rf) * 100.0)
            });
        let Some(used_pct) = used_pct else { continue };
        if !used_pct.is_finite() {
            continue;
        }
        let reset_secs = b.get("reset_in_seconds").and_then(|v| v.as_u64());
        let resets_at = b
            .get("reset_time")
            .or_else(|| b.get("resets_at"))
            .and_then(parse_epoch)
            .or_else(|| reset_secs.filter(|&s| s > 0).map(|s| now + s));

        let win = UsageWindow {
            used_percentage: (used_pct as f32).clamp(0.0, 100.0),
            resets_at,
        };

        let window_str = b
            .get("window")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let id_str = b
            .get("id")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let name_str = b
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_ascii_lowercase();

        let is_weekly = if window_str == "weekly" || window_str == "7d" {
            true
        } else if window_str == "5h" || window_str == "five_hour" {
            false
        } else {
            id_str.contains("week")
                || id_str.contains("7d")
                || id_str.contains("long")
                || name_str.contains("week")
                || resets_at.map(|r| r.saturating_sub(now) > 86400).unwrap_or(false)
        };

        let slot = if is_weekly { &mut seven_day } else { &mut five_hour };
        if slot
            .as_ref()
            .map_or(true, |prev| win.used_percentage > prev.used_percentage)
        {
            *slot = Some(win);
        }
    }

    (five_hour, seven_day)
}

#[cfg(test)]
fn update_agy_cli_quota_usage(
    five_hour: Option<UsageWindow>,
    seven_day: Option<UsageWindow>,
    fetched_at: u64,
) -> bool {
    if five_hour.is_none() && seven_day.is_none() {
        return false;
    }
    let now = now_epoch_secs();
    let Ok(mut guard) = usage_state().lock() else {
        return false;
    };
    let prev = guard.0.get("agy").cloned();
    let mut snap = prev.clone().unwrap_or_else(|| UsageSnapshot {
        provider_id: "agy".to_string(),
        provider_name: "Antigravity".to_string(),
        ..Default::default()
    });
    snap.provider_id = "agy".to_string();
    snap.provider_name = "Antigravity".to_string();

    let keep_unexpired = |new: Option<UsageWindow>, old: Option<&UsageWindow>| {
        new.or_else(|| {
            old.filter(|w| w.resets_at.map_or(true, |r| r > fetched_at))
                .cloned()
        })
    };
    snap.five_hour = keep_unexpired(five_hour, prev.as_ref().and_then(|p| p.five_hour.as_ref()));
    snap.seven_day = keep_unexpired(seven_day, prev.as_ref().and_then(|p| p.seven_day.as_ref()));
    snap.updated_at = fetched_at.max(prev.as_ref().map_or(0, |p| p.updated_at));

    let changed = prev.as_ref().map_or(true, |p| {
        p.five_hour != snap.five_hour
            || p.seven_day != snap.seven_day
            || p.updated_at != snap.updated_at
    });
    let last_write = guard.1;
    guard.0.insert("agy".to_string(), snap);
    let write = changed || now.saturating_sub(last_write) >= 60;
    if write {
        guard.1 = now;
    }
    let snapshot_json = if write {
        serde_json::to_string(&guard.0).ok()
    } else {
        None
    };
    drop(guard);

    if let (Some(path), Some(json)) = (usage_store_path(), snapshot_json) {
        let _ = std::fs::write(path, json);
    }
    if changed {
        mark_dirty();
    }
    changed
}

/// Effective percentage: a window whose reset time has passed is empty again.
pub fn window_percent(w: &UsageWindow, now: u64) -> f32 {
    match w.resets_at {
        Some(r) if r <= now => 0.0,
        _ => w.used_percentage,
    }
}

/// Compact duration, e.g. `2h 13m`, `3d 4h`, `45m`.
pub fn format_duration_short(secs: u64) -> String {
    let (d, h, m) = (secs / 86400, (secs % 86400) / 3600, (secs % 3600) / 60);
    if d > 0 {
        format!("{d}d {h}h")
    } else if h > 0 {
        format!("{h}h {m}m")
    } else {
        format!("{}m", m.max(1))
    }
}

fn statusline_text(snap: &UsageSnapshot, now: u64) -> String {
    let mut parts: Vec<String> = Vec::new();
    if !snap.model_name.is_empty() {
        parts.push(snap.model_name.clone());
    }
    if snap.has_plan_limits() {
        if let Some(w) = &snap.five_hour {
            let mut s = format!("5h {:.0}%", window_percent(w, now));
            if let Some(r) = w.resets_at.filter(|r| *r > now) {
                s.push_str(&format!(" ({})", format_duration_short(r - now)));
            }
            parts.push(s);
        }
        if let Some(w) = &snap.seven_day {
            parts.push(format!("7d {:.0}%", window_percent(w, now)));
        }
    } else if let Some(c) = snap.session_cost_usd {
        parts.push(format!("${c:.2}"));
    }
    if let Some(c) = snap.context_percent {
        parts.push(format!("ctx {c:.0}%"));
    }
    parts.join(" · ")
}

/// Ingests one Claude Code statusline payload; returns the status text.
#[allow(dead_code)]
pub fn process_statusline(val: &serde_json::Value) -> String {
    process_statusline_with_hint(val, None)
}

/// Ingests one Claude Code or Antigravity (`agy`) statusline payload; returns the status text.
pub fn process_statusline_with_hint(val: &serde_json::Value, provider_hint: Option<&str>) -> String {
    let now = now_epoch_secs();
    let is_agy = provider_hint
        .map(|h| h.eq_ignore_ascii_case("agy") || h.to_ascii_lowercase().contains("antigravity"))
        .unwrap_or(false)
        || val
            .get("product")
            .and_then(|v| v.as_str())
            .map(|s| s.eq_ignore_ascii_case("antigravity"))
            .unwrap_or(false)
        || val.get("quota").is_some()
        || val.get("agent_state").is_some()
        || val.get("conversation_id").is_some()
        || val
            .get("transcript_path")
            .and_then(|v| v.as_str())
            .map(|s| s.to_ascii_lowercase().contains("antigravity-cli"))
            .unwrap_or(false);

    let (provider_id, provider_name) = if is_agy {
        ("agy", "Antigravity")
    } else {
        ("claude_code", "Claude Code")
    };

    let model_name = val
        .pointer("/model/display_name")
        .or_else(|| val.pointer("/model/id"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();

    let has_fresh_limits = if is_agy {
        val.get("quota")
            .and_then(|q| q.as_object())
            .map_or(false, |o| !o.is_empty())
    } else {
        val.get("rate_limits")
            .and_then(|r| r.as_object())
            .map_or(false, |o| !o.is_empty())
    };

    let (five_hour, seven_day) = if is_agy {
        parse_agy_quota_windows(val.get("quota"), &model_name, now)
    } else {
        let rl = val.get("rate_limits");
        (
            parse_window(rl.and_then(|r| r.get("five_hour"))),
            parse_window(rl.and_then(|r| r.get("seven_day"))),
        )
    };
    let context_percent = val
        .pointer("/context_window/used_percentage")
        .and_then(|v| v.as_f64())
        .or_else(|| {
            val.pointer("/context_window/remaining_percentage")
                .and_then(|v| v.as_f64())
                .map(|rem| 100.0 - rem)
        })
        .map(|v| (v as f32).clamp(0.0, 100.0));

    let project_dir = val
        .pointer("/workspace/project_dir")
        .or_else(|| val.pointer("/workspace/current_dir"))
        .or_else(|| val.get("cwd"))
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let project_name = Path::new(project_dir)
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();

    let mut guard = match usage_state().lock() {
        Ok(g) => g,
        Err(_) => return String::new(),
    };
    let prev = guard.0.get(provider_id).cloned();

    // `rate_limits` / `quota` may be omitted on early ticks; keep the last known
    // (unexpired) windows only when the payload didn't carry fresh limit data.
    let keep = |new: Option<UsageWindow>, old: Option<&UsageWindow>| {
        new.or_else(|| old.filter(|w| w.resets_at.map_or(true, |r| r > now)).cloned())
    };
    let snap = UsageSnapshot {
        provider_id: provider_id.to_string(),
        provider_name: provider_name.to_string(),
        five_hour: if has_fresh_limits {
            five_hour
        } else {
            keep(five_hour, prev.as_ref().and_then(|p| p.five_hour.as_ref()))
        },
        seven_day: if has_fresh_limits {
            seven_day
        } else {
            keep(seven_day, prev.as_ref().and_then(|p| p.seven_day.as_ref()))
        },
        context_percent,
        session_cost_usd: val
            .pointer("/cost/total_cost_usd")
            .or_else(|| val.pointer("/cost/total_usd"))
            .and_then(|v| v.as_f64()),
        model_name,
        project_name: project_name.clone(),
        updated_at: now,
    };

    let changed = prev.as_ref().map_or(true, |p| {
        p.five_hour != snap.five_hour
            || p.seven_day != snap.seven_day
            || p.context_percent != snap.context_percent
            || p.session_cost_usd != snap.session_cost_usd
            || p.model_name != snap.model_name
            || p.project_name != snap.project_name
    });

    let text = statusline_text(&snap, now);
    let last_write = guard.1;
    guard.0.insert(provider_id.to_string(), snap.clone());
    let write = changed || now.saturating_sub(last_write) >= 60;
    if write {
        guard.1 = now;
    }
    let snapshot_json = if write {
        serde_json::to_string(&guard.0).ok()
    } else {
        None
    };
    drop(guard);
    if let (Some(path), Some(json)) = (usage_store_path(), snapshot_json) {
        let _ = std::fs::write(path, json);
    }

    let mut session_changed = false;
    if is_agy {
        if let Some(agent_state) = val.get("agent_state").and_then(|v| v.as_str()) {
            let sid = val
                .get("conversation_id")
                .or_else(|| val.get("session_id"))
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
                .unwrap_or_else(|| {
                    if !project_name.is_empty() {
                        format!("agy-sl-{}", project_name)
                    } else {
                        "agy-default".to_string()
                    }
                });
            let st = AgentStatus::from_str(agent_state);
            let activity = match st {
                AgentStatus::Idle => "Ready for instructions",
                AgentStatus::Thinking => "Thinking / Reviewing...",
                AgentStatus::Working => "Agent working...",
                AgentStatus::Error => "Agent encountered an error",
                AgentStatus::NeedsInput => "Waiting for input",
                AgentStatus::Completed => "Session finished.",
                AgentStatus::Unknown => "Agent active",
            };
            let svc = get_service();
            let mut sguard = svc.lock().unwrap();
            if !sguard.disabled_providers.contains("agy") {
                let duplicate_key = format!("agy-{sid}");
                if sguard.sessions.remove(&duplicate_key).is_some() {
                    session_changed = true;
                }
                let allow_update = sguard
                    .sessions
                    .get(&sid)
                    .map_or(true, |prev_s| now.saturating_sub(prev_s.last_update) >= 3);
                if allow_update {
                    let pname = if project_name.is_empty() {
                        "workspace".to_string()
                    } else {
                        project_name
                    };
                    let entry = sguard.sessions.entry(sid.clone()).or_insert_with(|| AgentSession {
                        id: sid,
                        provider_id: "agy".to_string(),
                        provider_name: "Antigravity".to_string(),
                        project_name: pname.clone(),
                        working_dir: project_dir.to_string(),
                        status: st,
                        activity: activity.to_string(),
                        start_time: now,
                        last_update: now,
                        needs_attention: st == AgentStatus::NeedsInput || st == AgentStatus::Error,
                        attention_reason: String::new(),
                        pid: None,
                        transcript_path: val
                            .get("transcript_path")
                            .and_then(|v| v.as_str())
                            .map(|s| s.to_string()),
                        origin_pids: Vec::new(),
                        completed_at: None,
                    });
                    if entry.status != st || entry.activity != activity {
                        session_changed = true;
                    }
                    entry.status = st;
                    entry.activity = activity.to_string();
                    entry.last_update = now;
                    if !project_dir.is_empty() {
                        entry.working_dir = project_dir.to_string();
                        entry.project_name = pname;
                    }
                }
            }
        }
    }

    if changed || session_changed {
        mark_dirty();
    }
    text
}

fn claude_statusline_value() -> Option<serde_json::Value> {
    let path = claude_settings_path()?;
    let content = std::fs::read_to_string(path).ok()?;
    serde_json::from_str::<serde_json::Value>(&content).ok()?.get("statusLine").cloned()
}

fn is_orbit_statusline(v: &serde_json::Value) -> bool {
    v.get("command").and_then(|c| c.as_str()).map_or(false, |c| c.contains("127.0.0.1:28842"))
}

pub fn is_claude_statusline_installed() -> bool {
    claude_statusline_value().map_or(false, |v| is_orbit_statusline(&v))
}

/// Whether `~/.claude/settings.json` already has a statusLine that is not ours.
pub fn has_foreign_statusline() -> bool {
    claude_statusline_value().map_or(false, |v| !v.is_null() && !is_orbit_statusline(&v))
}

#[cfg(test)]
mod usage_tests {
    use super::*;

    #[test]
    fn claude_notification_classification() {
        let n = |t: &str| serde_json::json!({ "notification_type": t });
        assert_eq!(claude_notification_needs_attention(&n("permission_prompt"), "Claude needs your permission to use Bash"), Some(true));
        assert_eq!(claude_notification_needs_attention(&n("elicitation_dialog"), "x"), Some(true));
        assert_eq!(claude_notification_needs_attention(&n("idle_prompt"), "Claude is waiting for your input"), Some(false));
        assert_eq!(claude_notification_needs_attention(&n("auth_success"), "Logged in"), None);
        let none = serde_json::json!({});
        assert_eq!(claude_notification_needs_attention(&none, "Claude is waiting for your input"), Some(false));
        assert_eq!(claude_notification_needs_attention(&none, "Claude needs your permission to use Bash"), Some(true));
    }

    #[test]
    fn iso8601_parsing() {
        assert_eq!(parse_iso8601("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(parse_iso8601("2026-11-13T07:30:00Z"), Some(1794555000));
        assert_eq!(parse_iso8601("2026-11-13T14:30:00.123+07:00"), Some(1794555000));
    }

    #[test]
    fn epoch_parsing_and_windows() {
        let w = parse_window(Some(&serde_json::json!({"used_percentage": 42.5, "resets_at": 1794555000}))).unwrap();
        assert_eq!(w.resets_at, Some(1794555000));
        assert_eq!(window_percent(&w, 1794554000), 42.5);
        assert_eq!(window_percent(&w, 1794555000), 0.0);
        assert_eq!(parse_epoch(&serde_json::json!(1794555000123u64)), Some(1794555000));
        assert_eq!(format_duration_short(2 * 3600 + 13 * 60), "2h 13m");
        assert_eq!(format_duration_short(3 * 86400 + 4 * 3600), "3d 4h");
    }

    #[test]
    fn agy_hook_classification_and_normalization() {
        let sid = format!("agy-unit-{}", std::process::id());
        // Even with Gemini/Claude modelName, agy protojson payload must stay "agy".
        process_incoming_event(serde_json::json!({
            "hookEventName": "PreToolUse",
            "conversationId": &sid,
            "modelName": "gemini-4-neon-medium",
            "cwd": "E:\\File-Azis\\Coding\\orbit",
            "toolCall": {
                "id": "toolu_1",
                "name": "run_command",
                "args": { "CommandLine": "cargo test" }
            }
        }));
        {
            let svc = get_service();
            let guard = svc.lock().unwrap();
            let sess = guard.sessions.get(&sid).expect("agy session created");
            assert_eq!(sess.provider_id, "agy");
            assert_eq!(sess.provider_name, "Antigravity");
            assert_eq!(sess.status, AgentStatus::Working);
            assert!(sess.activity.contains("run_command"));
            assert!(!sess.needs_attention);
        }

        // ask_question triggers NeedsInput attention state.
        process_incoming_event(serde_json::json!({
            "hookEventName": "PreToolUse",
            "conversationId": &sid,
            "toolCall": { "name": "ask_question", "args": {} }
        }));
        {
            let svc = get_service();
            let guard = svc.lock().unwrap();
            let sess = guard.sessions.get(&sid).unwrap();
            assert_eq!(sess.status, AgentStatus::NeedsInput);
            assert!(sess.needs_attention);
        }

        // Normal Stop returns to Idle.
        process_incoming_event(serde_json::json!({
            "hookEventName": "Stop",
            "conversationId": &sid,
            "terminationReason": "NO_TOOL_CALL"
        }));
        {
            let svc = get_service();
            let guard = svc.lock().unwrap();
            let sess = guard.sessions.get(&sid).unwrap();
            assert_eq!(sess.status, AgentStatus::Idle);
            assert!(!sess.needs_attention);
        }

        // Stop with ERROR transitions to Error.
        process_incoming_event(serde_json::json!({
            "hookEventName": "Stop",
            "conversationId": &sid,
            "terminationReason": "ERROR",
            "error": "Quota exceeded"
        }));
        {
            let svc = get_service();
            let guard = svc.lock().unwrap();
            let sess = guard.sessions.get(&sid).unwrap();
            assert_eq!(sess.status, AgentStatus::Error);
            assert_eq!(sess.activity, "Quota exceeded");
        }
        dismiss_session(&sid);
    }

    static TEST_USAGE_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn agy_statusline_quota_and_multi_provider_usage() {
        let _lock = TEST_USAGE_LOCK.lock().unwrap();
        // 1. Ingest Claude Code usage
        let _ = process_statusline(&serde_json::json!({
            "model": { "display_name": "Claude Opus" },
            "rate_limits": {
                "five_hour": { "used_percentage": 22.0, "resets_at": 1894555000 },
                "seven_day": { "used_percentage": 11.0, "resets_at": 1894955000 }
            },
            "context_window": { "used_percentage": 35.0 }
        }));

        // 2. Ingest Antigravity CLI (agy) usage with quota buckets
        let text = process_statusline_with_hint(
            &serde_json::json!({
                "cwd": "/home/user/orbit",
                "conversation_id": format!("agy-sl-test-{}", std::process::id()),
                "model": { "id": "gemini-4-neon-medium", "display_name": "Gemini 4 Neon" },
                "context_window": { "used_percentage": 14.5, "remaining_percentage": 85.5 },
                "quota": {
                    "gemini-5h": { "remaining_fraction": 0.75, "reset_in_seconds": 3600 },
                    "gemini-weekly": { "remaining_fraction": 0.90, "reset_in_seconds": 400000 }
                }
            }),
            Some("agy"),
        );
        assert!(text.contains("Gemini 4 Neon"));

        let all = all_usage();
        let claude = all.iter().find(|u| u.provider_id == "claude_code").expect("claude usage kept");
        let agy = all.iter().find(|u| u.provider_id == "agy").expect("agy usage stored");
        assert!((claude.five_hour.as_ref().unwrap().used_percentage - 22.0).abs() < 0.01);
        assert!((agy.five_hour.as_ref().unwrap().used_percentage - 25.0).abs() < 0.01);
        assert!((agy.seven_day.as_ref().unwrap().used_percentage - 10.0).abs() < 0.01);
        assert!((agy.context_percent.unwrap() - 14.5).abs() < 0.01);
    }

    #[test]
    fn agy_hook_install_and_uninstall_roundtrip() {
        let dir = std::env::temp_dir().join(format!("orbit_agy_hook_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let hooks_path = dir.join("hooks.json");
        let settings_path = dir.join("settings.json");

        std::fs::write(
            &hooks_path,
            r#"{"user-lint": {"PostToolUse": [{"matcher": "run_command", "hooks": [{"type": "command", "command": "./lint.sh"}]}]}}"#,
        )
        .unwrap();

        // Case A: foreign statusLine must NOT be overwritten
        std::fs::write(
            &settings_path,
            r#"{"statusLine": {"type": "command", "command": "~/.gemini/antigravity-cli/custom.sh"}}"#,
        )
        .unwrap();
        install_agy_hook_at(&hooks_path, &settings_path).unwrap();
        assert!(is_agy_hook_installed_at(&hooks_path));
        let hooks_json: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&hooks_path).unwrap()).unwrap();
        assert!(hooks_json.get("user-lint").is_some(), "existing user hook preserved");
        assert!(hooks_json.get("orbit-ai-monitor").is_some());
        assert!(
            hooks_json["orbit-ai-monitor"].get("PreToolUse").is_none(),
            "orbit-ai-monitor must never install blocking PreToolUse hook"
        );
        let settings_json: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&settings_path).unwrap()).unwrap();
        assert_eq!(
            settings_json["statusLine"]["command"].as_str(),
            Some("~/.gemini/antigravity-cli/custom.sh")
        );

        // Case B: empty settings gets Orbit statusLine installed and cleanly uninstalled
        std::fs::write(&settings_path, "{}").unwrap();
        install_agy_hook_at(&hooks_path, &settings_path).unwrap();
        let sl = agy_statusline_value_at(&settings_path).unwrap();
        assert!(is_orbit_statusline(&sl));

        uninstall_agy_hook_at(&hooks_path, &settings_path).unwrap();
        assert!(!is_agy_hook_installed_at(&hooks_path));
        assert!(agy_statusline_value_at(&settings_path).is_none());
        let hooks_after: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&hooks_path).unwrap()).unwrap();
        assert!(hooks_after.get("user-lint").is_some(), "user hook preserved after uninstall");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn chunked_body_decoding_and_test_store_isolation() {
        assert!(usage_store_path().is_none(), "tests must not write real ai_usage.json");

        let single = b"b\r\n{\"ok\":true}\r\n0\r\n\r\n";
        assert_eq!(decode_chunked_body(single).as_deref(), Some(b"{\"ok\":true}".as_slice()));

        let multi = b"7;ext=1\r\n{\"a\":1,\r\n6\r\n\"b\":2}\r\n0\r\n\r\n";
        assert_eq!(decode_chunked_body(multi).as_deref(), Some(b"{\"a\":1,\"b\":2}".as_slice()));
    }

    #[test]
    fn agy_official_statusline_payload_and_disabled_bucket() {
        let _lock = TEST_USAGE_LOCK.lock().unwrap();
        if let Ok(mut g) = usage_state().lock() {
            g.0.remove("agy");
        }
        let text = process_statusline_with_hint(
            &serde_json::json!({
                "cwd": "E:\\File-Azis\\Coding\\orbit",
                "product": "antigravity",
                "model": { "id": "Gemini 4 Argon (Medium)", "display_name": "Gemini 4 Argon (Medium)" },
                "context_window": { "used_percentage": 14.24, "remaining_percentage": 85.76 },
                "quota": {
                    "gemini-5h": { "remaining_fraction": 0.1, "reset_in_seconds": 1200, "disabled": true },
                    "gemini-weekly": { "remaining_fraction": 0.9378, "reset_time": "2099-07-06T07:50:32Z", "reset_in_seconds": 560580 }
                },
                "cost": { "total_usd": 0.4213, "subagent_usd": 0.0, "estimated": false }
            }),
            None,
        );
        assert!(text.contains("Gemini 4 Argon (Medium)"));

        let agy = usage_for_provider("agy").expect("agy usage stored");
        // Disabled 5h bucket should be skipped, and weekly-only quota + cost.total_usd should be kept.
        assert!(agy.five_hour.is_none());
        assert!((agy.seven_day.as_ref().unwrap().used_percentage - 6.22).abs() < 0.05);
        assert_eq!(agy.session_cost_usd, Some(0.4213));

        // Subsequent fresh payload with updated quota values must update immediately without sticking at old values.
        let _ = process_statusline_with_hint(
            &serde_json::json!({
                "product": "antigravity",
                "model": { "id": "Gemini 4 Neon", "display_name": "Gemini 4 Neon" },
                "quota": {
                    "gemini-5h": { "remaining_fraction": 0.42, "reset_in_seconds": 7200 },
                    "gemini-weekly": { "remaining_fraction": 0.70, "reset_in_seconds": 300000 }
                }
            }),
            Some("agy"),
        );
        let updated = usage_for_provider("agy").expect("agy usage updated");
        assert!((updated.five_hour.as_ref().unwrap().used_percentage - 58.0).abs() < 0.1);
        assert!((updated.seven_day.as_ref().unwrap().used_percentage - 30.0).abs() < 0.1);
    }

    #[test]
    fn unified_antigravity_provider_and_multi_prompt_responses() {
        assert_eq!(canonical_provider_id("gemini"), "agy");
        assert_eq!(canonical_provider_id("Antigravity"), "agy");
        let providers = get_available_providers();
        assert!(providers.iter().any(|p| p.id == "agy" && p.name == "Antigravity"));
        assert!(!providers.iter().any(|p| p.id == "gemini"));

        set_notch_enabled(true);
        assert!(is_notch_enabled());

        let sid1 = format!("test-prompt-1-{}", std::process::id());
        let sid2 = format!("test-prompt-2-{}", std::process::id());

        process_incoming_event(serde_json::json!({
            "session_id": &sid1,
            "provider": "gemini",
            "status": "needs_input",
            "is_test": true,
            "prompt_kind": "question",
            "title": "[Test] Clarification Needed",
            "question": "Which target should Orbit build?",
            "options": ["Release", "Debug"]
        }));
        process_incoming_event(serde_json::json!({
            "session_id": &sid2,
            "provider": "claude_code",
            "hook_event_name": "Notification",
            "notification_type": "permission_prompt",
            "message": "Allow running cargo check?",
            "is_test": true
        }));

        let prompts = get_pending_prompts();
        let p1 = prompts.iter().find(|p| p.session_id == sid1).expect("first prompt active");
        let p2 = prompts.iter().find(|p| p.session_id == sid2).expect("second prompt active");
        assert_eq!(p1.provider_id, "agy");
        assert_eq!(p1.provider_name, "Antigravity");
        assert_eq!(p1.options, vec!["Release".to_string(), "Debug".to_string()]);
        assert_eq!(p2.kind, "approval");
        assert_eq!(p2.options, vec!["Yes, allow".to_string(), "No, deny".to_string()]);

        // Replying to a test prompt removes it and does not emit any Answer notification
        let p1_id = p1.id.clone();
        assert!(respond_to_prompt(&p1_id, "Release"));
        let remaining = get_pending_prompts();
        assert!(remaining.iter().all(|p| p.id != p1_id));
        assert!(remaining.iter().any(|p| p.session_id == sid2));

        let notifs = take_pending_notifications();
        assert!(notifs.iter().any(|n| n.kind == AiNotificationKind::Attention && n.session_id == sid1));
        assert!(notifs.iter().any(|n| n.kind == AiNotificationKind::Activity && n.title == "Test reply delivered"));

        clear_pending_prompts();
        set_notch_enabled(false);
    }

    #[test]
    fn antigravity_transcript_usage_extraction_and_update() {
        let _lock = TEST_USAGE_LOCK.lock().unwrap();
        if let Ok(mut g) = usage_state().lock() {
            g.0.remove("agy");
        }
        let path = std::env::temp_dir().join(format!("orbit_agy_transcript_{}.jsonl", std::process::id()));
        std::fs::write(
            &path,
            "{\"type\":\"USER_INPUT\",\"content\":\"hi\"}\n{\"type\":\"PLANNER_RESPONSE\",\"model\":\"gemini-4-neon-medium\",\"input_tokens\":50000,\"cache_read_tokens\":159715,\"output_tokens\":2000,\"created_at\":\"2026-11-28T10:30:00Z\"}\n",
        )
        .unwrap();

        let (model, ctx_pct, ts) = extract_antigravity_transcript_usage(&path).expect("usage extracted");
        assert_eq!(model, "Gemini 4 Neon (Medium)");
        assert!((ctx_pct - 20.19).abs() < 0.1);
        assert!(ts > 0);

        update_agy_transcript_usage(&model, ctx_pct, "orbit", ts);
        let snap = usage_for_provider("agy").expect("agy usage stored from transcript");
        assert_eq!(snap.model_name, "Gemini 4 Neon (Medium)");
        assert!((snap.context_percent.unwrap() - 20.19).abs() < 0.1);

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn agy_cli_usage_json_parsing_and_snapshot_merge() {
        let _lock = TEST_USAGE_LOCK.lock().unwrap();
        if let Ok(mut g) = usage_state().lock() {
            g.0.remove("agy");
        }

        let payload = serde_json::json!({
            "status": "SUCCESS",
            "command": {
                "name": "usage",
                "data": {
                    "groups": [
                        {
                            "name": "Gemini Models",
                            "description": "Models within this group: Gemini 4 Neon, Gemini 4 Carbon, Orchestrator (Neon)",
                            "buckets": [
                                {
                                    "id": "gemini-weekly",
                                    "name": "Weekly Limit Remaining",
                                    "window": "weekly",
                                    "remaining_fraction": 0.81,
                                    "reset_time": "2099-12-11T09:05:05Z"
                                },
                                {
                                    "id": "gemini-5h",
                                    "name": "Five Hour Limit Remaining",
                                    "window": "5h",
                                    "remaining_fraction": 0.79,
                                    "reset_time": "2099-12-05T09:43:28Z"
                                }
                            ]
                        },
                        {
                            "name": "Claude and GPT models",
                            "description": "Models within this group: Claude Opus 5.5, Claude Sonnet 5.5",
                            "buckets": [
                                {
                                    "id": "3p-weekly",
                                    "name": "Weekly Limit Remaining",
                                    "window": "weekly",
                                    "remaining_fraction": 0.33,
                                    "reset_time": "2099-12-11T09:03:41Z"
                                },
                                {
                                    "id": "3p-5h",
                                    "name": "Five Hour Limit Remaining",
                                    "window": "5h",
                                    "remaining_fraction": 0.96,
                                    "reset_time": "2099-12-05T10:21:53Z"
                                }
                            ]
                        }
                    ]
                }
            }
        });

        let now = 1_796_448_000;
        let (g5, g7) = parse_agy_cli_usage_json(&payload, "Gemini 4 Neon (Medium)", now);
        assert!((g5.as_ref().unwrap().used_percentage - 21.0).abs() < 0.05);
        assert!((g7.as_ref().unwrap().used_percentage - 19.0).abs() < 0.05);
        assert!(g5.as_ref().unwrap().resets_at.is_some());
        assert!(g7.as_ref().unwrap().resets_at.is_some());

        let (o5, o7) = parse_agy_cli_usage_json(&payload, "Orchestrator (Neon)", now);
        assert!((o5.unwrap().used_percentage - 21.0).abs() < 0.05);
        assert!((o7.unwrap().used_percentage - 19.0).abs() < 0.05);

        let (c5, c7) = parse_agy_cli_usage_json(&payload, "Claude Opus 5.5", now);
        assert!((c5.unwrap().used_percentage - 4.0).abs() < 0.05);
        assert!((c7.unwrap().used_percentage - 67.0).abs() < 0.05);

        let (d5, d7) = parse_agy_cli_usage_json(&payload, "", now);
        assert!((d5.unwrap().used_percentage - 21.0).abs() < 0.05);
        assert!((d7.unwrap().used_percentage - 19.0).abs() < 0.05);

        // Merge into existing transcript usage without losing context_percent or model_name
        update_agy_transcript_usage("Gemini 4 Neon (Medium)", 14.5, "orbit", now);
        assert!(update_agy_cli_quota_usage(g5, g7, now + 5));
        let snap = usage_for_provider("agy").expect("agy usage present");
        assert!(snap.has_plan_limits());
        assert_eq!(snap.model_name, "Gemini 4 Neon (Medium)");
        assert!((snap.context_percent.unwrap() - 14.5).abs() < 0.05);
        assert!((snap.five_hour.unwrap().used_percentage - 21.0).abs() < 0.05);
        assert!((snap.seven_day.unwrap().used_percentage - 19.0).abs() < 0.05);

        // Also verify statusline quota matcher handles 3p-* buckets for Claude models
        let sl_quota = serde_json::json!({
            "gemini-5h": { "remaining_fraction": 0.90, "reset_in_seconds": 3600 },
            "gemini-weekly": { "remaining_fraction": 0.80, "reset_in_seconds": 200000 },
            "3p-5h": { "remaining_fraction": 0.50, "reset_in_seconds": 3600 },
            "3p-weekly": { "remaining_fraction": 0.30, "reset_in_seconds": 200000 }
        });
        let (sq5, sq7) = parse_agy_quota_windows(Some(&sl_quota), "Claude Sonnet 5.5", now);
        assert!((sq5.unwrap().used_percentage - 50.0).abs() < 0.05);
        assert!((sq7.unwrap().used_percentage - 70.0).abs() < 0.05);
    }
}
