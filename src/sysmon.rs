//! System Resource Monitor integration.
//!
//! Measures real CPU, RAM, and GPU utilization using native Windows APIs:
//! - CPU: `GetSystemTimes` (kernel, user, idle delta)
//! - RAM: `GlobalMemoryStatusEx`
//! - GPU Memory: DXGI `IDXGIAdapter3::QueryVideoMemoryInfo`
//! - GPU Usage: Windows Performance Counters (PDH) or gracefully distinguished unavailable.

#![allow(dead_code)]

use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;
use windows::core::Interface;
use windows::Win32::Foundation::FILETIME;
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, IDXGIAdapter1, IDXGIAdapter3, IDXGIFactory1, DXGI_MEMORY_SEGMENT_GROUP_LOCAL,
    DXGI_QUERY_VIDEO_MEMORY_INFO,
};
use windows::Win32::System::Performance::{
    PdhAddEnglishCounterW, PdhCloseQuery, PdhCollectQueryData, PdhGetFormattedCounterArrayW,
    PdhOpenQueryW, PDH_FMT_COUNTERVALUE_ITEM_W, PDH_FMT_DOUBLE, PDH_HCOUNTER, PDH_HQUERY, PDH_MORE_DATA,
};
use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows::Win32::System::Threading::GetSystemTimes;

#[derive(Clone, Debug, PartialEq)]
pub struct SystemMetrics {
    pub cpu_percent: f32,           // 0.0 - 100.0
    pub ram_percent: f32,           // 0.0 - 100.0
    pub ram_used_gb: f32,
    pub ram_total_gb: f32,
    pub gpu_percent: Option<f32>,   // None if unsupported/unavailable
    pub vram_used_gb: Option<f32>,  // None if unsupported
    pub vram_total_gb: Option<f32>,
    pub gpu_name: String,
}

impl Default for SystemMetrics {
    fn default() -> Self {
        Self {
            cpu_percent: 0.0,
            ram_percent: 0.0,
            ram_used_gb: 0.0,
            ram_total_gb: 0.0,
            gpu_percent: None,
            vram_used_gb: None,
            vram_total_gb: None,
            gpu_name: String::new(),
        }
    }
}

struct SysmonState {
    last_query: Option<Instant>,
    cached_metrics: SystemMetrics,
    prev_idle: u64,
    prev_kernel: u64,
    prev_user: u64,
    pdh_query: Option<PDH_HQUERY>,
    pdh_counter: Option<PDH_HCOUNTER>,
    pdh_initialized: bool,
    pdh_queries_count: u32,
    gpu_name_cached: Option<String>,
    /// Adapter used for VRAM queries, resolved once. Creating a DXGI factory
    /// every refresh (once per second) churns driver allocations.
    vram_adapter: Option<(IDXGIAdapter3, String, usize)>,
    /// Reused buffer for the PDH counter array (avoids a fresh allocation per tick).
    pdh_buf: Vec<u8>,
}

unsafe impl Send for SysmonState {}
unsafe impl Sync for SysmonState {}

static SYSMON_STATE: OnceLock<Arc<Mutex<SysmonState>>> = OnceLock::new();

fn get_sysmon_state() -> &'static Arc<Mutex<SysmonState>> {
    SYSMON_STATE.get_or_init(|| {
        let (idle, kernel, user) = read_system_times_raw();
        Arc::new(Mutex::new(SysmonState {
            last_query: None,
            cached_metrics: SystemMetrics::default(),
            prev_idle: idle,
            prev_kernel: kernel,
            prev_user: user,
            pdh_query: None,
            pdh_counter: None,
            pdh_initialized: false,
            pdh_queries_count: 0,
            gpu_name_cached: None,
            vram_adapter: None,
            pdh_buf: Vec::new(),
        }))
    })
}

fn filetime_to_u64(ft: FILETIME) -> u64 {
    ((ft.dwHighDateTime as u64) << 32) | (ft.dwLowDateTime as u64)
}

fn read_system_times_raw() -> (u64, u64, u64) {
    let mut idle = FILETIME::default();
    let mut kernel = FILETIME::default();
    let mut user = FILETIME::default();
    unsafe {
        if GetSystemTimes(Some(&mut idle), Some(&mut kernel), Some(&mut user)).is_ok() {
            (
                filetime_to_u64(idle),
                filetime_to_u64(kernel),
                filetime_to_u64(user),
            )
        } else {
            (0, 0, 0)
        }
    }
}

