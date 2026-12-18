//! Native Windows System services for Orbit Dynamic Notch:
//! 1. Multi-device Core Audio (WASAPI) — enumerate all active Output & Input devices,
//!    independently control per-device volume/mute (e.g. IEM + Speaker simultaneously),
//!    switch Windows default Output/Input endpoint, and provide a Per-App Audio Mixer
//!    across all active output devices.
//! 2. Connected Peripherals (SetupAPI + XInput + HID) — detect connected mice, keyboards,
//!    and gamepads/joysticks using real USB BusReportedDeviceDesc names along with
//!    Bluetooth/BLE & XInput wireless battery levels.
//! 3. Display Controls (DDC/CI via dxva2.dll + Keep Awake) — adjust external monitor
//!    brightness natively and toggle Keep Awake (Caffeine) / Night Light.

use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Condvar, Mutex, OnceLock};
use std::time::Duration;

use windows::Win32::Devices::DeviceAndDriverInstallation::{
    DIGCF_ALLCLASSES, DIGCF_DEVICEINTERFACE, DIGCF_PRESENT, SP_DEVICE_INTERFACE_DATA,
    SP_DEVICE_INTERFACE_DETAIL_DATA_W, SP_DEVINFO_DATA, SetupDiDestroyDeviceInfoList,
    SetupDiEnumDeviceInfo, SetupDiEnumDeviceInterfaces, SetupDiGetClassDevsW,
    SetupDiGetDeviceInstanceIdW, SetupDiGetDeviceInterfaceDetailW,
    SetupDiGetDevicePropertyW,
};
use windows::Win32::Devices::Properties::{
    DEVPKEY_Device_BusReportedDeviceDesc, DEVPKEY_Device_Class, DEVPKEY_Device_ContainerId,
    DEVPKEY_Device_DeviceDesc, DEVPKEY_Device_EnumeratorName, DEVPKEY_Device_FriendlyName,
    DEVPROPTYPE, DEVPROP_TYPE_BYTE, DEVPROP_TYPE_GUID, DEVPROP_TYPE_STRING,
};
use windows::Win32::Foundation::{
    CloseHandle, DEVPROPKEY, GENERIC_READ, GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE, LPARAM,
    PROPERTYKEY, RECT, WAIT_OBJECT_0,
};
use windows::Win32::Graphics::Gdi::{EnumDisplayMonitors, HDC, HMONITOR};
use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::{
    AudioSessionStateActive, AudioSessionStateInactive, DEVICE_STATE_ACTIVE, EDataFlow, ERole,
    IAudioSessionControl2, IAudioSessionManager2, IMMDeviceEnumerator, ISimpleAudioVolume,
    MMDeviceEnumerator, eCapture, eCommunications, eConsole, eMultimedia, eRender,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_OVERLAPPED, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING, ReadFile,
    WriteFile,
};
use windows::Win32::System::Com::StructuredStorage::PropVariantToStringAlloc;
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
    STGM_READ,
};
use windows::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::Win32::System::Power::{
    ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED, SetThreadExecutionState,
};
use windows::Win32::System::ProcessStatus::GetModuleBaseNameW;
use windows::Win32::System::Threading::{
    CreateEventW, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, WaitForSingleObject,
};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::{BOOL, GUID, HRESULT, HSTRING, Interface, PCWSTR, s, w};

// GUID_DEVINTERFACE_HID = {4D1E55B2-F16F-11CF-88CB-001111000030}
const GUID_DEVINTERFACE_HID: GUID = GUID::from_u128(0x4d1e55b2_f16f_11cf_88cb_001111000030);

// PKEY_Device_FriendlyName = {a45c254e-df1c-4efd-8020-67d146a850e0}, pid 14
const PKEY_DEVICE_FRIENDLY_NAME: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0xa45c254e_df1c_4efd_8020_67d146a850e0),
    pid: 14,
};

// DEVPKEY_Bluetooth_Battery = {104EA319-6EE2-4701-BD47-8DDBF425BBE5}, pid 2
const DEVPKEY_BLUETOOTH_BATTERY: DEVPROPKEY = DEVPROPKEY {
    fmtid: GUID::from_u128(0x104ea319_6ee2_4701_bd47_8ddbf425bbe5),
    pid: 2,
};

