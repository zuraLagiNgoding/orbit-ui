//! Quick Information module for Orbit Dynamic Notch:
//! - Clock & Date (reuses `widgets::format_clock_and_date`)
//! - Battery Status (Win32 `GetSystemPowerStatus`, hidden on desktops without battery)
//! - Deadline-based Countdown Timer (absolute target timestamp, crash/restart recoverable)
//! - Alarm Engine (local time matching, recurring weekdays, snooze, missed-alarm policy, deduplicated)
//! - Native Win32 Audio Alert (`PlaySoundW`, non-overlapping, immediate stop)

use std::path::Path;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use windows::Win32::Foundation::SYSTEMTIME;
use windows::Win32::Media::Audio::{
    PlaySoundW, SND_ALIAS, SND_ASYNC, SND_FILENAME, SND_LOOP, SND_NODEFAULT, SND_PURGE,
};
use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
use windows::Win32::System::SystemInformation::{GetLocalTime, GetSystemTime};
use windows::Win32::System::Time::{
    DYNAMIC_TIME_ZONE_INFORMATION, EnumDynamicTimeZoneInformation,
    SystemTimeToTzSpecificLocalTimeEx,
};
use windows::core::{HSTRING, PCWSTR};

use crate::config::{NotchAlarmRecord, NotchConfig, NotchTimerRecord};
use crate::widgets::{ClockWidgetConfig, FormattedClock, format_clock_and_date};

static SOUND_ACTIVE: AtomicBool = AtomicBool::new(false);
static TIMER_ID_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Maximum number of concurrent countdown timers.
pub const MAX_TIMERS: usize = 8;

/// Starts playing the notification/alarm sound without blocking the UI thread.
/// Prevents overlapping duplicate playback.
pub fn start_alert_sound(custom_path: &str, looping: bool) {
    if SOUND_ACTIVE.swap(true, Ordering::AcqRel) {
        return;
    }
    let mut flags = SND_ASYNC | SND_NODEFAULT;
    if looping {
        flags |= SND_LOOP;
    }
    unsafe {
        // 1. Custom WAV if provided and exists
        if !custom_path.trim().is_empty() && Path::new(custom_path.trim()).exists() {
            let wide = HSTRING::from(custom_path.trim());
            if PlaySoundW(PCWSTR(wide.as_ptr()), None, flags | SND_FILENAME).as_bool() {
                return;
            }
        }
        // 2. Built-in Windows Alarm01.wav / Notify.wav
        let candidates = [
            r"C:\Windows\Media\Alarm01.wav",
            r"C:\Windows\Media\Ring01.wav",
            r"C:\Windows\Media\Windows Notify System Generic.wav",
        ];
        for path in candidates {
            if Path::new(path).exists() {
                let wide = HSTRING::from(path);
                if PlaySoundW(PCWSTR(wide.as_ptr()), None, flags | SND_FILENAME).as_bool() {
                    return;
                }
            }
        }
        // 3. Fallback to Windows system sound alias
        let alias = HSTRING::from("SystemExclamation");
        let _ = PlaySoundW(PCWSTR(alias.as_ptr()), None, flags | SND_ALIAS);
    }
}

/// Immediately stops any active timer/alarm sound playback.
pub fn stop_alert_sound() {
    SOUND_ACTIVE.store(false, Ordering::Release);
    unsafe {
        let _ = PlaySoundW(None, None, SND_PURGE);
    }
}

pub fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub fn now_epoch_secs() -> u64 {
    now_epoch_ms() / 1000
}

fn next_timer_id() -> String {
    let n = TIMER_ID_COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("timer-{}-{n}", now_epoch_ms())
}

/// Migrates the legacy single `active_timer` slot into the `timers` list and
/// assigns stable ids to any records missing one.
fn ensure_timers_migrated(cfg: &mut NotchConfig) {
    if let Some(mut legacy) = cfg.active_timer.take() {
        if legacy.id.is_empty() {
            legacy.id = next_timer_id();
        }
        cfg.timers.push(legacy);
    }
    for t in &mut cfg.timers {
        if t.id.is_empty() {
            t.id = next_timer_id();
        }
    }
}