/// Retrieves the current system resource usage metrics.
/// Throttles query to `interval_secs` (minimum 800ms) to preserve minimal CPU overhead.
pub fn get_system_metrics(interval_secs: i32) -> SystemMetrics {
    let state_arc = get_sysmon_state();
    let mut state = state_arc.lock().unwrap();

    let min_interval_ms = (interval_secs.max(1) as u128) * 800;
    if let Some(last) = state.last_query {
        if last.elapsed().as_millis() < min_interval_ms {
            return state.cached_metrics.clone();
        }
    }

    // 1. Calculate CPU %
    let (curr_idle, curr_kernel, curr_user) = read_system_times_raw();
    let delta_idle = curr_idle.saturating_sub(state.prev_idle);
    let delta_kernel = curr_kernel.saturating_sub(state.prev_kernel);
    let delta_user = curr_user.saturating_sub(state.prev_user);
    state.prev_idle = curr_idle;
    state.prev_kernel = curr_kernel;
    state.prev_user = curr_user;

    let sys_total = delta_kernel + delta_user;
    let cpu_percent = if sys_total > 0 && sys_total >= delta_idle {
        let active = sys_total - delta_idle;
        ((active as f64 / sys_total as f64) * 100.0).clamp(0.0, 100.0) as f32
    } else {
        0.0
    };

    // 2. Calculate RAM %
    let mut mem = MEMORYSTATUSEX::default();
    mem.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
    let (ram_percent, ram_used_gb, ram_total_gb) = unsafe {
        if GlobalMemoryStatusEx(&mut mem).is_ok() {
            let total_gb = mem.ullTotalPhys as f64 / 1_073_741_824.0;
            let avail_gb = mem.ullAvailPhys as f64 / 1_073_741_824.0;
            let used_gb = (total_gb - avail_gb).max(0.0);
            (mem.dwMemoryLoad as f32, used_gb as f32, total_gb as f32)
        } else {
            (0.0, 0.0, 0.0)
        }
    };

    // On the very first call (synchronous initial UI construction before the window is
    // shown), skip heavy DXGI adapter enumeration and PDH counter DLL loading so the
    // launcher window appears immediately at boot. Subsequent ticks populate GPU/VRAM.
    if state.last_query.is_none() {
        let initial_metrics = SystemMetrics {
            cpu_percent,
            ram_percent,
            ram_used_gb,
            ram_total_gb,
            gpu_percent: None,
            vram_used_gb: None,
            vram_total_gb: None,
            gpu_name: String::new(),
        };
        state.cached_metrics = initial_metrics.clone();
        state.last_query = Some(Instant::now());
        return initial_metrics;
    }

    // 3. Query GPU VRAM via DXGI
    let (gpu_name, vram_used_gb, vram_total_gb) = query_dxgi_vram(&mut state);

    // 4. Query GPU Usage via PDH counter
    let gpu_percent = query_gpu_percent(&mut state);

    let metrics = SystemMetrics {
        cpu_percent,
        ram_percent,
        ram_used_gb,
        ram_total_gb,
        gpu_percent,
        vram_used_gb,
        vram_total_gb,
        gpu_name,
    };

    state.cached_metrics = metrics.clone();
    state.last_query = Some(Instant::now());
    metrics
}

fn resolve_vram_adapter() -> Option<(IDXGIAdapter3, String, usize)> {
    unsafe {
        let factory = CreateDXGIFactory1::<IDXGIFactory1>().ok()?;
        let mut adapter_idx = 0;
        let mut best: Option<(IDXGIAdapter1, usize)> = None;
        while let Ok(adapter) = factory.EnumAdapters1(adapter_idx) {
            adapter_idx += 1;
            if let Ok(desc) = adapter.GetDesc1() {
                // Ignore Microsoft Basic Render Driver software adapter
                if (desc.Flags & 2) == 0 {
                    let dedicated = desc.DedicatedVideoMemory;
                    if best.as_ref().map_or(true, |(_, d)| dedicated > *d) {
                        best = Some((adapter, dedicated));
                    }
                }
            }
        }
        let (adapter, dedicated) = best?;
        let name = adapter
            .GetDesc1()
            .map(|desc| {
                let n = desc.Description.iter().position(|&c| c == 0).unwrap_or(desc.Description.len());
                String::from_utf16_lossy(&desc.Description[..n])
            })
            .unwrap_or_else(|_| "GPU".to_string());
        let adapter3 = adapter.cast::<IDXGIAdapter3>().ok()?;
        Some((adapter3, name, dedicated))
    }
}