static KEEP_AWAKE_ENABLED: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Debug, PartialEq)]
pub struct AudioDeviceInfo {
    pub id: String,
    pub name: String,
    pub is_input: bool,
    pub is_default: bool,
    pub volume: f32,
    pub muted: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct AudioAppSessionInfo {
    /// Composite key `"{device_id}|{pid}"`
    pub key: String,
    pub app_name: String,
    pub device_short: String,
    pub volume: f32,
    pub muted: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PeripheralInfo {
    pub id: String,
    pub name: String,
    /// `"mouse"` | `"keyboard"` | `"gamepad"`
    pub kind: String,
    pub wireless: bool,
    /// `0..=100` if wireless battery is reported, `-1` otherwise
    pub battery_percent: i32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct DisplayMonitorInfo {
    pub index: i32,
    pub name: String,
    pub brightness: i32,
}

// ============================================================================
// 0. NON-BLOCKING BACKGROUND WORKER & SNAPSHOT CACHE (0ms UI-thread latency!)
// ============================================================================

#[derive(Clone, Default)]
pub struct SystemSnapshot {
    pub peripherals: Vec<PeripheralInfo>,
    pub displays: Vec<DisplayMonitorInfo>,
    pub audio_outputs: Vec<AudioDeviceInfo>,
    pub audio_inputs: Vec<AudioDeviceInfo>,
    pub audio_apps: Vec<AudioAppSessionInfo>,
    pub seq: u64,
}

struct WorkerWake {
    want_periph: bool,
    want_audio: bool,
    want_display: bool,
    pending_brightness: HashMap<i32, i32>,
}

static SYS_CACHE: OnceLock<Mutex<SystemSnapshot>> = OnceLock::new();
static WORKER_STATE: OnceLock<(Mutex<WorkerWake>, Condvar)> = OnceLock::new();
static WORKER_STARTED: AtomicBool = AtomicBool::new(false);

fn sys_cache() -> &'static Mutex<SystemSnapshot> {
    SYS_CACHE.get_or_init(|| Mutex::new(SystemSnapshot::default()))
}

fn worker_state() -> &'static (Mutex<WorkerWake>, Condvar) {
    WORKER_STATE.get_or_init(|| {
        (
            Mutex::new(WorkerWake {
                want_periph: false,
                want_audio: false,
                want_display: false,
                pending_brightness: HashMap::new(),
            }),
            Condvar::new(),
        )
    })
}

fn ensure_worker_started() {
    if WORKER_STARTED.swap(true, Ordering::AcqRel) {
        return;
    }
    let _ = std::thread::Builder::new()
        .name("orbit-sys-worker".to_string())
        .spawn(|| {
            ensure_com_sta();
            loop {
                let (want_p, want_a, want_d, bright_jobs) = {
                    let (lock, cv) = worker_state();
                    let mut st = lock.lock().unwrap();
                    while !st.want_periph
                        && !st.want_audio
                        && !st.want_display
                        && st.pending_brightness.is_empty()
                    {
                        st = cv.wait(st).unwrap();
                    }
                    // If brightness slider is actively dragging, coalesce briefly (45ms)
                    if !st.pending_brightness.is_empty() {
                        drop(st);
                        std::thread::sleep(Duration::from_millis(45));
                        st = lock.lock().unwrap();
                    }
                    let jobs = std::mem::take(&mut st.pending_brightness);
                    let wp = std::mem::take(&mut st.want_periph);
                    let wa = std::mem::take(&mut st.want_audio);
                    let wd = std::mem::take(&mut st.want_display);
                    (wp, wa, wd, jobs)
                };

                // 1. Apply debounced DDC/CI brightness writes off-thread (never drops monitors!)
                for (idx, pct) in bright_jobs {
                    set_display_brightness(idx, pct);
                }

                // 2. Refresh Audio devices & Per-App Mixer off-thread
                if want_a {
                    let (outs, ins) = list_audio_devices();
                    let apps = list_audio_app_sessions();
                    if let Ok(mut c) = sys_cache().lock() {
                        c.audio_outputs = outs;
                        c.audio_inputs = ins;
                        c.audio_apps = apps;
                        c.seq = c.seq.wrapping_add(1);
                    }
                }

                // 3. Refresh Peripherals (+ 2.4GHz HID battery query) off-thread
                if want_p {
                    let periphs = list_peripherals();
                    if let Ok(mut c) = sys_cache().lock() {
                        c.peripherals = periphs;
                        c.seq = c.seq.wrapping_add(1);
                    }
                }

                // 4. Refresh DDC/CI Display list off-thread (preserve existing list if I2C momentarily busy)
                if want_d {
                    let mons = list_display_monitors();
                    if !mons.is_empty() {
                        if let Ok(mut c) = sys_cache().lock() {
                            c.displays = mons;
                            c.seq = c.seq.wrapping_add(1);
                        }
                    }
                }
            }
        });
}

/// Returns the latest cached snapshot immediately without blocking the UI thread.
pub fn snapshot() -> SystemSnapshot {
    sys_cache()
        .lock()
        .map(|g| g.clone())
        .unwrap_or_default()
}

pub fn snapshot_seq() -> u64 {
    sys_cache().lock().map(|g| g.seq).unwrap_or(0)
}

/// Schedules an asynchronous background refresh of selected System sections.
pub fn request_refresh(want_periph: bool, want_audio: bool, want_display: bool) {
    ensure_worker_started();
    let (lock, cv) = worker_state();
    if let Ok(mut st) = lock.lock() {
        st.want_periph |= want_periph;
        st.want_audio |= want_audio;
        st.want_display |= want_display;
        cv.notify_one();
    }
}

/// Optimistically updates brightness in the UI cache immediately (60fps, zero lag)
/// and queues a debounced DDC/CI hardware write on the background worker thread.
pub fn queue_display_brightness(monitor_index: i32, percent: i32) {
    ensure_worker_started();
    let clamped = percent.clamp(0, 100);
    if let Ok(mut c) = sys_cache().lock() {
        if let Some(m) = c.displays.iter_mut().find(|d| d.index == monitor_index) {
            m.brightness = clamped;
            c.seq = c.seq.wrapping_add(1);
        }
    }
    let (lock, cv) = worker_state();
    if let Ok(mut st) = lock.lock() {
        st.pending_brightness.insert(monitor_index, clamped);
        cv.notify_one();
    }
}

// ============================================================================
// 1. MULTI-DEVICE CORE AUDIO (WASAPI + IPolicyConfig + Per-App Mixer)
// ============================================================================

fn ensure_com_sta() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }
}

fn read_device_friendly_name(
    dev: &windows::Win32::Media::Audio::IMMDevice,
    fallback: &str,
) -> String {
    unsafe {
        if let Ok(store) = dev.OpenPropertyStore(STGM_READ) {
            if let Ok(pv) = store.GetValue(&PKEY_DEVICE_FRIENDLY_NAME) {
                if let Ok(pwstr) = PropVariantToStringAlloc(&pv) {
                    if let Ok(s) = pwstr.to_string() {
                        CoTaskMemFree(Some(pwstr.0 as *const c_void));
                        let trimmed = s.trim();
                        if !trimmed.is_empty() {
                            return trimmed.to_string();
                        }
                    } else {
                        CoTaskMemFree(Some(pwstr.0 as *const c_void));
                    }
                }
            }
        }
    }
    fallback.to_string()
}

fn shorten_device_name(full: &str) -> String {
    // e.g. "Speakers (Realtek(R) Audio)" -> "Speakers"
    if let Some(idx) = full.find('(') {
        let prefix = full[..idx].trim();
        if !prefix.is_empty() {
            return prefix.to_string();
        }
    }
    full.to_string()
}

fn enumerate_flow(
    enumerator: &IMMDeviceEnumerator,
    flow: EDataFlow,
    is_input: bool,
) -> Vec<AudioDeviceInfo> {
    let mut out = Vec::new();
    unsafe {
        let default_id = enumerator
            .GetDefaultAudioEndpoint(flow, eConsole)
            .ok()
            .and_then(|d| d.GetId().ok())
            .and_then(|p| {
                let s = p.to_string().ok();
                CoTaskMemFree(Some(p.0 as *const c_void));
                s
            })
            .unwrap_or_default();

        let Ok(coll) = enumerator.EnumAudioEndpoints(flow, DEVICE_STATE_ACTIVE) else {
            return out;
        };
        let count = coll.GetCount().unwrap_or(0);
        for i in 0..count {
            let Ok(dev) = coll.Item(i) else { continue };
            let id = match dev.GetId() {
                Ok(p) => {
                    let s = p.to_string().unwrap_or_default();
                    CoTaskMemFree(Some(p.0 as *const c_void));
                    s
                }
                Err(_) => continue,
            };
            if id.is_empty() {
                continue;
            }
            let name = read_device_friendly_name(
                &dev,
                if is_input { "Microphone" } else { "Audio Output" },
            );
            let (volume, muted) = match dev.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None) {
                Ok(ep) => {
                    let v = ep.GetMasterVolumeLevelScalar().unwrap_or(0.5).clamp(0.0, 1.0);
                    let m = ep.GetMute().map(|b| b.as_bool()).unwrap_or(false);
                    (v, m)
                }
                Err(_) => (0.5, false),
            };
            out.push(AudioDeviceInfo {
                is_default: id == default_id,
                id,
                name,
                is_input,
                volume,
                muted,
            });
        }
    }
    out.sort_by(|a, b| {
        b.is_default
            .cmp(&a.is_default)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    out
}

/// Lists all active Windows audio output and input endpoints with independent volumes.
pub fn list_audio_devices() -> (Vec<AudioDeviceInfo>, Vec<AudioDeviceInfo>) {
    ensure_com_sta();
    let Ok(enumerator) = (unsafe {
        CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL)
    }) else {
        return (Vec::new(), Vec::new());
    };
    let outputs = enumerate_flow(&enumerator, eRender, false);
    let inputs = enumerate_flow(&enumerator, eCapture, true);
    (outputs, inputs)
}

