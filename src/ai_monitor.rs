//! Live AI Agent Monitor Shared Service.
//!
//! Provides a unified, lightweight, event-driven background service that:
//! - Listens on local HTTP port 28842 (`/api/agent-event`) for lifecycle events.
//! - Integrates with Claude Code, OpenAI Codex CLI, Gemini CLI, Aider, and custom tools.
//! - Normalizes incoming events into a shared `AgentSession` model.
//! - Dispatches native Windows notifications when an agent requires human attention/approval.
//! - Provides an `Open Session` action to activate the terminal window or working directory.
//! - Manages safe, non-destructive Claude Code hook installation & removal.

use std::collections::{HashMap, HashSet};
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
            "thinking" | "processing" | "generating" | "model" => Self::Thinking,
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

// ---------------------------------------------------------------------------
// 2. Shared Monitoring Service State
// ---------------------------------------------------------------------------

pub struct AiMonitorService {
    pub sessions: HashMap<String, AgentSession>,
    pub notified_requests: HashSet<String>,
    pub disabled_providers: HashSet<String>,
    pub port: u16,
    pub dirty: bool,
}

static SERVICE: OnceLock<Arc<Mutex<AiMonitorService>>> = OnceLock::new();
static DIRTY_FLAG: AtomicBool = AtomicBool::new(false);

