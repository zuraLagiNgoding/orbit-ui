//! Lightweight asynchronous weather provider for Orbit Dynamic Notch.
//!
//! Uses native Windows WinHTTP (`winhttp.dll`) with zero extra crate dependencies:
//! - Resolves an approximate location from IP via `ipwho.is` (no API key).
//! - Fetches current conditions from Open-Meteo (`api.open-meteo.com`).
//! - Refreshes every 30 minutes on a background thread and caches the latest snapshot.
//! - Fails silently when offline; the UI simply hides the weather chip.

use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use windows::Win32::Networking::WinHttp::{
    WINHTTP_ACCESS_TYPE_DEFAULT_PROXY, WINHTTP_FLAG_SECURE, WINHTTP_QUERY_FLAG_NUMBER,
    WINHTTP_QUERY_STATUS_CODE, WinHttpCloseHandle, WinHttpConnect, WinHttpOpen,
    WinHttpOpenRequest, WinHttpQueryDataAvailable, WinHttpQueryHeaders, WinHttpReadData,
    WinHttpReceiveResponse, WinHttpSendRequest, WinHttpSetTimeouts,
};
use windows::core::{HSTRING, PCWSTR};

const REFRESH_INTERVAL: Duration = Duration::from_secs(30 * 60);
const RETRY_INTERVAL: Duration = Duration::from_secs(5 * 60);

#[derive(Clone, Debug, PartialEq)]
pub struct WeatherData {
    pub temp_c: f32,
    pub code: i32,
    pub description: String,
}

impl WeatherData {
    pub fn temp_text(&self) -> String {
        format!("{}°C", self.temp_c.round() as i32)
    }
}

struct WeatherCache {
    data: Option<WeatherData>,
    last_attempt: Option<Instant>,
    in_flight: bool,
}

static CACHE: OnceLock<Mutex<WeatherCache>> = OnceLock::new();

fn cache() -> &'static Mutex<WeatherCache> {
    CACHE.get_or_init(|| {
        Mutex::new(WeatherCache {
            data: None,
            last_attempt: None,
            in_flight: false,
        })
    })
}

/// Returns the cached weather snapshot. When missing or stale, and
/// `fetch_if_missing` is true, kicks off a non-blocking background refresh.
pub fn get_weather(fetch_if_missing: bool) -> Option<WeatherData> {
    let Ok(mut guard) = cache().lock() else {
        return None;
    };

    let refresh_due = guard
        .last_attempt
        .map(|t| t.elapsed() >= if guard.data.is_some() { REFRESH_INTERVAL } else { RETRY_INTERVAL })
        .unwrap_or(true);

    if !guard.in_flight && refresh_due && fetch_if_missing {
        guard.in_flight = true;
        drop(guard);
        let spawned = std::thread::Builder::new()
            .name("orbit-weather".to_string())
            .spawn(move || {
                let result = fetch_weather();
                if let Ok(mut g) = cache().lock() {
                    g.in_flight = false;
                    g.last_attempt = Some(Instant::now());
                    if let Ok(data) = result {
                        g.data = Some(data);
                    }
                }
            });
        if spawned.is_err() {
            if let Ok(mut g) = cache().lock() {
                g.in_flight = false;
                g.last_attempt = Some(Instant::now());
            }
        }
        return cache().lock().ok().and_then(|g| g.data.clone());
    }

    guard.data.clone()
}

fn fetch_weather() -> Result<WeatherData, ()> {
    let geo_body = match winhttp_https_get("ipwho.is", "/", 128 * 1024)? {
        (200, body) => body,
        _ => return Err(()),
    };
    let geo: serde_json::Value = serde_json::from_str(&geo_body).map_err(|_| ())?;
    if !geo.get("success").and_then(|v| v.as_bool()).unwrap_or(false) {
        return Err(());
    }
    let lat = geo.get("latitude").and_then(|v| v.as_f64()).ok_or(())?;
    let lon = geo.get("longitude").and_then(|v| v.as_f64()).ok_or(())?;

    let path = format!(
        "/v1/forecast?latitude={lat:.4}&longitude={lon:.4}&current=temperature_2m,weather_code&timezone=auto"
    );
    let body = match winhttp_https_get("api.open-meteo.com", &path, 128 * 1024)? {
        (200, body) => body,
        _ => return Err(()),
    };
    let val: serde_json::Value = serde_json::from_str(&body).map_err(|_| ())?;
    let current = val.get("current").ok_or(())?;
    let temp_c = current
        .get("temperature_2m")
        .and_then(|v| v.as_f64())
        .ok_or(())? as f32;
    let code = current
        .get("weather_code")
        .and_then(|v| v.as_i64())
        .unwrap_or(-1) as i32;
    let description = weather_code_description(code).to_string();

    Ok(WeatherData {
        temp_c,
        code,
        description,
    })
}

/// Maps a WMO weather interpretation code to a compact human-readable label.
pub fn weather_code_description(code: i32) -> &'static str {
    match code {
        0 => "Clear",
        1 => "Mainly clear",
        2 => "Partly cloudy",
        3 => "Overcast",
        45 | 48 => "Fog",
        51 | 53 | 55 => "Drizzle",
        56 | 57 => "Freezing drizzle",
        61 | 63 | 65 => "Rain",
        66 | 67 => "Freezing rain",
        71 | 73 | 75 | 77 => "Snow",
        80 | 81 | 82 => "Rain showers",
        85 | 86 => "Snow showers",
        95 => "Thunderstorm",
        96 | 99 => "Thunderstorm",
        _ => "Unknown",
    }
}

fn winhttp_https_get(host: &str, path: &str, max_bytes: usize) -> Result<(u32, String), ()> {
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
                if buf.len() + (avail as usize) > max_bytes {
                    break;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn weather_code_labels_cover_common_conditions() {
        assert_eq!(weather_code_description(0), "Clear");
        assert_eq!(weather_code_description(2), "Partly cloudy");
        assert_eq!(weather_code_description(61), "Rain");
        assert_eq!(weather_code_description(75), "Snow");
        assert_eq!(weather_code_description(95), "Thunderstorm");
        assert_eq!(weather_code_description(1234), "Unknown");
    }

    #[test]
    fn temperature_formats_rounded_celsius() {
        let data = WeatherData {
            temp_c: 24.4,
            code: 0,
            description: "Clear".to_string(),
        };
        assert_eq!(data.temp_text(), "24°C");
    }
}