/// Remaining seconds for one timer record.
pub fn timer_remaining_secs(t: &NotchTimerRecord) -> u64 {
    if t.finished {
        return 0;
    }
    if t.running {
        let target = t.target_epoch_ms.unwrap_or(0);
        let rem_ms = target.saturating_sub(now_epoch_ms());
        (rem_ms + 999) / 1000
    } else {
        let rem_ms = t.remaining_ms_when_paused.unwrap_or(t.total_secs * 1000);
        (rem_ms + 999) / 1000
    }
}

/// True when at least one countdown timer is actively running.
pub fn any_timer_running(cfg: &NotchConfig) -> bool {
    cfg.timers.iter().any(|t| t.running)
}

fn days_in_month(year: i32, month: i32) -> i32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if (year % 4 == 0 && year % 100 != 0) || year % 400 == 0 {
                29
            } else {
                28
            }
        }
        _ => 30,
    }
}

/// Adds whole days to a local calendar date, returning `YYYY-MM-DD`.
fn add_days_local_date(year: u16, month: u16, day: u16, days: u64) -> String {
    let mut y = year as i32;
    let mut m = (month as i32).clamp(1, 12);
    let mut d = day as i32 + days as i32;
    while d > days_in_month(y, m) {
        d -= days_in_month(y, m);
        m += 1;
        if m > 12 {
            m = 1;
            y += 1;
        }
    }
    format!("{y:04}-{m:02}-{d:02}")
}