fn process_display_name(pid: u32) -> Option<String> {
    if pid == 0 {
        return None;
    }
    unsafe {
        let Ok(h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return None;
        };
        let mut buf = [0u16; 260];
        let len = GetModuleBaseNameW(h, None, &mut buf);
        let _ = CloseHandle(h);
        if len == 0 {
            return None;
        }
        let raw = String::from_utf16_lossy(&buf[..len as usize]);
        let stem = raw
            .strip_suffix(".exe")
            .or_else(|| raw.strip_suffix(".EXE"))
            .unwrap_or(&raw)
            .trim();
        if stem.is_empty() {
            return None;
        }
        // Capitalize first letter nicely
        let mut chars = stem.chars();
        let pretty = match chars.next() {
            Some(c) => format!("{}{}", c.to_uppercase(), chars.as_str()),
            None => stem.to_string(),
        };
        Some(pretty)
    }
}

/// Enumerates all active/recent application audio sessions across ALL active output devices
/// (e.g. Game on IEM + Spotify on Speaker simultaneously!).
pub fn list_audio_app_sessions() -> Vec<AudioAppSessionInfo> {
    ensure_com_sta();
    let mut out = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();

    unsafe {
        let Ok(enumerator) =
            CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL)
        else {
            return out;
        };
        let Ok(coll) = enumerator.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE) else {
            return out;
        };
        let dev_count = coll.GetCount().unwrap_or(0);
        for d_idx in 0..dev_count {
            let Ok(dev) = coll.Item(d_idx) else { continue };
            let dev_id = match dev.GetId() {
                Ok(p) => {
                    let s = p.to_string().unwrap_or_default();
                    CoTaskMemFree(Some(p.0 as *const c_void));
                    s
                }
                Err(_) => continue,
            };
            let dev_name = shorten_device_name(&read_device_friendly_name(&dev, "Output"));
            let Ok(mgr) = dev.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) else {
                continue;
            };
            let Ok(sess_enum) = mgr.GetSessionEnumerator() else {
                continue;
            };
            let s_count = sess_enum.GetCount().unwrap_or(0);
            for s_idx in 0..s_count {
                let Ok(ctrl) = sess_enum.GetSession(s_idx) else { continue };
                let state = ctrl.GetState().unwrap_or(AudioSessionStateInactive);
                if state != AudioSessionStateActive && state != AudioSessionStateInactive {
                    continue;
                }
                let Ok(ctrl2) = ctrl.cast::<IAudioSessionControl2>() else {
                    continue;
                };
                if ctrl2.IsSystemSoundsSession() == HRESULT(0) {
                    continue;
                }
                let pid = ctrl2.GetProcessId().unwrap_or(0);
                let mut app_name = process_display_name(pid);
                if app_name.is_none() {
                    if let Ok(dn) = ctrl.GetDisplayName() {
                        let s = dn.to_string().unwrap_or_default();
                        CoTaskMemFree(Some(dn.0 as *const c_void));
                        let t = s.trim();
                        if !t.is_empty() && !t.starts_with('@') {
                            app_name = Some(t.to_string());
                        }
                    }
                }
                if app_name.is_none() {
                    if let Ok(sid) = ctrl2.GetSessionIdentifier() {
                        let s = sid.to_string().unwrap_or_default();
                        CoTaskMemFree(Some(sid.0 as *const c_void));
                        // Extract exe name from path like "...\Spotify.exe%b..."
                        if let Some(exe_pos) = s.to_ascii_lowercase().find(".exe") {
                            let prefix = &s[..exe_pos];
                            if let Some(slash) = prefix.rfind('\\') {
                                let stem = prefix[slash + 1..].trim();
                                if !stem.is_empty() {
                                    let mut ch = stem.chars();
                                    let pretty = match ch.next() {
                                        Some(c) => format!("{}{}", c.to_uppercase(), ch.as_str()),
                                        None => stem.to_string(),
                                    };
                                    app_name = Some(pretty);
                                }
                            }
                        }
                    }
                }
                let Some(app_name) = app_name else {
                    continue;
                };
                let key = format!("{dev_id}|{pid}");
                if !seen.insert(key.clone()) {
                    continue;
                }
                let Ok(svol) = ctrl.cast::<ISimpleAudioVolume>() else {
                    continue;
                };
                let volume = svol.GetMasterVolume().unwrap_or(1.0).clamp(0.0, 1.0);
                let muted = svol.GetMute().map(|b| b.as_bool()).unwrap_or(false);
                out.push(AudioAppSessionInfo {
                    key,
                    app_name,
                    device_short: dev_name.clone(),
                    volume,
                    muted,
                });
            }
        }
    }
    out.sort_by(|a, b| a.app_name.to_lowercase().cmp(&b.app_name.to_lowercase()));
    out
}

fn with_app_session_volume<F>(session_key: &str, f: F)
where
    F: Fn(&ISimpleAudioVolume),
{
    let Some((dev_id, pid_str)) = session_key.split_once('|') else {
        return;
    };
    let Ok(target_pid) = pid_str.parse::<u32>() else {
        return;
    };
    ensure_com_sta();
    unsafe {
        let Ok(enumerator) =
            CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL)
        else {
            return;
        };
        let wide = HSTRING::from(dev_id);
        let Ok(dev) = enumerator.GetDevice(PCWSTR(wide.as_ptr())) else {
            return;
        };
        let Ok(mgr) = dev.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) else {
            return;
        };
        let Ok(sess_enum) = mgr.GetSessionEnumerator() else {
            return;
        };
        let count = sess_enum.GetCount().unwrap_or(0);
        for i in 0..count {
            let Ok(ctrl) = sess_enum.GetSession(i) else { continue };
            let Ok(ctrl2) = ctrl.cast::<IAudioSessionControl2>() else { continue };
            if ctrl2.GetProcessId().unwrap_or(0) == target_pid {
                if let Ok(svol) = ctrl.cast::<ISimpleAudioVolume>() {
                    f(&svol);
                }
            }
        }
    }
}