fn query_dxgi_vram(state: &mut SysmonState) -> (String, Option<f32>, Option<f32>) {
    if state.vram_adapter.is_none() {
        state.vram_adapter = resolve_vram_adapter();
    }
    let Some((adapter3, name, dedicated)) = state.vram_adapter.as_ref() else {
        return (state.gpu_name_cached.clone().unwrap_or_else(|| "GPU".to_string()), None, None);
    };
    let name = name.clone();
    let dedicated = *dedicated;
    state.gpu_name_cached = Some(name.clone());
    let mut info = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
    let ok = unsafe { adapter3.QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, &mut info) }.is_ok();
    if !ok {
        // Device removed / driver reset: re-resolve on the next refresh.
        state.vram_adapter = None;
        return (name, None, None);
    }
    let used_gb = info.CurrentUsage as f64 / 1_073_741_824.0;
    let budget_gb = (info.Budget as f64 / 1_073_741_824.0).max(dedicated as f64 / 1_073_741_824.0);
    (name, Some(used_gb as f32), Some(budget_gb as f32))
}

unsafe fn pwstr_ends_with(ptr: windows::core::PWSTR, suffix: &str) -> bool {
    if ptr.0.is_null() {
        return false;
    }
    unsafe {
        let mut len = 0;
        while *ptr.0.add(len) != 0 {
            len += 1;
        }
        let suffix_len = suffix.len();
        if len < suffix_len {
            return false;
        }
        let start = len - suffix_len;
        for (i, b) in suffix.bytes().enumerate() {
            if *ptr.0.add(start + i) != b as u16 {
                return false;
            }
        }
        true
    }
}

fn query_gpu_percent(state: &mut SysmonState) -> Option<f32> {
    unsafe {
        state.pdh_queries_count = state.pdh_queries_count.wrapping_add(1);
        if state.pdh_queries_count > 60 {
            if let Some(query) = state.pdh_query.take() {
                PdhCloseQuery(query);
            }
            state.pdh_counter = None;
            state.pdh_initialized = false;
            state.pdh_queries_count = 0;
            if state.pdh_buf.capacity() > 64 * 1024 {
                state.pdh_buf = Vec::new();
            }
        }

        if !state.pdh_initialized {
            let mut query = PDH_HQUERY::default();
            if PdhOpenQueryW(None, 0, &mut query) == 0 {
                let counter_path = windows::core::w!("\\GPU Engine(*)\\Utilization Percentage");
                let mut counter = PDH_HCOUNTER::default();
                if PdhAddEnglishCounterW(query, counter_path, 0, &mut counter) == 0 {
                    PdhCollectQueryData(query);
                    state.pdh_query = Some(query);
                    state.pdh_counter = Some(counter);
                    state.pdh_initialized = true;
                } else {
                    PdhCloseQuery(query);
                }
            }
        }

        let (Some(query), Some(counter)) = (state.pdh_query, state.pdh_counter) else { return None };
        if PdhCollectQueryData(query) != 0 {
            return None;
        }
        // The counter is a wildcard (one instance per process x engine), so
        // it must be read as an array; a single formatted value only ever
        // returned the first instance (usually 0%). Like Task Manager, sum
        // the 3D engine utilisation across processes.
        let mut size: u32 = 0;
        let mut count: u32 = 0;
        let status = PdhGetFormattedCounterArrayW(counter, PDH_FMT_DOUBLE, &mut size, &mut count, None);
        if status != PDH_MORE_DATA || size == 0 {
            return None;
        }
        let item_size = std::mem::size_of::<PDH_FMT_COUNTERVALUE_ITEM_W>();
        let needed = size as usize + item_size;
        if state.pdh_buf.len() < needed {
            state.pdh_buf.resize(needed, 0);
        }
        // Align the item array inside the reused byte buffer.
        let base = state.pdh_buf.as_mut_ptr();
        let offset = base.align_offset(std::mem::align_of::<PDH_FMT_COUNTERVALUE_ITEM_W>());
        let items_ptr = base.add(offset) as *mut PDH_FMT_COUNTERVALUE_ITEM_W;
        let mut size2 = (state.pdh_buf.len() - offset) as u32;
        if PdhGetFormattedCounterArrayW(counter, PDH_FMT_DOUBLE, &mut size2, &mut count, Some(items_ptr)) != 0 {
            return None;
        }
        let items = std::slice::from_raw_parts(items_ptr, count as usize);
        let mut total = 0.0f64;
        for item in items {
            if item.FmtValue.CStatus != 0 {
                continue;
            }

            if !pwstr_ends_with(item.szName, "engtype_3D") {
                continue;
            }
            let v = item.FmtValue.Anonymous.doubleValue;
            if v.is_finite() && v > 0.0 {
                total += v;
            }
        }
        Some((total as f32).clamp(0.0, 100.0))
    }
}