/// Formats an elapsed millisecond count as `MM:SS.cs` (or `H:MM:SS.cs`).
pub fn format_stopwatch(elapsed_ms: u64) -> String {
    let total_secs = elapsed_ms / 1000;
    let centis = (elapsed_ms % 1000) / 10;
    let h = total_secs / 3600;
    let m = (total_secs % 3600) / 60;
    let s = total_secs % 60;
    if h > 0 {
        format!("{h}:{m:02}:{s:02}.{centis:02}")
    } else {
        format!("{m:02}:{s:02}.{centis:02}")
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct BatteryStatus {
    pub percent: i32,
    pub is_charging: bool,
    pub is_fully_charged: bool,
    pub status_text: String,
    pub remaining_text: String,
}

/// Queries Windows power status. Returns `None` on desktops without a battery
/// or when battery telemetry is genuinely unavailable (never fabricates values).
pub fn query_battery_status() -> Option<BatteryStatus> {
    let mut sps = SYSTEM_POWER_STATUS::default();
    if unsafe { GetSystemPowerStatus(&mut sps) }.is_err() {
        return None;
    }
    // 128 = No system battery; 255 = Unknown status
    if (sps.BatteryFlag & 128) != 0 || sps.BatteryFlag == 255 || sps.BatteryLifePercent == 255 {
        return None;
    }
    let percent = (sps.BatteryLifePercent as i32).clamp(0, 100);
    let ac_online = sps.ACLineStatus == 1;
    let is_charging = (sps.BatteryFlag & 8) != 0 || (ac_online && percent < 100);
    let is_fully_charged = ac_online && percent >= 100 && (sps.BatteryFlag & 8) == 0;

    let status_text = if is_fully_charged {
        "Fully charged".to_string()
    } else if is_charging {
        "Charging".to_string()
    } else {
        "Discharging".to_string()
    };

    let remaining_text = if !ac_online && sps.BatteryLifeTime != u32::MAX && sps.BatteryLifeTime > 0 {
        let mins = sps.BatteryLifeTime / 60;
        let h = mins / 60;
        let m = mins % 60;
        if h > 0 {
            format!("{h}h {m}m left")
        } else {
            format!("{m}m left")
        }
    } else {
        String::new()
    };

    Some(BatteryStatus {
        percent,
        is_charging,
        is_fully_charged,
        status_text,
        remaining_text,
    })
}

/// Returns a time-of-day greeting string (`"Good Morning"`, `"Good Afternoon"`,
/// `"Good Evening"`, `"Good Night"`) based on the current local hour.
pub fn time_of_day_greeting() -> &'static str {
    let st = unsafe { GetLocalTime() };
    match st.wHour {
        5..=11 => "Good Morning",
        12..=16 => "Good Afternoon",
        17..=20 => "Good Evening",
        _ => "Good Night",
    }
}

/// Formats current local clock & date with 3-letter abbreviated month (e.g. `Nov 21`, `Sat, Nov 21`).
pub fn format_notch_clock(use_24h: bool, show_weekday: bool) -> FormattedClock {
    let cfg = ClockWidgetConfig {
        use_24h,
        show_seconds: false,
        show_weekday,
        date_format: "MMM D".to_string(),
        ..Default::default()
    };
    let mut fmt = format_clock_and_date(&cfg);
    let st = unsafe { GetLocalTime() };
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    const WEEKDAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
    let mon = MONTHS
        .get((st.wMonth as usize).saturating_sub(1))
        .copied()
        .unwrap_or("Jan");
    fmt.date_text = format!("{mon} {}", st.wDay);
    if show_weekday {
        fmt.weekday_text = WEEKDAYS
            .get(st.wDayOfWeek as usize)
            .copied()
            .unwrap_or("")
            .to_string();
    } else {
        fmt.weekday_text.clear();
    }
    fmt
}

/// Curated world clock zones shown on the Home tab (Windows time zone ids).
const WORLD_CLOCKS: [(&str, &str); 4] = [
    ("London", "GMT Standard Time"),
    ("New York", "Eastern Standard Time"),
    ("Tokyo", "Tokyo Standard Time"),
    ("Sydney", "AUS Eastern Standard Time"),
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorldClockTime {
    pub label: &'static str,
    pub time_text: String,
}

/// Resolved Windows zone records, looked up once per process. Scanning the
/// registry-backed zone list on every UI sync was a measurable stutter source.
static WORLD_CLOCK_ZONES: OnceLock<Vec<Option<DYNAMIC_TIME_ZONE_INFORMATION>>> = OnceLock::new();

fn world_clock_zone_infos() -> &'static [Option<DYNAMIC_TIME_ZONE_INFORMATION>] {
    WORLD_CLOCK_ZONES.get_or_init(|| {
        WORLD_CLOCKS
            .iter()
            .map(|(_, zone)| find_zone_info(zone))
            .collect()
    })
}

/// Returns the current local time for each curated world clock zone.
/// DST-aware via `SystemTimeToTzSpecificLocalTimeEx`.
pub fn world_clock_times(use_24h: bool) -> Vec<WorldClockTime> {
    let utc = unsafe { GetSystemTime() };
    let zones = world_clock_zone_infos();
    WORLD_CLOCKS
        .iter()
        .zip(zones.iter())
        .filter_map(|((label, _), info)| {
            let info = info.as_ref()?;
            let mut local = SYSTEMTIME::default();
            unsafe {
                SystemTimeToTzSpecificLocalTimeEx(Some(info as *const _), &utc, &mut local).ok()?;
            }
            Some(WorldClockTime {
                label,
                time_text: format_world_time(&local, use_24h),
            })
        })
        .collect()
}

fn format_world_time(st: &SYSTEMTIME, use_24h: bool) -> String {
    let hour = st.wHour;
    let minute = st.wMinute;
    if use_24h {
        format!("{hour:02}:{minute:02}")
    } else {
        let period = if hour < 12 { "AM" } else { "PM" };
        let h12 = match hour % 12 {
            0 => 12,
            h => h,
        };
        format!("{h12}:{minute:02} {period}")
    }
}

fn find_zone_info(zone_name: &str) -> Option<DYNAMIC_TIME_ZONE_INFORMATION> {
    unsafe {
        for index in 0..512u32 {
            let mut dtzi = DYNAMIC_TIME_ZONE_INFORMATION::default();
            if EnumDynamicTimeZoneInformation(index, &mut dtzi) != 0 {
                break;
            }
            let mut len = 0usize;
            while len < dtzi.TimeZoneKeyName.len() && dtzi.TimeZoneKeyName[len] != 0 {
                len += 1;
            }
            let name = String::from_utf16_lossy(&dtzi.TimeZoneKeyName[..len]);
            if name.eq_ignore_ascii_case(zone_name) {
                return Some(dtzi);
            }
        }
    }
    None
}

/// Formats a duration in seconds into `MM:SS` or `H:MM:SS`.
pub fn format_countdown(total_secs: u64) -> String {
    let h = total_secs / 3600;
    let m = (total_secs % 3600) / 60;
    let s = total_secs % 60;
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m:02}:{s:02}")
    }
}