pub fn set_app_session_volume(session_key: &str, level: f32) {
    let clamped = level.clamp(0.0, 1.0);
    with_app_session_volume(session_key, |svol| unsafe {
        let _ = svol.SetMasterVolume(clamped, std::ptr::null());
        if clamped > 0.001 {
            let _ = svol.SetMute(false, std::ptr::null());
        }
    });
}

pub fn toggle_app_session_mute(session_key: &str) {
    with_app_session_volume(session_key, |svol| unsafe {
        let cur = svol.GetMute().map(|b| b.as_bool()).unwrap_or(false);
        let _ = svol.SetMute(!cur, std::ptr::null());
    });
}

fn with_device_endpoint<F>(device_id: &str, f: F)
where
    F: FnOnce(&IAudioEndpointVolume),
{
    if device_id.is_empty() {
        return;
    }
    ensure_com_sta();
    unsafe {
        let Ok(enumerator) =
            CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL)
        else {
            return;
        };
        let wide = HSTRING::from(device_id);
        let Ok(dev) = enumerator.GetDevice(PCWSTR(wide.as_ptr())) else {
            return;
        };
        if let Ok(ep) = dev.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None) {
            f(&ep);
        }
    }
}

pub fn set_audio_device_volume(device_id: &str, level: f32) {
    let clamped = level.clamp(0.0, 1.0);
    with_device_endpoint(device_id, |ep| unsafe {
        let _ = ep.SetMasterVolumeLevelScalar(clamped, std::ptr::null());
        if clamped > 0.001 {
            let _ = ep.SetMute(false, std::ptr::null());
        }
    });
}

pub fn toggle_audio_device_mute(device_id: &str) {
    with_device_endpoint(device_id, |ep| unsafe {
        let cur = ep.GetMute().map(|b| b.as_bool()).unwrap_or(false);
        let _ = ep.SetMute(!cur, std::ptr::null());
    });
}

// Minimal COM vtable definition for Windows' IPolicyConfig::SetDefaultEndpoint
const CLSID_POLICY_CONFIG_CLIENT: GUID = GUID::from_u128(0x870af99c_171d_4f9e_af0d_e63df40c2bc9);
const IID_IPOLICY_CONFIG: GUID = GUID::from_u128(0xf8679f50_850a_41cf_9c72_430f290290c8);

#[repr(C)]
struct IPolicyConfigVtbl {
    query_interface: *const c_void,
    add_ref: *const c_void,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
    get_mix_format: *const c_void,
    get_device_format: *const c_void,
    reset_device_format: *const c_void,
    set_device_format: *const c_void,
    get_processing_period: *const c_void,
    set_processing_period: *const c_void,
    get_share_mode: *const c_void,
    set_share_mode: *const c_void,
    get_property_value: *const c_void,
    set_property_value: *const c_void,
    set_default_endpoint: unsafe extern "system" fn(*mut c_void, PCWSTR, ERole) -> HRESULT,
}

#[repr(C)]
struct RawComObject {
    vtbl: *const IPolicyConfigVtbl,
}

/// Switches the Windows default audio endpoint (Output or Input) for Console, Multimedia, and Communications.
pub fn set_default_audio_device(device_id: &str) -> bool {
    if device_id.is_empty() {
        return false;
    }
    ensure_com_sta();
    unsafe {
        let Ok(unk) = CoCreateInstance::<_, windows::core::IUnknown>(
            &CLSID_POLICY_CONFIG_CLIENT,
            None,
            CLSCTX_ALL,
        ) else {
            return false;
        };
        let mut raw: *mut c_void = std::ptr::null_mut();
        let hr = unk.query(&IID_IPOLICY_CONFIG, &mut raw);
        if hr.is_err() || raw.is_null() {
            return false;
        }
        let obj = raw as *mut RawComObject;
        let vtbl = &*(*obj).vtbl;
        let wide = HSTRING::from(device_id);
        let r1 = (vtbl.set_default_endpoint)(raw, PCWSTR(wide.as_ptr()), eConsole);
        let _ = (vtbl.set_default_endpoint)(raw, PCWSTR(wide.as_ptr()), eMultimedia);
        let _ = (vtbl.set_default_endpoint)(raw, PCWSTR(wide.as_ptr()), eCommunications);
        (vtbl.release)(raw);
        r1.is_ok()
    }
}

// ============================================================================
// 2. CONNECTED PERIPHERALS + WIRELESS BATTERY (SetupAPI + XInput)
// ============================================================================

#[repr(C)]
struct XInputGamepad {
    w_buttons: u16,
    b_left_trigger: u8,
    b_right_trigger: u8,
    s_thumb_lx: i16,
    s_thumb_ly: i16,
    s_thumb_rx: i16,
    s_thumb_ry: i16,
}

#[repr(C)]
struct XInputState {
    dw_packet_number: u32,
    gamepad: XInputGamepad,
}

#[repr(C)]
struct XInputBatteryInfo {
    battery_type: u8,
    battery_level: u8,
}

fn scan_xinput_gamepads() -> Vec<PeripheralInfo> {
    let mut out = Vec::new();
    unsafe {
        let Ok(hmod) = LoadLibraryW(w!("xinput1_4.dll")) else {
            return out;
        };
        let Some(p_get_state) = GetProcAddress(hmod, s!("XInputGetState")) else {
            return out;
        };
        let p_get_bat = GetProcAddress(hmod, s!("XInputGetBatteryInformation"));

        type FnGetState = unsafe extern "system" fn(u32, *mut XInputState) -> u32;
        type FnGetBat = unsafe extern "system" fn(u32, u8, *mut XInputBatteryInfo) -> u32;
        let get_state: FnGetState = std::mem::transmute(p_get_state);
        let get_bat: Option<FnGetBat> = p_get_bat.map(|p| std::mem::transmute(p));

        for slot in 0..4u32 {
            let mut st = std::mem::zeroed::<XInputState>();
            if get_state(slot, &mut st) == 0 {
                let mut wireless = false;
                let mut bat_pct = -1i32;
                if let Some(gb) = get_bat {
                    let mut bi = XInputBatteryInfo {
                        battery_type: 0,
                        battery_level: 0,
                    };
                    if gb(slot, 0, &mut bi) == 0 {
                        match bi.battery_type {
                            1 => {
                                wireless = false;
                                bat_pct = -1;
                            }
                            2 | 3 => {
                                wireless = true;
                                bat_pct = match bi.battery_level {
                                    0 => 10,
                                    1 => 35,
                                    2 => 70,
                                    _ => 100,
                                };
                            }
                            _ => {}
                        }
                    }
                }
                out.push(PeripheralInfo {
                    id: format!("xinput-{slot}"),
                    name: format!("Xbox Controller #{}", slot + 1),
                    kind: "gamepad".to_string(),
                    wireless,
                    battery_percent: bat_pct,
                });
            }
        }
    }
    out
}

