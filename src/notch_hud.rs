//! System-wide HUD events for the Orbit Dynamic Notch.
//!
//! Observes Windows system volume / mute changes through a native WASAPI
//! `IAudioEndpointVolumeCallback` registered on the default output endpoint.
//! This catches keyboard media keys, touch sliders, the Windows volume flyout,
//! and third-party apps — no keyboard hook required.
//!
//! Brightness changes can be published via [`publish_brightness`] so the notch
//! can surface the same compact HUD pill when display brightness is adjusted.
//!
//! The watcher runs on its own COM STA thread with a lightweight message pump
//! (WASAPI callbacks for an STA are delivered through the thread's message
//! queue). Consumers poll [`take_pending`] from the existing 150ms notch tick.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use windows::Win32::Media::Audio::Endpoints::{
    IAudioEndpointVolume, IAudioEndpointVolumeCallback, IAudioEndpointVolumeCallback_Impl,
};
use windows::Win32::Media::Audio::{
    AUDIO_VOLUME_NOTIFICATION_DATA, IMMDeviceEnumerator, MMDeviceEnumerator, eConsole, eRender,
};
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, MSG, PM_REMOVE, PeekMessageW, TranslateMessage,
};
use windows::core::implement;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HudKind {
    Volume,
    Brightness,
}

impl HudKind {
    pub fn as_str(self) -> &'static str {
        match self {
            HudKind::Volume => "volume",
            HudKind::Brightness => "brightness",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HudEvent {
    pub seq: u64,
    pub kind: HudKind,
    pub percent: i32,
    pub muted: bool,
}

struct HudShared {
    seq: u64,
    kind: HudKind,
    percent: i32,
    muted: bool,
    dirty: bool,
    published_at: Option<Instant>,
    last_volume: Option<(i32, bool)>,
    last_brightness: Option<i32>,
}

static HUD_SHARED: OnceLock<Mutex<HudShared>> = OnceLock::new();
static HUD_STARTED: AtomicBool = AtomicBool::new(false);

fn hud_shared() -> &'static Mutex<HudShared> {
    HUD_SHARED.get_or_init(|| {
        Mutex::new(HudShared {
            seq: 0,
            kind: HudKind::Volume,
            percent: 0,
            muted: false,
            dirty: false,
            published_at: None,
            last_volume: None,
            last_brightness: None,
        })
    })
}

/// Converts a WASAPI scalar master volume (0.0..=1.0) into a whole percent.
pub fn volume_scalar_to_percent(volume: f32) -> i32 {
    if !volume.is_finite() {
        return 0;
    }
    (volume.clamp(0.0, 1.0) * 100.0).round() as i32
}

/// Publishes a volume/mute change. Suppresses duplicate state.
pub fn publish_volume(volume: f32, muted: bool) {
    let pct = volume_scalar_to_percent(volume);
    let Ok(mut st) = hud_shared().lock() else {
        return;
    };
    if st.last_volume == Some((pct, muted)) {
        return;
    }
    st.last_volume = Some((pct, muted));
    st.seq = st.seq.wrapping_add(1);
    st.kind = HudKind::Volume;
    st.percent = pct;
    st.muted = muted;
    st.dirty = true;
    st.published_at = Some(Instant::now());
}

/// Seeds the current volume state without surfacing a HUD event (startup baseline).
pub fn prime_volume(volume: f32, muted: bool) {
    let pct = volume_scalar_to_percent(volume);
    if let Ok(mut st) = hud_shared().lock() {
        st.last_volume = Some((pct, muted));
        if !st.dirty && st.seq == 0 {
            st.kind = HudKind::Volume;
            st.percent = pct;
            st.muted = muted;
        }
    }
}

/// Publishes a display brightness change (0..=100).
pub fn publish_brightness(percent: i32) {
    let pct = percent.clamp(0, 100);
    let Ok(mut st) = hud_shared().lock() else {
        return;
    };
    if st.last_brightness == Some(pct) {
        return;
    }
    st.last_brightness = Some(pct);
    st.seq = st.seq.wrapping_add(1);
    st.kind = HudKind::Brightness;
    st.percent = pct;
    st.muted = false;
    st.dirty = true;
    st.published_at = Some(Instant::now());
}

/// Takes the latest unread HUD event, if any. Events older than a few seconds
/// are discarded so a disabled/backgrounded notch never shows a stale HUD.
pub fn take_pending() -> Option<HudEvent> {
    let Ok(mut st) = hud_shared().lock() else {
        return None;
    };
    if !st.dirty {
        return None;
    }
    st.dirty = false;
    let fresh = st
        .published_at
        .map(|at| at.elapsed() <= Duration::from_secs(3))
        .unwrap_or(false);
    let event = HudEvent {
        seq: st.seq,
        kind: st.kind,
        percent: st.percent,
        muted: st.muted,
    };
    if fresh { Some(event) } else { None }
}

#[implement(IAudioEndpointVolumeCallback)]
struct VolumeCallback;

impl IAudioEndpointVolumeCallback_Impl for VolumeCallback_Impl {
    fn OnNotify(
        &self,
        pnotify: *mut AUDIO_VOLUME_NOTIFICATION_DATA,
    ) -> windows::core::Result<()> {
        if !pnotify.is_null() {
            let data = unsafe { &*pnotify };
            publish_volume(data.fMasterVolume, data.bMuted.as_bool());
        }
        Ok(())
    }
}

fn ensure_com_sta() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }
}