/// Formats an alarm time (`hour:minute`) cleanly.
pub fn format_alarm_time(hour: u8, minute: u8, use_24h: bool) -> String {
    if use_24h {
        format!("{hour:02}:{minute:02}")
    } else {
        let period = if hour < 12 { "AM" } else { "PM" };
        let h12 = match hour % 12 {
            0 => 12,
            h => h,
        };
        format!("{h12}:{minute:02} {period}")
    }
}

/// Formats repeat days into a compact human-readable label (e.g. "Daily", "Weekdays", "Mon, Wed", "Once").
pub fn format_repeat_days(days: &[u8], target_date: Option<&str>) -> String {
    if days.is_empty() {
        return match target_date {
            Some(d) if !d.is_empty() => d.to_string(),
            _ => "Once".to_string(),
        };
    }
    if days.len() == 7 {
        return "Daily".to_string();
    }
    let mut sorted = days.to_vec();
    sorted.sort_unstable();
    sorted.dedup();
    if sorted == [1, 2, 3, 4, 5] {
        return "Weekdays".to_string();
    }
    if sorted == [0, 6] {
        return "Weekends".to_string();
    }
    const NAMES: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
    sorted
        .into_iter()
        .filter_map(|d| NAMES.get(d as usize).copied())
        .collect::<Vec<_>>()
        .join(", ")
}

#[derive(Clone, Debug, PartialEq)]
pub struct RingingAlert {
    pub is_timer: bool,
    pub id: String,
    pub label: String,
    pub subtitle: String,
}

#[derive(Clone, Debug, Default)]
pub struct QuickInfoEngine {
    pub ringing: Option<RingingAlert>,
    /// Epoch ms when the stopwatch was last started (None while paused/stopped).
    stopwatch_started_ms: Option<u64>,
    /// Accumulated elapsed ms across previous stopwatch runs.
    stopwatch_accum_ms: u64,
}

impl QuickInfoEngine {
    /// Recovers persisted timer & alarm state on startup according to our
    /// missed-event policy (within 5 minutes -> ring; older -> clear stale trigger).
    pub fn recover_on_startup(&mut self, cfg: &mut NotchConfig) -> bool {
        let mut changed = false;
        let now_ms = now_epoch_ms();
        let now_s = now_ms / 1000;
        const MISSED_GRACE_SECS: u64 = 300; // 5 minutes

        // 1. Recover active timers (legacy single slot is migrated first)
        ensure_timers_migrated(cfg);
        let mut stale_ids: Vec<String> = Vec::new();
        for t in &mut cfg.timers {
            if !t.running {
                continue;
            }
            let Some(target) = t.target_epoch_ms else {
                continue;
            };
            if now_ms < target {
                continue;
            }
            let overdue_secs = (now_ms - target) / 1000;
            t.running = false;
            t.target_epoch_ms = None;
            changed = true;
            if overdue_secs <= MISSED_GRACE_SECS {
                t.finished = true;
                if self.ringing.is_none() {
                    self.ringing = Some(RingingAlert {
                        is_timer: true,
                        id: t.id.clone(),
                        label: if t.label.is_empty() {
                            "Timer Finished".to_string()
                        } else {
                            t.label.clone()
                        },
                        subtitle: format_countdown(t.total_secs),
                    });
                    start_alert_sound(&cfg.sound_path, true);
                }
            } else {
                // Stale timer from a much earlier session — drop cleanly
                stale_ids.push(t.id.clone());
            }
        }
        if !stale_ids.is_empty() {
            cfg.timers.retain(|t| !stale_ids.contains(&t.id));
        }

        // 2. Recover snoozed alarms
        for alarm in &mut cfg.alarms {
            if let Some(snooze_at) = alarm.snooze_until_epoch {
                if now_s >= snooze_at {
                    let overdue = now_s - snooze_at;
                    alarm.snooze_until_epoch = None;
                    if alarm.enabled && overdue <= MISSED_GRACE_SECS {
                        alarm.last_fired_epoch = Some(now_s);
                        self.ringing = Some(RingingAlert {
                            is_timer: false,
                            id: alarm.id.clone(),
                            label: if alarm.label.is_empty() {
                                "Alarm".to_string()
                            } else {
                                alarm.label.clone()
                            },
                            subtitle: format_alarm_time(alarm.hour, alarm.minute, cfg.use_24h),
                        });
                        let snd = if alarm.sound_path.is_empty() {
                            &cfg.sound_path
                        } else {
                            &alarm.sound_path
                        };
                        start_alert_sound(snd, true);
                    }
                    changed = true;
                }
            }
        }

        changed
    }