fn read_devprop_string(
    hdev: windows::Win32::Devices::DeviceAndDriverInstallation::HDEVINFO,
    info: &SP_DEVINFO_DATA,
    key: &DEVPROPKEY,
) -> Option<String> {
    unsafe {
        let mut prop_type = DEVPROPTYPE(0);
        let mut buf = vec![0u16; 256];
        let mut req = 0u32;
        let ok = SetupDiGetDevicePropertyW(
            hdev,
            info,
            key,
            &mut prop_type,
            Some(std::slice::from_raw_parts_mut(
                buf.as_mut_ptr() as *mut u8,
                buf.len() * 2,
            )),
            Some(&mut req),
            0,
        );
        if ok.is_ok() && prop_type == DEVPROP_TYPE_STRING {
            let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
            let s = String::from_utf16_lossy(&buf[..len]).trim().to_string();
            if !s.is_empty() {
                return Some(s);
            }
        }
    }
    None
}

fn read_devprop_byte(
    hdev: windows::Win32::Devices::DeviceAndDriverInstallation::HDEVINFO,
    info: &SP_DEVINFO_DATA,
    key: &DEVPROPKEY,
) -> Option<u8> {
    unsafe {
        let mut prop_type = DEVPROPTYPE(0);
        let mut val = [0u8; 4];
        let mut req = 0u32;
        let ok = SetupDiGetDevicePropertyW(
            hdev,
            info,
            key,
            &mut prop_type,
            Some(&mut val),
            Some(&mut req),
            0,
        );
        if ok.is_ok() && prop_type == DEVPROP_TYPE_BYTE {
            return Some(val[0]);
        }
    }
    None
}

fn read_devprop_guid(
    hdev: windows::Win32::Devices::DeviceAndDriverInstallation::HDEVINFO,
    info: &SP_DEVINFO_DATA,
    key: &DEVPROPKEY,
) -> Option<u128> {
    unsafe {
        let mut prop_type = DEVPROPTYPE(0);
        let mut bytes = [0u8; 16];
        let mut req = 0u32;
        let ok = SetupDiGetDevicePropertyW(
            hdev,
            info,
            key,
            &mut prop_type,
            Some(&mut bytes),
            Some(&mut req),
            0,
        );
        if ok.is_ok() && prop_type == DEVPROP_TYPE_GUID {
            return Some(u128::from_le_bytes(bytes));
        }
    }
    None
}

/// Well-known ContainerId reported by Windows for phantom/virtual composite
/// devices that are not tied to real hardware.
const INVALID_CONTAINER_ID: u128 = 0xFFFF_FFFF_FFFF_FFFF_0000_0000_0000_0000;

fn read_device_instance_id(
    hdev: windows::Win32::Devices::DeviceAndDriverInstallation::HDEVINFO,
    info: &SP_DEVINFO_DATA,
) -> String {
    unsafe {
        let mut buf = vec![0u16; 512];
        let mut req = 0u32;
        if SetupDiGetDeviceInstanceIdW(hdev, info, Some(&mut buf), Some(&mut req)).is_ok() {
            let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
            return String::from_utf16_lossy(&buf[..len]);
        }
    }
    String::new()
}

fn is_generic_name(name: &str) -> bool {
    let low = name.to_ascii_lowercase();
    low == "hid-compliant mouse"
        || low == "hid keyboard device"
        || low == "hid-compliant game controller"
        || low == "standard ps/2 keyboard"
        || low == "usb input device"
        || low == "usb composite device"
        || low == "microsoft bluetooth le enumerator"
}

fn looks_wireless_name(name: &str) -> bool {
    let low = name.to_ascii_lowercase();
    low.contains("dongle")
        || low.contains("2.4g")
        || low.contains("wireless")
        || low.contains("bluetooth")
        || low.contains("receiver")
        || low.contains("lightspeed")
        || low.contains("hyperspeed")
}

fn classify_peripheral(class_name: &str, name: &str) -> Option<&'static str> {
    let cls = class_name.to_ascii_lowercase();
    let low = name.to_ascii_lowercase();

    if low.contains("virtual") || low.contains("rdp") || low.contains("terminal server") {
        return None;
    }

    if cls == "mouse" {
        return Some("mouse");
    }
    if cls == "keyboard" {
        return Some("keyboard");
    }
    // Only classify real controllers here. Generic composite interfaces such as
    // "HID-compliant system controller" belong to keyboards/mice dongles and must
    // not turn the whole container into a gamepad.
    let controller_name = low.contains("gamepad")
        || low.contains("joystick")
        || low.contains("dualsense")
        || low.contains("dualshock")
        || low.contains("xbox")
        || low.contains("8bitdo")
        || low.contains("gamesir")
        || low.contains("flydigi")
        || low.contains("pro controller")
        || low.contains("wireless controller")
        || low.contains("game controller")
        || (low.contains("controller")
            && !low.contains("system controller")
            && !low.contains("consumer control"));
    if controller_name
        && (cls == "hidclass"
            || cls == "xboxcomposite"
            || cls == "bluetooth"
            || cls == "media")
    {
        return Some("gamepad");
    }
    if cls == "bluetooth" {
        if low.contains("mouse")
            || low.contains("mx master")
            || low.contains("mx anywhere")
            || low.contains("viper")
            || low.contains("superlight")
            || low.contains("deathadder")
        {
            return Some("mouse");
        }
        if low.contains("keyboard")
            || low.contains("keychron")
            || low.contains("mx keys")
            || low.contains("nuphy")
            || low.contains("wooting")
        {
            return Some("keyboard");
        }
    }
    None
}