fn pump_messages() {
    let mut msg = MSG::default();
    unsafe {
        while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

fn current_default_render_id(enumerator: &IMMDeviceEnumerator) -> String {
    unsafe {
        let Ok(dev) = enumerator.GetDefaultAudioEndpoint(eRender, eConsole) else {
            return String::new();
        };
        let Ok(pid) = dev.GetId() else {
            return String::new();
        };
        let id = pid.to_string().unwrap_or_default();
        windows::Win32::System::Com::CoTaskMemFree(Some(pid.0 as *const core::ffi::c_void));
        id
    }
}

fn watcher_loop() {
    ensure_com_sta();
    let Ok(enumerator) =
        (unsafe { CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL) })
    else {
        crate::log!("notch_hud: failed to create MMDeviceEnumerator");
        return;
    };

    let mut ticks_since_probe: u32 = 0;
    let mut device_id = String::new();
    let mut registered: Option<(IAudioEndpointVolume, IAudioEndpointVolumeCallback)> = None;

    loop {
        if registered.is_none() || ticks_since_probe >= 25 {
            ticks_since_probe = 0;
            let latest_id = current_default_render_id(&enumerator);
            if latest_id != device_id {
                registered = None;
                device_id = latest_id;
                if !device_id.is_empty() {
                    let wide = windows::core::HSTRING::from(device_id.as_str());
                    if let Ok(dev) = unsafe { enumerator.GetDevice(windows::core::PCWSTR(wide.as_ptr())) } {
                        if let Ok(ep) =
                            unsafe { dev.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None) }
                        {
                            let cb: IAudioEndpointVolumeCallback = VolumeCallback.into();
                            if unsafe { ep.RegisterControlChangeNotify(&cb) }.is_ok() {
                                unsafe {
                                    let vol = ep.GetMasterVolumeLevelScalar().unwrap_or(0.0);
                                    let muted = ep.GetMute().map(|b| b.as_bool()).unwrap_or(false);
                                    prime_volume(vol, muted);
                                }
                                registered = Some((ep, cb));
                            }
                        }
                    }
                }
            }
        }

        pump_messages();
        ticks_since_probe += 1;
        thread::sleep(Duration::from_millis(40));
    }
}

/// Starts the system volume/mute HUD watcher once. Safe to call repeatedly.
pub fn init() {
    if HUD_STARTED.swap(true, Ordering::AcqRel) {
        return;
    }
    let spawned = thread::Builder::new()
        .name("orbit-notch-hud".to_string())
        .spawn(watcher_loop);
    if spawned.is_err() {
        HUD_STARTED.store(false, Ordering::Release);
        crate::log!("notch_hud: failed to spawn watcher thread");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn volume_scalar_percent_rounding_and_clamping() {
        assert_eq!(volume_scalar_to_percent(0.0), 0);
        assert_eq!(volume_scalar_to_percent(0.424), 42);
        assert_eq!(volume_scalar_to_percent(0.999), 100);
        assert_eq!(volume_scalar_to_percent(1.5), 100);
        assert_eq!(volume_scalar_to_percent(-0.5), 0);
        assert_eq!(volume_scalar_to_percent(f32::NAN), 0);
    }

    #[test]
    fn publish_volume_deduplicates_state() {
        // Reset shared state for a deterministic unit test.
        {
            let mut st = hud_shared().lock().unwrap();
            st.dirty = false;
            st.last_volume = None;
            st.last_brightness = None;
        }
        publish_volume(0.31, false);
        let first = take_pending().expect("first change should publish");
        assert_eq!(first.kind, HudKind::Volume);
        assert_eq!(first.percent, 31);
        assert!(!first.muted);
        assert!(take_pending().is_none(), "event is consumed once");

        publish_volume(0.31, false);
        assert!(take_pending().is_none(), "unchanged volume must not republish");

        publish_volume(0.31, true);
        let muted = take_pending().expect("mute state change should publish");
        assert_eq!(muted.percent, 31);
        assert!(muted.muted);
    }
}