    /// Evaluates active timer and alarms against current system wall-clock time.
    /// Returns `true` if persisted config was mutated (caller should save).
    pub fn tick(&mut self, cfg: &mut NotchConfig) -> bool {
        let mut config_dirty = false;
        let now_ms = now_epoch_ms();
        let now_s = now_ms / 1000;

        // 1. Check deadline-based timers
        ensure_timers_migrated(cfg);
        for t in &mut cfg.timers {
            if !t.running {
                continue;
            }
            let Some(target) = t.target_epoch_ms else {
                continue;
            };
            if now_ms < target {
                continue;
            }
            t.running = false;
            t.finished = true;
            t.target_epoch_ms = None;
            t.remaining_ms_when_paused = Some(0);
            config_dirty = true;

            if self.ringing.is_none() {
                self.ringing = Some(RingingAlert {
                    is_timer: true,
                    id: t.id.clone(),
                    label: if t.label.is_empty() {
                        "Timer Finished".to_string()
                    } else {
                        t.label.clone()
                    },
                    subtitle: format_countdown(t.total_secs),
                });
                start_alert_sound(&cfg.sound_path, true);
            }
        }

        // 2. Check alarms using local Windows wall clock
        let st = unsafe { GetLocalTime() };
        let cur_hour = st.wHour as u8;
        let cur_min = st.wMinute as u8;
        let cur_dow = st.wDayOfWeek as u8; // 0 = Sunday .. 6 = Saturday
        let cur_date = format!("{:04}-{:02}-{:02}", st.wYear, st.wMonth, st.wDay);

        for alarm in &mut cfg.alarms {
            if !alarm.enabled {
                continue;
            }

            // Check snooze deadline first
            if let Some(snooze_at) = alarm.snooze_until_epoch {
                if now_s >= snooze_at {
                    alarm.snooze_until_epoch = None;
                    alarm.last_fired_epoch = Some(now_s);
                    config_dirty = true;
                    self.ringing = Some(RingingAlert {
                        is_timer: false,
                        id: alarm.id.clone(),
                        label: if alarm.label.is_empty() {
                            "Alarm (Snoozed)".to_string()
                        } else {
                            alarm.label.clone()
                        },
                        subtitle: format_alarm_time(alarm.hour, alarm.minute, cfg.use_24h),
                    });
                    let snd = if alarm.sound_path.is_empty() {
                        &cfg.sound_path
                    } else {
                        &alarm.sound_path
                    };
                    start_alert_sound(snd, true);
                    continue;
                }
            }

            // Deduplicate: never fire the same alarm twice within 65 seconds
            if let Some(last) = alarm.last_fired_epoch {
                if now_s.saturating_sub(last) < 65 {
                    continue;
                }
            }

            if alarm.hour == cur_hour && alarm.minute == cur_min {
                let day_matches = if !alarm.repeat_days.is_empty() {
                    alarm.repeat_days.contains(&cur_dow)
                } else if let Some(ref td) = alarm.target_date {
                    td.is_empty() || td == &cur_date
                } else {
                    true
                };

                if day_matches {
                    alarm.last_fired_epoch = Some(now_s);
                    // One-shot alarms disable themselves after firing
                    if alarm.repeat_days.is_empty() {
                        alarm.enabled = false;
                    }
                    config_dirty = true;
                    self.ringing = Some(RingingAlert {
                        is_timer: false,
                        id: alarm.id.clone(),
                        label: if alarm.label.is_empty() {
                            "Alarm".to_string()
                        } else {
                            alarm.label.clone()
                        },
                        subtitle: format_alarm_time(alarm.hour, alarm.minute, cfg.use_24h),
                    });
                    let snd = if alarm.sound_path.is_empty() {
                        &cfg.sound_path
                    } else {
                        &alarm.sound_path
                    };
                    start_alert_sound(snd, true);
                }
            }
        }

        config_dirty
    }