/// Queries live battery percentage (0..=100) from Compx / VXE / VGN / ATK 2.4GHz
/// wireless mouse dongles (`VID_3554`) over their 17-byte vendor HID interface (`MI_01&COL05`).
fn query_compx_vxe_battery() -> Option<i32> {
    unsafe {
        let Ok(hdev) = SetupDiGetClassDevsW(
            Some(&GUID_DEVINTERFACE_HID),
            None,
            None,
            DIGCF_PRESENT | DIGCF_DEVICEINTERFACE,
        ) else {
            return None;
        };

        let mut found_bat: Option<i32> = None;
        let mut idx = 0u32;
        loop {
            let mut if_data = SP_DEVICE_INTERFACE_DATA {
                cbSize: std::mem::size_of::<SP_DEVICE_INTERFACE_DATA>() as u32,
                ..Default::default()
            };
            if SetupDiEnumDeviceInterfaces(hdev, None, &GUID_DEVINTERFACE_HID, idx, &mut if_data)
                .is_err()
            {
                break;
            }
            idx += 1;

            let mut req_size = 0u32;
            let _ = SetupDiGetDeviceInterfaceDetailW(
                hdev,
                &if_data,
                None,
                0,
                Some(&mut req_size),
                None,
            );
            if req_size < 8 || req_size > 2048 {
                continue;
            }
            let mut buf = vec![0u8; req_size as usize];
            let detail = buf.as_mut_ptr() as *mut SP_DEVICE_INTERFACE_DETAIL_DATA_W;
            (*detail).cbSize = std::mem::size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>() as u32;
            if SetupDiGetDeviceInterfaceDetailW(
                hdev,
                &if_data,
                Some(detail),
                req_size,
                None,
                None,
            )
            .is_err()
            {
                continue;
            }

            let path_ptr = &(*detail).DevicePath as *const u16;
            let mut len = 0usize;
            while *path_ptr.add(len) != 0 && len < 512 {
                len += 1;
            }
            let path = String::from_utf16_lossy(std::slice::from_raw_parts(path_ptr, len));
            let low = path.to_ascii_lowercase();
            // Target Compx / VXE / VGN / ATK vendor battery channel (VID_3554, MI_01, COL05)
            if !low.contains("vid_3554") || !low.contains("mi_01") || !low.contains("col05") {
                continue;
            }

            let wide = HSTRING::from(path);
            let Ok(fh) = CreateFileW(
                PCWSTR(wide.as_ptr()),
                GENERIC_READ.0 | GENERIC_WRITE.0,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                None,
                OPEN_EXISTING,
                FILE_FLAG_OVERLAPPED,
                None,
            ) else {
                continue;
            };
            if fh == INVALID_HANDLE_VALUE {
                continue;
            }

            // Standard 17-byte Compx/VXE battery request: [0x08, 0x04, 0..0, 0x49]
            let req: [u8; 17] = [
                0x08, 0x04, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x49,
            ];
            let mut ov_w = OVERLAPPED::default();
            if let Ok(ev_w) = CreateEventW(None, true, false, None) {
                ov_w.hEvent = ev_w;
                let mut written = 0u32;
                if WriteFile(fh, Some(&req), Some(&mut written), Some(&mut ov_w)).is_err() {
                    if WaitForSingleObject(ev_w, 150) == WAIT_OBJECT_0 {
                        let _ = GetOverlappedResult(fh, &ov_w, &mut written, false);
                    } else {
                        let _ = CancelIoEx(fh, Some(&ov_w));
                    }
                }
                let _ = CloseHandle(ev_w);
            }

            let mut resp = [0u8; 17];
            let mut ov_r = OVERLAPPED::default();
            if let Ok(ev_r) = CreateEventW(None, true, false, None) {
                ov_r.hEvent = ev_r;
                let mut read = 0u32;
                let ok_imm = ReadFile(fh, Some(&mut resp), Some(&mut read), Some(&mut ov_r)).is_ok();
                if !ok_imm {
                    if WaitForSingleObject(ev_r, 250) == WAIT_OBJECT_0 {
                        let _ = GetOverlappedResult(fh, &ov_r, &mut read, false);
                    } else {
                        let _ = CancelIoEx(fh, Some(&ov_r));
                    }
                }
                let _ = CloseHandle(ev_r);

                if read >= 7 && resp[0] == 0x08 && resp[1] == 0x04 && resp[6] <= 100 {
                    found_bat = Some(resp[6] as i32);
                }
            }

            let _ = CloseHandle(fh);
            if found_bat.is_some() {
                break;
            }
        }

        let _ = SetupDiDestroyDeviceInfoList(hdev);
        found_bat
    }
}

