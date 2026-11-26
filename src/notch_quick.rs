//! Quick Information module for Orbit Dynamic Notch:
//! - Clock & Date (reuses `widgets::format_clock_and_date`)
//! - Battery Status (Win32 `GetSystemPowerStatus`, hidden on desktops without battery)
//! - Deadline-based Countdown Timer (absolute target timestamp, crash/restart recoverable)
//! - Alarm Engine (local time matching, recurring weekdays, snooze, missed-alarm policy, deduplicated)
//! - Native Win32 Audio Alert (`PlaySoundW`, non-overlapping, immediate stop)

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use windows::Win32::Media::Audio::{
    PlaySoundW, SND_ALIAS, SND_ASYNC, SND_FILENAME, SND_LOOP, SND_NODEFAULT, SND_PURGE,
};
use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::core::{HSTRING, PCWSTR};

use crate::config::{NotchAlarmRecord, NotchConfig, NotchTimerRecord};
use crate::widgets::{ClockWidgetConfig, FormattedClock, format_clock_and_date};

static SOUND_ACTIVE: AtomicBool = AtomicBool::new(false);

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
}

impl QuickInfoEngine {
    /// Recovers persisted timer & alarm state on startup according to our
    /// missed-event policy (within 5 minutes -> ring; older -> clear stale trigger).
    pub fn recover_on_startup(&mut self, cfg: &mut NotchConfig) -> bool {
        let mut changed = false;
        let now_ms = now_epoch_ms();
        let now_s = now_ms / 1000;
        const MISSED_GRACE_SECS: u64 = 300; // 5 minutes

        // 1. Recover active timer
        if let Some(ref mut t) = cfg.active_timer {
            if t.running {
                if let Some(target) = t.target_epoch_ms {
                    if now_ms >= target {
                        let overdue_secs = (now_ms - target) / 1000;
                        t.running = false;
                        t.target_epoch_ms = None;
                        if overdue_secs <= MISSED_GRACE_SECS {
                            t.finished = true;
                            self.ringing = Some(RingingAlert {
                                is_timer: true,
                                id: "timer".to_string(),
                                label: if t.label.is_empty() {
                                    "Timer Finished".to_string()
                                } else {
                                    t.label.clone()
                                },
                                subtitle: format_countdown(t.total_secs),
                            });
                            start_alert_sound(&cfg.sound_path, true);
                        } else {
                            // Stale timer from a much earlier session — clear cleanly
                            cfg.active_timer = None;
                        }
                        changed = true;
                    }
                }
            }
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

        // 1. Check deadline-based timer
        if let Some(ref mut t) = cfg.active_timer {
            if t.running {
                if let Some(target) = t.target_epoch_ms {
                    if now_ms >= target {
                        t.running = false;
                        t.finished = true;
                        t.target_epoch_ms = None;
                        t.remaining_ms_when_paused = Some(0);
                        config_dirty = true;

                        self.ringing = Some(RingingAlert {
                            is_timer: true,
                            id: "timer".to_string(),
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

    /// Computes remaining seconds for the active timer (if any).
    pub fn timer_remaining_secs(cfg: &NotchConfig) -> Option<u64> {
        let t = cfg.active_timer.as_ref()?;
        if t.finished {
            return Some(0);
        }
        if t.running {
            let target = t.target_epoch_ms?;
            let now = now_epoch_ms();
            let rem_ms = target.saturating_sub(now);
            Some((rem_ms + 999) / 1000)
        } else {
            let rem_ms = t.remaining_ms_when_paused.unwrap_or(t.total_secs * 1000);
            Some((rem_ms + 999) / 1000)
        }
    }

    pub fn start_timer(&mut self, cfg: &mut NotchConfig, total_secs: u64, label: String) {
        if total_secs == 0 {
            return;
        }
        let now_ms = now_epoch_ms();
        cfg.active_timer = Some(NotchTimerRecord {
            label,
            total_secs,
            target_epoch_ms: Some(now_ms + total_secs * 1000),
            remaining_ms_when_paused: None,
            running: true,
            finished: false,
            extra: Default::default(),
        });
    }

    pub fn pause_timer(&mut self, cfg: &mut NotchConfig) {
        if let Some(ref mut t) = cfg.active_timer {
            if t.running {
                let rem = t
                    .target_epoch_ms
                    .map(|target| target.saturating_sub(now_epoch_ms()))
                    .unwrap_or(0);
                t.running = false;
                t.target_epoch_ms = None;
                t.remaining_ms_when_paused = Some(rem);
            }
        }
    }

    pub fn resume_timer(&mut self, cfg: &mut NotchConfig) {
        if let Some(ref mut t) = cfg.active_timer {
            if !t.running && !t.finished {
                let rem = t.remaining_ms_when_paused.unwrap_or(t.total_secs * 1000);
                if rem > 0 {
                    t.target_epoch_ms = Some(now_epoch_ms() + rem);
                    t.remaining_ms_when_paused = None;
                    t.running = true;
                }
            }
        }
    }

    pub fn reset_timer(&mut self, cfg: &mut NotchConfig) {
        if let Some(ref mut t) = cfg.active_timer {
            let total = t.total_secs;
            t.running = false;
            t.finished = false;
            t.target_epoch_ms = None;
            t.remaining_ms_when_paused = Some(total * 1000);
        }
        if self.ringing.as_ref().is_some_and(|r| r.is_timer) {
            self.ringing = None;
            stop_alert_sound();
        }
    }

    pub fn cancel_timer(&mut self, cfg: &mut NotchConfig) {
        cfg.active_timer = None;
        if self.ringing.as_ref().is_some_and(|r| r.is_timer) {
            self.ringing = None;
            stop_alert_sound();
        }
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
                cfg.active_timer = None;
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