    /// Starts a new independent countdown timer and returns its id.
    pub fn start_timer(&mut self, cfg: &mut NotchConfig, total_secs: u64, label: String) -> String {
        ensure_timers_migrated(cfg);
        let id = next_timer_id();
        if total_secs == 0 {
            return id;
        }
        if cfg.timers.len() >= MAX_TIMERS {
            // Prefer evicting an already-finished timer, else the oldest one.
            let pos = cfg
                .timers
                .iter()
                .position(|t| t.finished)
                .unwrap_or(0);
            cfg.timers.remove(pos);
        }
        let now_ms = now_epoch_ms();
        cfg.timers.push(NotchTimerRecord {
            id: id.clone(),
            label,
            total_secs,
            target_epoch_ms: Some(now_ms + total_secs * 1000),
            remaining_ms_when_paused: None,
            running: true,
            finished: false,
            extra: Default::default(),
        });
        id
    }

    /// Toggles a specific timer between running and paused.
    pub fn toggle_timer(&mut self, cfg: &mut NotchConfig, id: &str) {
        let Some(t) = cfg.timers.iter().find(|t| t.id == id) else {
            return;
        };
        if t.finished {
            return;
        }
        if t.running {
            let rem = t
                .target_epoch_ms
                .map(|target| target.saturating_sub(now_epoch_ms()))
                .unwrap_or(0);
            if let Some(t) = cfg.timers.iter_mut().find(|t| t.id == id) {
                t.running = false;
                t.target_epoch_ms = None;
                t.remaining_ms_when_paused = Some(rem);
            }
        } else {
            let rem = t.remaining_ms_when_paused.unwrap_or(t.total_secs * 1000);
            if rem > 0 {
                if let Some(t) = cfg.timers.iter_mut().find(|t| t.id == id) {
                    t.target_epoch_ms = Some(now_epoch_ms() + rem);
                    t.remaining_ms_when_paused = None;
                    t.running = true;
                }
            }
        }
    }

    /// Resets a specific timer back to its original duration (paused).
    pub fn reset_timer(&mut self, cfg: &mut NotchConfig, id: &str) {
        if let Some(t) = cfg.timers.iter_mut().find(|t| t.id == id) {
            let total = t.total_secs;
            t.running = false;
            t.finished = false;
            t.target_epoch_ms = None;
            t.remaining_ms_when_paused = Some(total * 1000);
        }
        if self
            .ringing
            .as_ref()
            .is_some_and(|r| r.is_timer && r.id == id)
        {
            self.ringing = None;
            stop_alert_sound();
        }
    }

    /// Removes a specific timer entirely.
    pub fn cancel_timer(&mut self, cfg: &mut NotchConfig, id: &str) {
        cfg.timers.retain(|t| t.id != id);
        if self
            .ringing
            .as_ref()
            .is_some_and(|r| r.is_timer && r.id == id)
        {
            self.ringing = None;
            stop_alert_sound();
        }
    }

    /// True while the stopwatch is running.
    pub fn stopwatch_running(&self) -> bool {
        self.stopwatch_started_ms.is_some()
    }

    /// Total elapsed stopwatch milliseconds (including the current run).
    pub fn stopwatch_elapsed_ms(&self) -> u64 {
        self.stopwatch_accum_ms
            + self
                .stopwatch_started_ms
                .map(|started| now_epoch_ms().saturating_sub(started))
                .unwrap_or(0)
    }

    /// Starts or pauses the stopwatch.
    pub fn toggle_stopwatch(&mut self) {
        if let Some(started) = self.stopwatch_started_ms.take() {
            self.stopwatch_accum_ms += now_epoch_ms().saturating_sub(started);
        } else {
            self.stopwatch_started_ms = Some(now_epoch_ms());
        }
    }

    /// Stops the stopwatch and resets it to zero.
    pub fn reset_stopwatch(&mut self) {
        self.stopwatch_started_ms = None;
        self.stopwatch_accum_ms = 0;
    }