/// Enumerates connected Mice, Keyboards, and Joysticks/Gamepads using real USB
/// `BusReportedDeviceDesc` product names and wireless Bluetooth/XInput/2.4GHz HID battery levels.
pub fn list_peripherals() -> Vec<PeripheralInfo> {
    // Home/System peripheral list intentionally shows only active physical
    // mouse and keyboard devices (no controllers, virtual or duplicate nodes).
    let mut results: Vec<PeripheralInfo> = Vec::new();
    let vxe_bat = query_compx_vxe_battery();
    let mut container_battery: HashMap<u128, i32> = HashMap::new();
    let mut container_real_name: HashMap<u128, String> = HashMap::new();
    let mut container_wireless: HashSet<u128> = HashSet::new();

    struct RawEntry {
        name: String,
        kind: &'static str,
        wireless: bool,
        battery: i32,
        container: Option<u128>,
    }
    let mut raw_entries: Vec<RawEntry> = Vec::new();

    unsafe {
        let Ok(hdev) = SetupDiGetClassDevsW(None, None, None, DIGCF_PRESENT | DIGCF_ALLCLASSES)
        else {
            return results;
        };

        let mut idx = 0u32;
        loop {
            let mut info = SP_DEVINFO_DATA {
                cbSize: std::mem::size_of::<SP_DEVINFO_DATA>() as u32,
                ..Default::default()
            };
            if SetupDiEnumDeviceInfo(hdev, idx, &mut info).is_err() {
                break;
            }
            idx += 1;

            let container = read_devprop_guid(hdev, &info, &DEVPKEY_Device_ContainerId)
                .filter(|&cid| cid != INVALID_CONTAINER_ID);
            let instance_id = read_device_instance_id(hdev, &info).to_ascii_lowercase();
            if instance_id.contains("vhidev")
                || instance_id.starts_with("root\\")
                || instance_id.contains("synthetic")
            {
                continue;
            }
            let enumerator = read_devprop_string(hdev, &info, &DEVPKEY_Device_EnumeratorName)
                .unwrap_or_default()
                .to_ascii_uppercase();
            let is_bt = enumerator.starts_with("BTH");

            if let Some(cid) = container {
                if is_bt {
                    container_wireless.insert(cid);
                }
                if let Some(bat) = read_devprop_byte(hdev, &info, &DEVPKEY_BLUETOOTH_BATTERY) {
                    if bat <= 100 {
                        container_battery.insert(cid, bat as i32);
                        container_wireless.insert(cid);
                    }
                }
                // Capture real USB/BT product name from BusReportedDeviceDesc (e.g. "VXE Mouse 1K Dongle")
                if let Some(bus_desc) =
                    read_devprop_string(hdev, &info, &DEVPKEY_Device_BusReportedDeviceDesc)
                {
                    if !is_generic_name(&bus_desc) {
                        if looks_wireless_name(&bus_desc) {
                            container_wireless.insert(cid);
                        }
                        container_real_name.entry(cid).or_insert(bus_desc);
                    }
                }
                if is_bt {
                    if let Some(fnm) = read_devprop_string(hdev, &info, &DEVPKEY_Device_FriendlyName)
                    {
                        if !is_generic_name(&fnm) {
                            container_real_name.entry(cid).or_insert(fnm);
                        }
                    }
                }
            }

            let class_name =
                read_devprop_string(hdev, &info, &DEVPKEY_Device_Class).unwrap_or_default();
            let friendly = read_devprop_string(hdev, &info, &DEVPKEY_Device_FriendlyName)
                .or_else(|| read_devprop_string(hdev, &info, &DEVPKEY_Device_DeviceDesc))
                .unwrap_or_default();
            if friendly.is_empty() {
                continue;
            }

            let low_name = friendly.to_ascii_lowercase();
            if low_name.contains("virtual") || low_name.contains("synthetic") {
                continue;
            }
            if let Some(kind) = classify_peripheral(&class_name, &friendly) {
                if kind != "mouse" && kind != "keyboard" {
                    continue;
                }
                let bat = read_devprop_byte(hdev, &info, &DEVPKEY_BLUETOOTH_BATTERY)
                    .filter(|&b| b <= 100)
                    .map(|b| b as i32)
                    .unwrap_or(-1);
                raw_entries.push(RawEntry {
                    name: friendly,
                    kind,
                    wireless: is_bt || bat >= 0,
                    battery: bat,
                    container,
                });
            }
        }

        let _ = SetupDiDestroyDeviceInfoList(hdev);
    }

    // Group & deduplicate by container ID (so a composite mouse dongle that also exposes
    // a keyboard macro interface isn't listed twice as both a Mouse AND a Keyboard!)
    let mut by_container: HashMap<u128, PeripheralInfo> = HashMap::new();
    let mut no_container: HashMap<(String, String), PeripheralInfo> = HashMap::new();
    let has_xinput = !results.is_empty();

    for mut e in raw_entries {
        if let Some(cid) = e.container {
            if container_wireless.contains(&cid) {
                e.wireless = true;
            }
            if e.battery < 0 {
                if let Some(&b) = container_battery.get(&cid) {
                    e.battery = b;
                    e.wireless = true;
                }
            }
            if is_generic_name(&e.name) {
                if let Some(better) = container_real_name.get(&cid) {
                    e.name = better.clone();
                }
            }
            if looks_wireless_name(&e.name) {
                e.wireless = true;
            }
            if has_xinput && e.kind == "gamepad" && e.name.to_ascii_lowercase().contains("xbox") {
                continue;
            }
            // If name clearly indicates Mouse (e.g. "VXE Mouse 1K Dongle"), prefer kind="mouse".
            // Otherwise for dual-interface keyboard dongles (e.g. "2.4G Dongle" exposing media/mouse keys),
            // keep kind="keyboard"!
            let low = e.name.to_ascii_lowercase();
            let resolved_kind = if low.contains("mouse") {
                "mouse"
            } else if low.contains("keyboard") {
                "keyboard"
            } else {
                e.kind
            };
            by_container
                .entry(cid)
                .and_modify(|existing| {
                    if e.battery >= 0 && existing.battery_percent < 0 {
                        existing.battery_percent = e.battery;
                    }
                    if e.wireless {
                        existing.wireless = true;
                    }
                    // A composite dongle can expose both keyboard and mouse
                    // interfaces under one container. Prefer mouse unless the
                    // product name explicitly says keyboard, so the same physical
                    // device is never listed twice as two keyboards.
                    if existing.kind == "gamepad" && resolved_kind != "gamepad" {
                        existing.kind = resolved_kind.to_string();
                        existing.id = format!("{resolved_kind}-{cid:x}");
                    } else if existing.kind == "keyboard"
                        && resolved_kind == "mouse"
                        && !low.contains("keyboard")
                    {
                        existing.kind = "mouse".to_string();
                        existing.id = format!("mouse-{cid:x}");
                    }
                })
                .or_insert_with(|| PeripheralInfo {
                    id: format!("{resolved_kind}-{cid:x}"),
                    name: e.name,
                    kind: resolved_kind.to_string(),
                    wireless: e.wireless,
                    battery_percent: e.battery,
                });
        } else {
            if has_xinput && e.kind == "gamepad" && e.name.to_ascii_lowercase().contains("xbox") {
                continue;
            }
            let key = (e.kind.to_string(), e.name.to_ascii_lowercase());
            no_container.entry(key).or_insert_with(|| PeripheralInfo {
                id: format!("{}-{}", e.kind, e.name),
                name: e.name,
                kind: e.kind.to_string(),
                wireless: e.wireless,
                battery_percent: e.battery,
            });
        }
    }

    let mut all_p: Vec<PeripheralInfo> = by_container.into_values().collect();
    all_p.extend(no_container.into_values());

    let named_kinds: HashSet<String> = all_p
        .iter()
        .filter(|p| !is_generic_name(&p.name))
        .map(|p| p.kind.clone())
        .collect();

    for mut p in all_p {
        if p.kind != "mouse" && p.kind != "keyboard" {
            continue;
        }
        if is_generic_name(&p.name) && named_kinds.contains(&p.kind) {
            continue;
        }
        // Attach live 2.4GHz HID battery % for Compx / VXE / VGN / ATK wireless mice
        if p.battery_percent < 0 && p.kind == "mouse" {
            let low = p.name.to_ascii_lowercase();
            if low.contains("vxe") || low.contains("vgn") || low.contains("atk") {
                if let Some(b) = vxe_bat {
                    p.battery_percent = b;
                    p.wireless = true;
                }
            }
        }
        results.push(p);
    }

    results.sort_by(|a, b| {
        let rank = |k: &str| match k {
            "gamepad" => 0,
            "mouse" => 1,
            "keyboard" => 2,
            _ => 3,
        };
        rank(&a.kind)
            .cmp(&rank(&b.kind))
            .then_with(|| (b.battery_percent >= 0).cmp(&(a.battery_percent >= 0)))
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    results
}

// ============================================================================
// 3. DISPLAY BRIGHTNESS (DDC/CI via dxva2.dll) + KEEP AWAKE + NIGHT LIGHT
// ============================================================================

#[repr(C)]
struct PhysicalMonitor {
    h_physical_monitor: HANDLE,
    sz_description: [u16; 128],
}

type FnGetNumPhys = unsafe extern "system" fn(HMONITOR, *mut u32) -> BOOL;
type FnGetPhys = unsafe extern "system" fn(HMONITOR, u32, *mut PhysicalMonitor) -> BOOL;
type FnDestroyPhys = unsafe extern "system" fn(u32, *const PhysicalMonitor) -> BOOL;
type FnGetBright = unsafe extern "system" fn(HANDLE, *mut u32, *mut u32, *mut u32) -> BOOL;
type FnSetBright = unsafe extern "system" fn(HANDLE, u32) -> BOOL;

struct Dxva2Fns {
    get_num: FnGetNumPhys,
    get_phys: FnGetPhys,
    destroy_phys: FnDestroyPhys,
    get_bright: FnGetBright,
    set_bright: FnSetBright,
}

unsafe fn load_dxva2() -> Option<Dxva2Fns> {
    unsafe {
        let hmod = LoadLibraryW(w!("dxva2.dll")).ok()?;
        let p1 = GetProcAddress(hmod, s!("GetNumberOfPhysicalMonitorsFromHMONITOR"))?;
        let p2 = GetProcAddress(hmod, s!("GetPhysicalMonitorsFromHMONITOR"))?;
        let p3 = GetProcAddress(hmod, s!("DestroyPhysicalMonitors"))?;
        let p4 = GetProcAddress(hmod, s!("GetMonitorBrightness"))?;
        let p5 = GetProcAddress(hmod, s!("SetMonitorBrightness"))?;
        Some(Dxva2Fns {
            get_num: std::mem::transmute(p1),
            get_phys: std::mem::transmute(p2),
            destroy_phys: std::mem::transmute(p3),
            get_bright: std::mem::transmute(p4),
            set_bright: std::mem::transmute(p5),
        })
    }
}

unsafe extern "system" fn collect_hmonitors(
    hmon: HMONITOR,
    _hdc: HDC,
    _rc: *mut RECT,
    lparam: LPARAM,
) -> BOOL {
    unsafe {
        let list = &mut *(lparam.0 as *mut Vec<HMONITOR>);
        list.push(hmon);
    }
    BOOL(1)
}

fn enumerate_hmonitors() -> Vec<HMONITOR> {
    let mut mons = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(
            None,
            None,
            Some(collect_hmonitors),
            LPARAM(&mut mons as *mut Vec<HMONITOR> as isize),
        );
    }
    mons
}

/// Lists all DDC/CI-capable external monitors with their current brightness (0..=100).
pub fn list_display_monitors() -> Vec<DisplayMonitorInfo> {
    let mut out = Vec::new();
    let Some(dx) = (unsafe { load_dxva2() }) else {
        return out;
    };
    let hmons = enumerate_hmonitors();
    let mut global_idx = 0i32;

    for hmon in hmons {
        unsafe {
            let mut count = 0u32;
            if !(dx.get_num)(hmon, &mut count).as_bool() || count == 0 {
                continue;
            }
            let mut phys: Vec<PhysicalMonitor> = (0..count)
                .map(|_| PhysicalMonitor {
                    h_physical_monitor: HANDLE::default(),
                    sz_description: [0u16; 128],
                })
                .collect();
            if !(dx.get_phys)(hmon, count, phys.as_mut_ptr()).as_bool() {
                continue;
            }
            for pm in &phys {
                let mut min_b = 0u32;
                let mut cur_b = 0u32;
                let mut max_b = 100u32;
                if (dx.get_bright)(pm.h_physical_monitor, &mut min_b, &mut cur_b, &mut max_b)
                    .as_bool()
                {
                    let len = pm
                        .sz_description
                        .iter()
                        .position(|&c| c == 0)
                        .unwrap_or(pm.sz_description.len());
                    let raw_name = String::from_utf16_lossy(&pm.sz_description[..len])
                        .trim()
                        .to_string();
                    let name = if raw_name.is_empty()
                        || raw_name.eq_ignore_ascii_case("Generic PnP Monitor")
                    {
                        format!("Display {}", global_idx + 1)
                    } else {
                        raw_name
                    };
                    let pct = if max_b > min_b {
                        (((cur_b.saturating_sub(min_b)) as f32 / (max_b - min_b) as f32) * 100.0)
                            .round() as i32
                    } else {
                        cur_b as i32
                    };
                    out.push(DisplayMonitorInfo {
                        index: global_idx,
                        name,
                        brightness: pct.clamp(0, 100),
                    });
                }
                global_idx += 1;
            }
            let _ = (dx.destroy_phys)(count, phys.as_ptr());
        }
    }
    out
}

/// Sets DDC/CI brightness (0..=100) for a specific physical monitor by index.
pub fn set_display_brightness(target_index: i32, percent: i32) {
    let Some(dx) = (unsafe { load_dxva2() }) else {
        return;
    };
    let clamped = percent.clamp(0, 100) as f32 / 100.0;
    let hmons = enumerate_hmonitors();
    let mut global_idx = 0i32;

    for hmon in hmons {
        unsafe {
            let mut count = 0u32;
            if !(dx.get_num)(hmon, &mut count).as_bool() || count == 0 {
                continue;
            }
            let mut phys: Vec<PhysicalMonitor> = (0..count)
                .map(|_| PhysicalMonitor {
                    h_physical_monitor: HANDLE::default(),
                    sz_description: [0u16; 128],
                })
                .collect();
            if !(dx.get_phys)(hmon, count, phys.as_mut_ptr()).as_bool() {
                continue;
            }
            for pm in &phys {
                if global_idx == target_index {
                    let mut min_b = 0u32;
                    let mut cur_b = 0u32;
                    let mut max_b = 100u32;
                    if (dx.get_bright)(pm.h_physical_monitor, &mut min_b, &mut cur_b, &mut max_b)
                        .as_bool()
                    {
                        let target = min_b + ((max_b.saturating_sub(min_b)) as f32 * clamped).round() as u32;
                        if (dx.set_bright)(pm.h_physical_monitor, target).as_bool() {
                            crate::notch_hud::publish_brightness(percent.clamp(0, 100));
                        }
                    }
                }
                global_idx += 1;
            }
            let _ = (dx.destroy_phys)(count, phys.as_ptr());
        }
    }
}

pub fn is_keep_awake() -> bool {
    KEEP_AWAKE_ENABLED.load(Ordering::Acquire)
}

pub fn toggle_keep_awake() -> bool {
    let next = !KEEP_AWAKE_ENABLED.load(Ordering::Acquire);
    KEEP_AWAKE_ENABLED.store(next, Ordering::Release);
    unsafe {
        if next {
            let _ = SetThreadExecutionState(ES_CONTINUOUS | ES_DISPLAY_REQUIRED | ES_SYSTEM_REQUIRED);
        } else {
            let _ = SetThreadExecutionState(ES_CONTINUOUS);
        }
    }
    next
}

pub fn open_night_light_settings() {
    unsafe {
        let _ = ShellExecuteW(
            None,
            w!("open"),
            w!("ms-settings:nightlight"),
            None,
            None,
            SW_SHOWNORMAL,
        );
    }
}