pub fn get_service() -> Arc<Mutex<AiMonitorService>> {
    SERVICE
        .get_or_init(|| {
            Arc::new(Mutex::new(AiMonitorService {
                sessions: HashMap::new(),
                notified_requests: HashSet::new(),
                disabled_providers: HashSet::new(),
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
        guard.disabled_providers.insert(d.to_ascii_lowercase());
    }
    let disabled_set = guard.disabled_providers.clone();
    // Remove any active sessions that belong to currently disabled providers
    guard.sessions.retain(|_, s| {
        !disabled_set.contains(&s.provider_id.to_ascii_lowercase())
    });
    guard.dirty = true;
    mark_dirty();
}

pub fn set_provider_enabled(provider_id: &str, enabled: bool) {
    let pid = provider_id.to_ascii_lowercase();
    let svc = get_service();
    let mut guard = svc.lock().unwrap();
    if enabled {
        guard.disabled_providers.remove(&pid);
    } else {
        guard.disabled_providers.insert(pid.clone());
        guard.sessions.retain(|_, s| s.provider_id.to_ascii_lowercase() != pid);
    }
    guard.dirty = true;
    mark_dirty();
}

#[allow(dead_code)]
pub fn is_provider_enabled(provider_id: &str) -> bool {
    let svc = get_service();
    let guard = svc.lock().unwrap();
    !guard.disabled_providers.contains(&provider_id.to_ascii_lowercase())
}

pub fn dismiss_session(session_id: &str) {
    let svc = get_service();
    let mut guard = svc.lock().unwrap();
    guard.sessions.remove(session_id);
    guard.notified_requests.retain(|k| !k.starts_with(&format!("{}:", session_id)));
    guard.dirty = true;
    mark_dirty();
}

// ---------------------------------------------------------------------------
// 3. Service Initialization & Background HTTP Listener
// ---------------------------------------------------------------------------

pub fn init_service() {
    let service = get_service();
    register_focus_protocol();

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
}

fn start_listener_loop() {
    let mut chosen_port = DEFAULT_AI_MONITOR_PORT;
    let mut listener = None;

    for p in chosen_port..chosen_port + 5 {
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

    let Some(listener) = listener else {
        log!("ai_monitor: failed to bind any local port for AI monitor");
        return;
    };

    {
        let svc = get_service();
        let mut guard = svc.lock().unwrap();
        guard.port = chosen_port;
    }

    log!("ai_monitor: listening for agent events on http://127.0.0.1:{chosen_port}/api/agent-event");

    for stream in listener.incoming() {
        match stream {
            Ok(stream) => {
                handle_http_connection(stream);
            }
            Err(e) => {
                log!("ai_monitor: incoming connection error: {e}");
            }
        }
    }
}

fn handle_http_connection(mut stream: TcpStream) {
    const MAX_REQUEST: usize = 256 * 1024;
    let _ = stream.set_read_timeout(Some(Duration::from_millis(1500)));
    let _ = stream.set_write_timeout(Some(Duration::from_millis(1500)));

    let mut buf = vec![0u8; 16 * 1024];
    let mut total_read = 0;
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
                    for line in header_str.lines() {
                        if line.to_ascii_lowercase().starts_with("content-length:") {
                            if let Some(val) = line.split(':').nth(1) {
                                content_length = val.trim().parse::<usize>().unwrap_or(0);
                            }
                        }
                    }
                    let body_start = pos + 4;
                    let body_read = total_read.saturating_sub(body_start);
                    if body_read >= content_length {
                        break;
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

    let body = if let Some(pos) = find_subsequence(data, b"\r\n\r\n") {
        &data[pos + 4..]
    } else {
        &[]
    };

    // Claude Code statusline bridge: the response body is the status text.
    if data.starts_with(b"POST /api/statusline") {
        let text = serde_json::from_slice::<serde_json::Value>(body)
            .map(|v| process_statusline(&v))
            .unwrap_or_default();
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

            // Poll live Antigravity sessions if Gemini provider is enabled
            if !guard.disabled_providers.contains("gemini") {
                if let Some(session) = scan_antigravity_session() {
                    let sid = session.id.clone();
                    let should_update = match guard.sessions.get(&sid) {
                        Some(prev) => {
                            prev.status != session.status
                                || prev.activity != session.activity
                                || prev.needs_attention != session.needs_attention
                                || prev.attention_reason != session.attention_reason
                        }
                        None => true,
                    };
                    if should_update {
                        changed = true;
                        guard.sessions.insert(sid, session);
                    }
                } else {
                    let to_remove: Vec<String> = guard
                        .sessions
                        .iter()
                        .filter(|(k, s)| s.provider_id == "gemini" && k.starts_with("antigravity-"))
                        .map(|(k, _)| k.clone())
                        .collect();
                    for k in to_remove {
                        guard.sessions.remove(&k);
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

// ---------------------------------------------------------------------------
// 3b. Native Antigravity / Gemini Transcript Scanner
// ---------------------------------------------------------------------------

fn read_tail_json_chunk(path: &Path) -> Option<(String, String)> {
    use std::io::{Read, Seek, SeekFrom};
    let mut file = std::fs::OpenOptions::new().read(true).open(path).ok()?;
    let meta = file.metadata().ok()?;
    let len = meta.len();
    if len == 0 {
        return None;
    }
    let chunk_size = len.min(32768) as usize;
    file.seek(SeekFrom::End(-(chunk_size as i64))).ok()?;
    let mut buf = vec![0u8; chunk_size];
    file.read_exact(&mut buf).ok()?;

    let text = String::from_utf8_lossy(&buf).to_string();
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

fn scan_antigravity_session() -> Option<AgentSession> {
    let user_profile = std::env::var_os("USERPROFILE")?;
    let gemini_dir = PathBuf::from(user_profile).join(".gemini").join("antigravity");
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
                attention_reason = "Clarification or decision required".to_string();
                activity = "Waiting for user clarification".to_string();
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
            let clean = word.replace("\\\\", "\\").replace('/', "\\");
            let lower = clean.to_ascii_lowercase();
            if (lower.starts_with("e:\\") || lower.starts_with("c:\\") || lower.starts_with("d:\\"))
                && !lower.contains("system32")
                && !lower.contains(".gemini")
                && !lower.contains("appdata")
            {
                if let Some(idx) = lower.find("\\src\\") {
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

    let sid = format!("antigravity-{}", conv_id);

    Some(AgentSession {
        id: sid,
        provider_id: "gemini".to_string(),
        provider_name: "Gemini (Antigravity)".to_string(),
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
    })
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
        .or_else(|| val.get("event"))
        .and_then(|v| v.as_str())
        .unwrap_or("");

    let raw_provider = val
        .get("provider")
        .or_else(|| val.get("provider_id"))
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let raw_lower = raw_provider.trim().to_ascii_lowercase();
    let model_str = val.get("model").and_then(|m| m.as_str()).unwrap_or("").to_ascii_lowercase();

    let raw_session_id = val
        .get("session_id")
        .or_else(|| val.get("id"))
        .and_then(|v| v.as_str());

    let existing_provider = if let Some(sid) = raw_session_id {
        let svc = get_service();
        let guard = svc.lock().unwrap();
        guard.sessions.get(sid).map(|s| s.provider_id.clone())
    } else {
        None
    };

    // Check specific providers explicitly so Gemini or Codex never get misclassified
    let is_gemini = raw_lower.contains("gemini")
        || model_str.contains("gemini")
        || val.get("gemini").is_some()
        || val.get("gemini_cli").is_some()
        || (raw_lower.is_empty() && existing_provider.as_deref() == Some("gemini"));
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

    let (provider_id, provider_name) = if is_gemini {
        ("gemini", "Gemini")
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

    let session_id = val
        .get("session_id")
        .or_else(|| val.get("id"))
        .and_then(|v| v.as_str())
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

    let transcript_path = val
        .get("transcript_path")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());

    // 2. Normalize status and activity based on lifecycle event
    let (status, activity, needs_attention, attention_reason) = if is_claude {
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
    } else if is_gemini {
        match hook_event_name {
            "BeforeModel" | "UserPromptSubmit" | "prompt" => (AgentStatus::Thinking, "Gemini thinking / processing prompt...".to_string(), false, String::new()),
            "BeforeTool" | "pre_tool_execution" | "PreToolUse" | "tool" => {
                let tool = val.get("tool_name").or_else(|| val.get("tool")).and_then(|t| t.as_str()).unwrap_or("tool command");
                (AgentStatus::Working, format!("Executing {tool}"), false, String::new())
            }
            "AfterTool" | "post_tool_execution" | "PostToolUse" => (AgentStatus::Thinking, "Tool finished. Evaluating next step...".to_string(), false, String::new()),
            "Notification" | "needs_approval" | "permission" => {
                let msg = val.get("message").or_else(|| val.get("notification")).and_then(|m| m.as_str()).unwrap_or("Gemini needs approval to execute action");
                (AgentStatus::NeedsInput, msg.to_string(), true, msg.to_string())
            }
            "AfterModel" | "Stop" | "idle" => (AgentStatus::Idle, "Ready for next command.".to_string(), false, String::new()),
            "SessionEnd" | "completed" => (AgentStatus::Completed, "Gemini session completed.".to_string(), false, String::new()),
            _ => {
                if let Some(st) = val.get("status").and_then(|s| s.as_str()) {
                    let norm = AgentStatus::from_str(st);
                    let act = val.get("activity").and_then(|a| a.as_str()).unwrap_or("Active").to_string();
                    let attn = norm == AgentStatus::NeedsInput || val.get("needs_attention").and_then(|a| a.as_bool()).unwrap_or(false);
                    let reason = val.get("attention_reason").and_then(|r| r.as_str()).unwrap_or("").to_string();
                    (norm, act, attn, reason)
                } else {
                    (AgentStatus::Working, "Active".to_string(), false, String::new())
                }
            }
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

    let mut should_notify = false;
    let mut notif_title = String::new();
    let mut notif_msg = String::new();
    let mut notif_launch = String::new();

    {
        let svc = get_service();
        let mut guard = svc.lock().unwrap();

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
        session.activity = activity;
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
            session.transcript_path = transcript_path;
        }

        if status == AgentStatus::Completed {
            if session.completed_at.is_none() {
                session.completed_at = Some(Instant::now());
            }
        } else {
            session.completed_at = None;
        }

        // Attention notification check with deduplication
        if needs_attention {
            let key = format!("{}:{}", session_id, attention_reason);
            if !guard.notified_requests.contains(&key) {
                guard.notified_requests.insert(key);
                should_notify = true;
                notif_title = format!("{provider_name} needs attention ({project_name})");
                notif_msg = if !attention_reason.is_empty() {
                    attention_reason
                } else {
                    "An agent is waiting for your input or confirmation.".to_string()
                };
                if let Some(s) = guard.sessions.get(&session_id) {
                    notif_launch = focus_uri(&session_focus_chain(s), &s.project_name);
                }
            }
        } else {
            // Clear prior notification keys for this session once it returns to normal status
            guard.notified_requests.retain(|k| !k.starts_with(&format!("{}:", session_id)));
        }

        guard.dirty = true;
    }

    mark_dirty();

    if should_notify {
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
pub fn show_windows_notification_with_launch(title: &str, message: &str, launch: &str) {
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

    if !brought_to_front && provider_id == "gemini" {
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
// 9. Provider Status Discovery
// ---------------------------------------------------------------------------

pub fn get_available_providers() -> Vec<ProviderConfig> {
    let claude_installed = is_claude_hook_installed();
    let claude_cli_found = claude_settings_path().map(|p| p.exists()).unwrap_or(false);

    let codex_installed = is_codex_hook_installed();
    let codex_found = codex_hooks_path().map(|p| p.parent().map(|d| d.exists()).unwrap_or(false)).unwrap_or(false);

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
            id: "gemini".to_string(),
            name: "Gemini (Antigravity)".to_string(),
            enabled: true,
            hook_installed: true,
            status_summary: "Native live transcript & agent monitor active".to_string(),
        },
        ProviderConfig {
            id: "aider".to_string(),
            name: "Aider".to_string(),
            enabled: true,
            hook_installed: false,
            status_summary: "Uses --notifications-command webhook integration".to_string(),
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
// 11. Plan / API Usage Meter (Claude Code statusline bridge)
// ---------------------------------------------------------------------------
//
// Claude Code pipes a JSON snapshot to its `statusLine` command on every
// status refresh. For claude.ai subscriptions it contains
// `rate_limits.five_hour` / `rate_limits.seven_day` (`used_percentage`,
// `resets_at` as epoch seconds); for API-key / Bedrock / Vertex sessions
// `rate_limits` is absent and only session cost / context usage apply.
// The installed statusLine command POSTs that JSON to `/api/statusline`;
// the response body is the text Claude Code shows in its status line.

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

/// (latest snapshot, epoch seconds of the last disk write)
static USAGE: OnceLock<Mutex<(Option<UsageSnapshot>, u64)>> = OnceLock::new();

fn usage_store_path() -> Option<PathBuf> {
    crate::cache::data_dir().map(|d| d.join("ai_usage.json"))
}

fn usage_state() -> &'static Mutex<(Option<UsageSnapshot>, u64)> {
    USAGE.get_or_init(|| {
        let loaded = usage_store_path()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|s| serde_json::from_str::<UsageSnapshot>(&s).ok());
        Mutex::new((loaded, 0))
    })
}

pub fn current_usage() -> Option<UsageSnapshot> {
    usage_state().lock().ok().and_then(|g| g.0.clone())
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
pub fn process_statusline(val: &serde_json::Value) -> String {
    let now = now_epoch_secs();
    let rl = val.get("rate_limits");
    let five_hour = parse_window(rl.and_then(|r| r.get("five_hour")));
    let seven_day = parse_window(rl.and_then(|r| r.get("seven_day")));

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
    let prev = guard.0.clone();

    // `rate_limits` is omitted until the first API response of a session
    // reports them; keep the last known (unexpired) windows instead of
    // flipping to API mode for a moment.
    let keep = |new: Option<UsageWindow>, old: Option<&UsageWindow>| {
        new.or_else(|| old.filter(|w| w.resets_at.map_or(true, |r| r > now)).cloned())
    };
    let snap = UsageSnapshot {
        provider_id: "claude_code".to_string(),
        provider_name: "Claude Code".to_string(),
        five_hour: keep(five_hour, prev.as_ref().and_then(|p| p.five_hour.as_ref())),
        seven_day: keep(seven_day, prev.as_ref().and_then(|p| p.seven_day.as_ref())),
        context_percent: val
            .pointer("/context_window/used_percentage")
            .and_then(|v| v.as_f64())
            .map(|v| (v as f32).clamp(0.0, 100.0)),
        session_cost_usd: val.pointer("/cost/total_cost_usd").and_then(|v| v.as_f64()),
        model_name: val
            .pointer("/model/display_name")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        project_name,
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
    guard.0 = Some(snap.clone());
    let write = changed || now.saturating_sub(last_write) >= 60;
    if write {
        guard.1 = now;
    }
    drop(guard);
    if write {
        if let (Some(path), Ok(json)) = (usage_store_path(), serde_json::to_string(&snap)) {
            let _ = std::fs::write(path, json);
        }
    }
    if changed {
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
}