    pub fn add_alarm(
        &mut self,
        cfg: &mut NotchConfig,
        hour: u8,
        minute: u8,
        label: String,
        repeat_days: Vec<u8>,
        target_date: Option<String>,
    ) -> String {
        let id = format!("alarm-{}", now_epoch_ms());
        cfg.alarms.push(NotchAlarmRecord {
            id: id.clone(),
            label,
            hour: hour % 24,
            minute: minute % 60,
            enabled: true,
            repeat_days,
            target_date,
            snooze_until_epoch: None,
            last_fired_epoch: None,
            sound_path: String::new(),
            extra: Default::default(),
        });
        id
    }

    /// Creates a non-recurring reminder `minutes_from_now` in the future by
    /// reusing the alarm engine (empty repeat days + explicit target date when
    /// the reminder crosses midnight).
    pub fn add_reminder(
        &mut self,
        cfg: &mut NotchConfig,
        minutes_from_now: u64,
        label: String,
    ) -> String {
        let st = unsafe { GetLocalTime() };
        let total = st.wHour as u64 * 60 + st.wMinute as u64 + minutes_from_now.max(1);
        let day_offset = total / (24 * 60);
        let hour = ((total / 60) % 24) as u8;
        let minute = (total % 60) as u8;
        let target_date = if day_offset == 0 {
            None
        } else {
            Some(add_days_local_date(
                st.wYear,
                st.wMonth,
                st.wDay,
                day_offset,
            ))
        };
        let id = format!("reminder-{}", now_epoch_ms());
        cfg.alarms.push(NotchAlarmRecord {
            id: id.clone(),
            label: if label.trim().is_empty() {
                "Reminder".to_string()
            } else {
                label
            },
            hour,
            minute,
            enabled: true,
            repeat_days: Vec::new(),
            target_date,
            snooze_until_epoch: None,
            last_fired_epoch: None,
            sound_path: String::new(),
            extra: Default::default(),
        });
        id
    }

    pub fn toggle_alarm(&mut self, cfg: &mut NotchConfig, id: &str) {
        if let Some(a) = cfg.alarms.iter_mut().find(|a| a.id == id) {
            a.enabled = !a.enabled;
            if !a.enabled {
                a.snooze_until_epoch = None;
                if self.ringing.as_ref().is_some_and(|r| !r.is_timer && r.id == id) {
                    self.ringing = None;
                    stop_alert_sound();
                }
            }
        }
    }

    pub fn delete_alarm(&mut self, cfg: &mut NotchConfig, id: &str) {
        cfg.alarms.retain(|a| a.id != id);
        if self.ringing.as_ref().is_some_and(|r| !r.is_timer && r.id == id) {
            self.ringing = None;
            stop_alert_sound();
        }
    }

    /// Stops the currently ringing timer or alarm.
    pub fn stop_ringing(&mut self, cfg: &mut NotchConfig) {
        if let Some(alert) = self.ringing.take() {
            stop_alert_sound();
            if alert.is_timer {
                cfg.timers.retain(|t| t.id != alert.id);
            }
        } else {
            stop_alert_sound();
        }
    }

    /// Snoozes the currently ringing alarm for `snooze_mins` minutes (default 5 min).
    pub fn snooze_ringing(&mut self, cfg: &mut NotchConfig, snooze_mins: u64) {
        if let Some(alert) = self.ringing.take() {
            stop_alert_sound();
            if !alert.is_timer {
                if let Some(a) = cfg.alarms.iter_mut().find(|a| a.id == alert.id) {
                    a.enabled = true;
                    a.snooze_until_epoch = Some(now_epoch_secs() + snooze_mins * 60);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn multiple_timers_toggle_reset_and_cancel() {
        let mut cfg = NotchConfig::default();
        let mut engine = QuickInfoEngine::default();

        let tea = engine.start_timer(&mut cfg, 60, "Tea".to_string());
        let pasta = engine.start_timer(&mut cfg, 120, "Pasta".to_string());
        assert_eq!(cfg.timers.len(), 2);
        assert_ne!(tea, pasta);
        assert!(any_timer_running(&cfg));
        assert!(cfg.timers.iter().all(|t| timer_remaining_secs(t) > 0));

        engine.toggle_timer(&mut cfg, &pasta);
        let paused = cfg.timers.iter().find(|t| t.id == pasta).unwrap();
        assert!(!paused.running);
        assert!(paused.remaining_ms_when_paused.is_some());
        // The other timer keeps running independently.
        assert!(cfg.timers.iter().find(|t| t.id == tea).unwrap().running);
        assert!(any_timer_running(&cfg));

        engine.toggle_timer(&mut cfg, &pasta);
        assert!(cfg.timers.iter().find(|t| t.id == pasta).unwrap().running);

        engine.reset_timer(&mut cfg, &tea);
        let reset = cfg.timers.iter().find(|t| t.id == tea).unwrap();
        assert!(!reset.running);
        assert!(!reset.finished);
        assert_eq!(reset.remaining_ms_when_paused, Some(60_000));

        engine.cancel_timer(&mut cfg, &tea);
        assert_eq!(cfg.timers.len(), 1);
        assert!(cfg.timers.iter().all(|t| t.id != tea));

        // Cap: starting more than MAX_TIMERS evicts finished/oldest entries.
        for i in 0..(MAX_TIMERS + 3) {
            engine.start_timer(&mut cfg, 30 + i as u64, format!("t{i}"));
        }
        assert_eq!(cfg.timers.len(), MAX_TIMERS);
    }

    #[test]
    fn legacy_single_timer_migrates_into_list() {
        let mut cfg = NotchConfig::default();
        cfg.active_timer = Some(NotchTimerRecord {
            total_secs: 90,
            remaining_ms_when_paused: Some(90_000),
            ..Default::default()
        });
        let mut engine = QuickInfoEngine::default();
        engine.recover_on_startup(&mut cfg);
        assert!(cfg.active_timer.is_none());
        assert_eq!(cfg.timers.len(), 1);
        assert!(!cfg.timers[0].id.is_empty());
        assert_eq!(cfg.timers[0].total_secs, 90);
    }

    #[test]
    fn world_clock_formatting_and_lookup_is_safe() {
        let mut st = SYSTEMTIME::default();
        st.wHour = 9;
        st.wMinute = 5;
        assert_eq!(format_world_time(&st, true), "09:05");
        assert_eq!(format_world_time(&st, false), "9:05 AM");

        st.wHour = 0;
        assert_eq!(format_world_time(&st, false), "12:05 AM");
        st.wHour = 21;
        assert_eq!(format_world_time(&st, false), "9:05 PM");

        // Live lookup must never panic; zones are discovered from Windows.
        let times = world_clock_times(true);
        assert!(times.len() <= WORLD_CLOCKS.len());
    }

    #[test]
    fn reminder_reuses_alarm_engine() {
        let mut cfg = NotchConfig::default();
        let mut engine = QuickInfoEngine::default();
        let id = engine.add_reminder(&mut cfg, 45, "Stretch".to_string());
        assert_eq!(cfg.alarms.len(), 1);
        let alarm = &cfg.alarms[0];
        assert_eq!(alarm.id, id);
        assert!(alarm.enabled);
        assert!(alarm.repeat_days.is_empty());
        assert_eq!(alarm.label, "Stretch");

        assert_eq!(add_days_local_date(2024, 2, 28, 1), "2024-02-29");
        assert_eq!(add_days_local_date(2023, 12, 31, 1), "2024-01-01");
        assert_eq!(add_days_local_date(2024, 12, 31, 2), "2025-01-02");
    }

    #[test]
    fn stopwatch_toggles_and_formats() {
        let mut engine = QuickInfoEngine::default();
        assert_eq!(engine.stopwatch_elapsed_ms(), 0);
        assert!(!engine.stopwatch_running());

        engine.toggle_stopwatch();
        assert!(engine.stopwatch_running());
        engine.toggle_stopwatch();
        assert!(!engine.stopwatch_running());

        engine.reset_stopwatch();
        assert_eq!(engine.stopwatch_elapsed_ms(), 0);

        assert_eq!(format_stopwatch(0), "00:00.00");
        assert_eq!(format_stopwatch(61_230), "01:01.23");
        assert_eq!(format_stopwatch(3_723_456), "1:02:03.45");
    }
}
