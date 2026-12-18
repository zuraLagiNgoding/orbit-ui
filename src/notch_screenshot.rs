//! Native Windows Screenshot Activity service for Orbit Dynamic Notch.
//!
//! Supports:
//! - Full Screen capture (primary monitor)
//! - Active Window capture (current foreground application window)
//! - Selected Region capture (lightweight pure-Win32 crosshair drag overlay)
//!
//! Encoding, PNG saving, and preview downscaling all execute on a background
//! thread so the UI never freezes. Never deletes user screenshots.

use std::fs::File;
use std::io::BufWriter;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use windows::Win32::Foundation::{COLORREF, HANDLE, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC,
    CreatePen, CreateSolidBrush, DIB_RGB_COLORS, DeleteDC, DeleteObject, FillRect, GetDC,
    GetDIBits, GetStockObject, InvalidateRect, NULL_BRUSH, PS_SOLID, ReleaseDC, SRCCOPY,
    SelectObject,
};
use windows::Win32::Storage::FileSystem::{
    FILE_NOTIFY_CHANGE_FILE_NAME, FILE_NOTIFY_CHANGE_LAST_WRITE, FindCloseChangeNotification,
    FindFirstChangeNotificationW, FindNextChangeNotification,
};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, IsClipboardFormatAvailable, OpenClipboard,
    SetClipboardData,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Memory::{
    GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
};
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::System::Threading::{INFINITE, WaitForMultipleObjects};
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture, VK_ESCAPE};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GW_HWNDNEXT,
    GetClassNameW, GetForegroundWindow, GetMessageW, GetSystemMetrics, GetWindow,
    GetWindowRect, IDC_CROSS, IsIconic, IsWindowVisible, LWA_ALPHA, LoadCursorW, MSG,
    PostQuitMessage, RegisterClassW, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN,
    SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SW_SHOWNORMAL, SetLayeredWindowAttributes,
    ShowWindow, TranslateMessage, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WM_MOUSEMOVE, WM_PAINT, WM_RBUTTONDOWN, WNDCLASSW, WS_EX_LAYERED, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_POPUP,
};
use windows::core::{HSTRING, PCWSTR, w};

use crate::log;

const CF_DIB: u32 = 8;
const MAX_HISTORY_ENTRIES: usize = 12;
const MAX_STACK_THUMBS: usize = 6;
const STACK_THUMB_PX: u32 = 140;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ScreenshotHistoryEntry {
    pub id: String,
    pub file_path: String,
    /// `"orbit"` | `"external"` | `"clipboard"`
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub width: u32,
    #[serde(default)]
    pub height: u32,
    #[serde(default)]
    pub created_epoch: u64,
    #[serde(default)]
    pub content_hash: u64,
}

#[derive(Clone, Debug)]
pub struct ScreenshotStackCard {
    pub id: String,
    pub file_path: String,
    pub source: String,
    pub thumb: Option<Arc<ScreenshotPreview>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CaptureMode {
    FullScreen,
    ActiveWindow,
    Region,
}

#[derive(Clone, Debug)]
pub struct ScreenshotPreview {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

#[derive(Clone, Debug)]
pub struct ScreenshotResult {
    pub id: u64,
    pub success: bool,
    pub status_message: String,
    pub file_path: Option<PathBuf>,
    pub full_width: u32,
    pub full_height: u32,
    pub preview: Option<Arc<ScreenshotPreview>>,
    pub captured_at: Instant,
    pub copied_feedback: bool,
}

struct ScreenshotState {
    latest: Option<ScreenshotResult>,
    capturing: bool,
    seq: u64,
    dirty: bool,
    history: Vec<ScreenshotHistoryEntry>,
    thumb_cache: std::collections::HashMap<String, Arc<ScreenshotPreview>>,
    history_seq: u64,
}

static STATE: OnceLock<Mutex<ScreenshotState>> = OnceLock::new();
static REGION_ACTIVE: AtomicBool = AtomicBool::new(false);
static WATCHERS_STARTED: AtomicBool = AtomicBool::new(false);
static SELF_CLIPBOARD_UNTIL_MS: AtomicU64 = AtomicU64::new(0);

fn state() -> &'static Mutex<ScreenshotState> {
    STATE.get_or_init(|| {
        Mutex::new(ScreenshotState {
            latest: None,
            capturing: false,
            seq: 0,
            dirty: false,
            history: Vec::new(),
            thumb_cache: std::collections::HashMap::new(),
            history_seq: 0,
        })
    })
}

pub fn take_dirty() -> bool {
    state()
        .lock()
        .map(|mut g| {
            let d = g.dirty;
            g.dirty = false;
            d
        })
        .unwrap_or(false)
}

pub fn latest_result() -> Option<ScreenshotResult> {
    state().lock().ok().and_then(|g| g.latest.clone())
}

pub fn is_capturing() -> bool {
    state().lock().map(|g| g.capturing).unwrap_or(false)
}

pub fn dismiss_latest() {
    if let Ok(mut g) = state().lock() {
        g.latest = None;
        g.dirty = true;
    }
}

/// Default directory for Orbit screenshots: `%USERPROFILE%\Pictures\Orbit Screenshots`.
pub fn default_screenshot_dir(custom_dir: &str) -> PathBuf {
    let trimmed = custom_dir.trim();
    if !trimmed.is_empty() {
        return PathBuf::from(trimmed);
    }
    if let Ok(profile) = std::env::var("USERPROFILE") {
        let pictures = PathBuf::from(profile).join("Pictures").join("Orbit Screenshots");
        return pictures;
    }
    std::env::temp_dir().join("Orbit Screenshots")
}

/// Triggers a screenshot capture on a background thread so the UI never blocks.
pub fn trigger_capture(mode: CaptureMode, custom_dir: String) {
    {
        let mut g = state().lock().unwrap();
        if g.capturing {
            return;
        }
        g.capturing = true;
        g.dirty = true;
    }

    let _ = std::thread::Builder::new()
        .name("orbit-screenshot".to_string())
        .spawn(move || {
            // Hide the Dynamic Notch momentarily so it doesn't appear in the screenshot
            crate::notch_window::set_visible(false);
            std::thread::sleep(Duration::from_millis(120));

            let rect_opt = match mode {
                CaptureMode::FullScreen => Some(crate::notch_window::primary_monitor_rect()),
                CaptureMode::ActiveWindow => find_active_window_rect(),
                CaptureMode::Region => run_region_selector(),
            };

            let result = match rect_opt {
                None => {
                    // User cancelled region selection or no target window found
                    if mode == CaptureMode::Region {
                        None
                    } else {
                        Some(make_error_result("No capture target found"))
                    }
                }
                Some(rc) => {
                    if mode == CaptureMode::Region {
                        std::thread::sleep(Duration::from_millis(70));
                    }
                    Some(capture_and_save(rc, &custom_dir))
                }
            };

            // Restore Dynamic Notch visibility
            crate::notch_window::set_visible(true);

            if let Ok(mut g) = state().lock() {
                g.capturing = false;
                if let Some(mut res) = result {
                    g.seq = g.seq.wrapping_add(1);
                    res.id = g.seq;
                    g.latest = Some(res);
                }
                g.dirty = true;
            }
        });
}

/// Triggers a fullscreen screenshot of whichever monitor currently contains the OS cursor
/// (used when drag-and-dropping the compact screenshot button onto any display).
pub fn trigger_capture_at_cursor(custom_dir: String) {
    let target_rect = crate::notch_window::monitor_rect_at_cursor();
    {
        let mut g = state().lock().unwrap();
        if g.capturing {
            return;
        }
        g.capturing = true;
        g.dirty = true;
    }

    let _ = std::thread::Builder::new()
        .name("orbit-screenshot-drop".to_string())
        .spawn(move || {
            crate::notch_window::set_visible(false);
            std::thread::sleep(Duration::from_millis(120));

            let res = capture_and_save(target_rect, &custom_dir);

            crate::notch_window::set_visible(true);

            if let Ok(mut g) = state().lock() {
                g.capturing = false;
                let mut res = res;
                g.seq = g.seq.wrapping_add(1);
                res.id = g.seq;
                g.latest = Some(res);
                g.dirty = true;
            }
        });
}

fn make_error_result(msg: &str) -> ScreenshotResult {
    ScreenshotResult {
        id: 0,
        success: false,
        status_message: msg.to_string(),
        file_path: None,
        full_width: 0,
        full_height: 0,
        preview: None,
        captured_at: Instant::now(),
        copied_feedback: false,
    }
}

fn capture_and_save(rc: RECT, custom_dir: &str) -> ScreenshotResult {
    let w = (rc.right - rc.left).max(0);
    let h = (rc.bottom - rc.top).max(0);
    if w < 2 || h < 2 {
        return make_error_result("Selected area is too small");
    }

    let Some(rgba) = capture_rect_rgba(rc.left, rc.top, w, h) else {
        return make_error_result("Screen capture failed");
    };

    let dir = default_screenshot_dir(custom_dir);
    if let Err(e) = std::fs::create_dir_all(&dir) {
        log!("screenshot: failed to create dir {}: {e}", dir.display());
        return make_error_result("Cannot create screenshot folder");
    }

    let st = unsafe { GetLocalTime() };
    let filename = format!(
        "Orbit_{:04}{:02}{:02}_{:02}{:02}{:02}.png",
        st.wYear, st.wMonth, st.wDay, st.wHour, st.wMinute, st.wSecond
    );
    let path = dir.join(filename);

    if let Err(e) = save_png(&path, w as u32, h as u32, &rgba) {
        log!("screenshot: save failed: {e}");
        return make_error_result("Failed to save screenshot");
    }

    let preview = downscale_preview(&rgba, w as u32, h as u32, 320);
    let square_thumb = Arc::new(square_crop_thumbnail(&rgba, w as u32, h as u32, STACK_THUMB_PX));
    let hash = fast_pixel_hash(&rgba);
    record_history_entry(
        path.clone(),
        "orbit",
        w as u32,
        h as u32,
        hash,
        Some(square_thumb.clone()),
        false,
    );
    // Orbit captures must also show up in the Library shelf (same as external/
    // clipboard captures), otherwise clicking capture appears to do nothing.
    crate::notch_shelf::add_path_with_thumb(path.clone(), Some(square_thumb));

    ScreenshotResult {
        id: 0,
        success: true,
        status_message: format!("Saved ({w}×{h})"),
        file_path: Some(path),
        full_width: w as u32,
        full_height: h as u32,
        preview: Some(Arc::new(preview)),
        captured_at: Instant::now(),
        copied_feedback: false,
    }
}

fn capture_rect_rgba(x: i32, y: i32, w: i32, h: i32) -> Option<Vec<u8>> {
    unsafe {
        let hdc_screen = GetDC(None);
        if hdc_screen.0.is_null() {
            return None;
        }
        let hdc_mem = CreateCompatibleDC(Some(hdc_screen));
        if hdc_mem.0.is_null() {
            ReleaseDC(None, hdc_screen);
            return None;
        }
        let hbm = CreateCompatibleBitmap(hdc_screen, w, h);
        if hbm.0.is_null() {
            let _ = DeleteDC(hdc_mem);
            ReleaseDC(None, hdc_screen);
            return None;
        }

        let old = SelectObject(hdc_mem, hbm.into());
        let ok = BitBlt(hdc_mem, 0, 0, w, h, Some(hdc_screen), x, y, SRCCOPY).is_ok();
        SelectObject(hdc_mem, old);

        let mut out = None;
        if ok {
            let mut bi = BITMAPINFO::default();
            bi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
            bi.bmiHeader.biWidth = w;
            bi.bmiHeader.biHeight = -h; // top-down
            bi.bmiHeader.biPlanes = 1;
            bi.bmiHeader.biBitCount = 32;
            bi.bmiHeader.biCompression = BI_RGB.0;

            let mut bgra = vec![0u8; (w as usize) * (h as usize) * 4];
            let lines = GetDIBits(
                hdc_mem,
                hbm,
                0,
                h as u32,
                Some(bgra.as_mut_ptr() as *mut _),
                &mut bi,
                DIB_RGB_COLORS,
            );
            if lines > 0 {
                // Convert BGRA -> RGBA (opaque alpha = 255)
                for px in bgra.chunks_exact_mut(4) {
                    px.swap(0, 2);
                    px[3] = 255;
                }
                out = Some(bgra);
            }
        }

        let _ = DeleteObject(hbm.into());
        let _ = DeleteDC(hdc_mem);
        ReleaseDC(None, hdc_screen);
        out
    }
}

fn save_png(path: &Path, width: u32, height: u32, rgba: &[u8]) -> Result<(), String> {
    let file = File::create(path).map_err(|e| e.to_string())?;
    let w = BufWriter::new(file);
    let mut encoder = png::Encoder::new(w, width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().map_err(|e| e.to_string())?;
    writer.write_image_data(rgba).map_err(|e| e.to_string())
}

fn downscale_preview(rgba: &[u8], src_w: u32, src_h: u32, max_w: u32) -> ScreenshotPreview {
    if src_w <= max_w {
        return ScreenshotPreview {
            width: src_w,
            height: src_h,
            rgba: rgba.to_vec(),
        };
    }
    let dst_w = max_w;
    let dst_h = ((src_h as f64) * (dst_w as f64) / (src_w as f64))
        .round()
        .max(1.0) as u32;
    let mut out = vec![0u8; (dst_w * dst_h * 4) as usize];
    for dy in 0..dst_h {
        let sy = ((dy as u64) * (src_h as u64) / (dst_h as u64)) as u32;
        for dx in 0..dst_w {
            let sx = ((dx as u64) * (src_w as u64) / (dst_w as u64)) as u32;
            let si = ((sy * src_w + sx) * 4) as usize;
            let di = ((dy * dst_w + dx) * 4) as usize;
            out[di..di + 4].copy_from_slice(&rgba[si..si + 4]);
        }
    }
    ScreenshotPreview {
        width: dst_w,
        height: dst_h,
        rgba: out,
    }
}

fn find_active_window_rect() -> Option<RECT> {
    unsafe {
        let notch_h = crate::notch_window::notch_hwnd();
        let mut cur = GetForegroundWindow();
        for _ in 0..24 {
            if cur.0.is_null() {
                break;
            }
            let is_notch = notch_h.is_some_and(|nh| nh == cur);
            if !is_notch && IsWindowVisible(cur).as_bool() && !IsIconic(cur).as_bool() {
                let mut cls = [0u16; 64];
                let len = GetClassNameW(cur, &mut cls) as usize;
                let cname = String::from_utf16_lossy(&cls[..len]);
                if !matches!(
                    cname.as_str(),
                    "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd"
                ) {
                    let mut rc = RECT::default();
                    if GetWindowRect(cur, &mut rc).is_ok()
                        && (rc.right - rc.left) > 40
                        && (rc.bottom - rc.top) > 40
                    {
                        return Some(rc);
                    }
                }
            }
            cur = match GetWindow(cur, GW_HWNDNEXT) {
                Ok(next) => next,
                Err(_) => break,
            };
        }
        Some(crate::notch_window::primary_monitor_rect())
    }
}

/// Copies the latest saved screenshot PNG to the Windows clipboard as `CF_DIB`.
pub fn copy_latest_to_clipboard() -> bool {
    let path = match state()
        .lock()
        .ok()
        .and_then(|g| g.latest.as_ref().and_then(|r| r.file_path.clone()))
    {
        Some(p) => p,
        None => return false,
    };

    let ok = copy_png_file_to_clipboard(&path);
    if ok {
        if let Ok(mut g) = state().lock() {
            if let Some(ref mut latest) = g.latest {
                latest.copied_feedback = true;
                latest.status_message = "Copied to clipboard".to_string();
                g.dirty = true;
            }
        }
    }
    ok
}

/// Copies a specific Library screenshot entry by ID to the Windows clipboard (`CF_DIB`).
pub fn copy_history_item_to_clipboard(id: &str) -> bool {
    let Some(path) = get_history_file_path(id) else {
        return false;
    };
    copy_png_file_to_clipboard(&path)
}

/// Returns the saved file path for a Library screenshot entry by ID.
pub fn get_history_file_path(id: &str) -> Option<PathBuf> {
    state()
        .lock()
        .ok()
        .and_then(|g| g.history.iter().find(|e| e.id == id).map(|e| PathBuf::from(&e.file_path)))
}

/// Removes a Library screenshot entry from history and thumbnail cache, persists the updated list,
/// and returns its file path (if found) so the caller can move it to the Recycle Bin.
pub fn remove_history_item(id: &str) -> Option<PathBuf> {
    let (removed_path, snapshot) = {
        let mut g = state().lock().ok()?;
        let pos = g.history.iter().position(|e| e.id == id)?;
        let entry = g.history.remove(pos);
        g.thumb_cache.remove(id);
        g.history_seq = g.history_seq.wrapping_add(1);
        g.dirty = true;
        (PathBuf::from(entry.file_path), g.history.clone())
    };
    save_history_entries(&snapshot);
    Some(removed_path)
}

fn copy_png_file_to_clipboard(path: &Path) -> bool {
    let Ok(file) = File::open(path) else { return false };
    let decoder = png::Decoder::new(std::io::BufReader::new(file));
    let Ok(mut reader) = decoder.read_info() else { return false };
    let Some(buf_size) = reader.output_buffer_size() else { return false };
    let mut buf = vec![0u8; buf_size];
    let Ok(info) = reader.next_frame(&mut buf) else { return false };
    let (w, h) = (info.width as usize, info.height as usize);
    if w == 0 || h == 0 {
        return false;
    }
    let bpp = match info.color_type {
        png::ColorType::Rgba => 4usize,
        png::ColorType::Rgb => 3usize,
        _ => return false,
    };

    let hdr_size = std::mem::size_of::<BITMAPINFOHEADER>();
    let pixel_bytes = w * h * 4;
    let total_bytes = hdr_size + pixel_bytes;

    unsafe {
        if OpenClipboard(None).is_err() {
            return false;
        }
        let _ = EmptyClipboard();
        let Ok(hmem) = GlobalAlloc(GMEM_MOVEABLE, total_bytes) else {
            let _ = CloseClipboard();
            return false;
        };
        let ptr = GlobalLock(hmem) as *mut u8;
        if ptr.is_null() {
            let _ = CloseClipboard();
            return false;
        }

        let hdr = BITMAPINFOHEADER {
            biSize: hdr_size as u32,
            biWidth: w as i32,
            biHeight: h as i32, // bottom-up DIB
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            biSizeImage: pixel_bytes as u32,
            ..Default::default()
        };
        std::ptr::copy_nonoverlapping(&hdr as *const _ as *const u8, ptr, hdr_size);

        let dst_pixels = std::slice::from_raw_parts_mut(ptr.add(hdr_size), pixel_bytes);
        for row in 0..h {
            let src_row = (h - 1 - row) * w * bpp;
            let dst_row = row * w * 4;
            for col in 0..w {
                let si = src_row + col * bpp;
                let di = dst_row + col * 4;
                dst_pixels[di] = buf[si + 2];     // B
                dst_pixels[di + 1] = buf[si + 1]; // G
                dst_pixels[di + 2] = buf[si];     // R
                dst_pixels[di + 3] = 255;         // A
            }
        }
        let _ = GlobalUnlock(hmem);
        SELF_CLIPBOARD_UNTIL_MS.store(now_epoch_ms().saturating_add(1500), Ordering::Release);
        let set_ok = SetClipboardData(CF_DIB, Some(HANDLE(hmem.0))).is_ok();
        let _ = CloseClipboard();
        set_ok
    }
}

/// Opens the latest saved screenshot in the default Windows image viewer.
pub fn open_latest_file() {
    let Some(path) = state()
        .lock()
        .ok()
        .and_then(|g| g.latest.as_ref().and_then(|r| r.file_path.clone()))
    else {
        return;
    };
    let wide = HSTRING::from(path.to_string_lossy().as_ref());
    unsafe {
        let _ = ShellExecuteW(None, w!("open"), PCWSTR(wide.as_ptr()), None, None, SW_SHOWNORMAL);
    }
}

/// Opens Windows Explorer selecting the latest saved screenshot file.
pub fn open_latest_folder() {
    let Some(path) = state()
        .lock()
        .ok()
        .and_then(|g| g.latest.as_ref().and_then(|r| r.file_path.clone()))
    else {
        return;
    };
    let arg = format!("/select,\"{}\"", path.display());
    let _ = std::process::Command::new("explorer.exe").arg(arg).spawn();
}

// ---------------------------------------------------------------------------
// Lightweight pure-Win32 Region Selection Overlay
// ---------------------------------------------------------------------------

struct RegionDrag {
    dragging: bool,
    start: POINT,
    current: POINT,
    result: Option<RECT>,
    origin_x: i32,
    origin_y: i32,
}

static REGION_DRAG: OnceLock<Mutex<RegionDrag>> = OnceLock::new();

fn region_drag() -> &'static Mutex<RegionDrag> {
    REGION_DRAG.get_or_init(|| {
        Mutex::new(RegionDrag {
            dragging: false,
            start: POINT::default(),
            current: POINT::default(),
            result: None,
            origin_x: 0,
            origin_y: 0,
        })
    })
}

fn run_region_selector() -> Option<RECT> {
    if REGION_ACTIVE.swap(true, Ordering::AcqRel) {
        return None;
    }

    let result = unsafe {
        let vx = GetSystemMetrics(SM_XVIRTUALSCREEN);
        let vy = GetSystemMetrics(SM_YVIRTUALSCREEN);
        let vw = GetSystemMetrics(SM_CXVIRTUALSCREEN).max(1920);
        let vh = GetSystemMetrics(SM_CYVIRTUALSCREEN).max(1080);

        {
            let mut d = region_drag().lock().unwrap();
            d.dragging = false;
            d.result = None;
            d.origin_x = vx;
            d.origin_y = vy;
        }

        let hinst: HINSTANCE = GetModuleHandleW(None).unwrap_or_default().into();
        let class_name = w!("OrbitRegionCaptureOverlay");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(region_wnd_proc),
            hInstance: hinst,
            lpszClassName: class_name,
            hCursor: LoadCursorW(None, IDC_CROSS).unwrap_or_default(),
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);

        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_LAYERED,
            class_name,
            w!("Orbit Region Select"),
            WS_POPUP,
            vx,
            vy,
            vw,
            vh,
            None,
            None,
            Some(hinst),
            None,
        );

        if let Ok(hwnd) = hwnd {
            let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 95, LWA_ALPHA);
            let _ = ShowWindow(hwnd, SW_SHOWNORMAL);

            let mut msg = MSG::default();
            while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            let _ = DestroyWindow(hwnd);
        }

        region_drag().lock().ok().and_then(|d| d.result)
    };

    REGION_ACTIVE.store(false, Ordering::Release);
    result
}

unsafe extern "system" fn region_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    unsafe {
        match msg {
            WM_KEYDOWN => {
                if wparam.0 as u16 == VK_ESCAPE.0 {
                    PostQuitMessage(0);
                    return LRESULT(0);
                }
            }
            WM_RBUTTONDOWN => {
                PostQuitMessage(0);
                return LRESULT(0);
            }
            WM_LBUTTONDOWN => {
                let x = (lparam.0 & 0xFFFF) as i16 as i32;
                let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                if let Ok(mut d) = region_drag().lock() {
                    d.dragging = true;
                    d.start = POINT { x, y };
                    d.current = POINT { x, y };
                }
                SetCapture(hwnd);
                let _ = InvalidateRect(Some(hwnd), None, false);
                return LRESULT(0);
            }
            WM_MOUSEMOVE => {
                let is_drag = region_drag().lock().map(|d| d.dragging).unwrap_or(false);
                if is_drag {
                    let x = (lparam.0 & 0xFFFF) as i16 as i32;
                    let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                    if let Ok(mut d) = region_drag().lock() {
                        d.current = POINT { x, y };
                    }
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
                return LRESULT(0);
            }
            WM_LBUTTONUP => {
                let _ = ReleaseCapture();
                if let Ok(mut d) = region_drag().lock() {
                    if d.dragging {
                        d.dragging = false;
                        let x = (lparam.0 & 0xFFFF) as i16 as i32;
                        let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                        let left = d.start.x.min(x) + d.origin_x;
                        let right = d.start.x.max(x) + d.origin_x;
                        let top = d.start.y.min(y) + d.origin_y;
                        let bottom = d.start.y.max(y) + d.origin_y;
                        if (right - left) >= 8 && (bottom - top) >= 8 {
                            d.result = Some(RECT {
                                left,
                                top,
                                right,
                                bottom,
                            });
                        }
                    }
                }
                PostQuitMessage(0);
                return LRESULT(0);
            }
            WM_PAINT => {
                let mut ps = windows::Win32::Graphics::Gdi::PAINTSTRUCT::default();
                let hdc = windows::Win32::Graphics::Gdi::BeginPaint(hwnd, &mut ps);
                let mut rc = RECT::default();
                let _ = GetWindowRect(hwnd, &mut rc);
                let client_rc = RECT {
                    left: 0,
                    top: 0,
                    right: rc.right - rc.left,
                    bottom: rc.bottom - rc.top,
                };
                let dark = CreateSolidBrush(COLORREF(0x00101010));
                FillRect(hdc, &client_rc, dark);
                let _ = DeleteObject(dark.into());

                if let Ok(d) = region_drag().lock() {
                    if d.dragging {
                        let sel = RECT {
                            left: d.start.x.min(d.current.x),
                            top: d.start.y.min(d.current.y),
                            right: d.start.x.max(d.current.x),
                            bottom: d.start.y.max(d.current.y),
                        };
                        let highlight = CreateSolidBrush(COLORREF(0x00555555));
                        FillRect(hdc, &sel, highlight);
                        let _ = DeleteObject(highlight.into());

                        let pen = CreatePen(PS_SOLID, 2, COLORREF(0x00FFFFFF));
                        let old_pen = SelectObject(hdc, pen.into());
                        let old_brush = SelectObject(hdc, GetStockObject(NULL_BRUSH));
                        let _ = windows::Win32::Graphics::Gdi::Rectangle(
                            hdc, sel.left, sel.top, sel.right, sel.bottom,
                        );
                        SelectObject(hdc, old_brush);
                        SelectObject(hdc, old_pen);
                        let _ = DeleteObject(pen.into());
                    }
                }

                let _ = windows::Win32::Graphics::Gdi::EndPaint(hwnd, &ps);
                return LRESULT(0);
            }
            _ => {}
        }
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }
}


// ============================================================================
// Persistent Screenshot History & External Capture Detection
// ============================================================================

fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn now_epoch_secs() -> u64 {
    now_epoch_ms() / 1000
}

fn is_test_persistence_disabled() -> bool {
    std::env::var("ORBIT_DISABLE_PERSISTENCE").is_ok()
        || std::env::var("ORBIT_TEST_MODE").is_ok()
        || std::env::current_exe()
            .map(|e| {
                let s = e.to_string_lossy().to_ascii_lowercase();
                s.contains("deps") || s.contains("test")
            })
            .unwrap_or(false)
}

fn history_file_path() -> Option<PathBuf> {
    crate::cache::data_dir().map(|d| d.join("screenshot_history.json"))
}

fn clipboard_cache_dir() -> Option<PathBuf> {
    crate::cache::cache_dir().map(|d| d.join("notch_screenshots"))
}

/// Initializes persisted screenshot history, lazily decodes stack thumbnails in
/// the background, and launches the event-driven Windows Screenshots folder watcher.
pub fn init_history_and_watchers() {
    if WATCHERS_STARTED.swap(true, Ordering::AcqRel) {
        return;
    }

    // 1. Load persisted history references (never raw binaries) and filter missing files
    let loaded = load_history_entries();
    {
        let mut g = state().lock().unwrap();
        g.history = loaded.clone();
        g.history_seq = g.history_seq.wrapping_add(1);
        g.dirty = true;
    }

    // 2. Lazily decode up to MAX_STACK_THUMBS thumbnails on a background thread
    if !loaded.is_empty() {
        let to_decode: Vec<ScreenshotHistoryEntry> =
            loaded.into_iter().take(MAX_STACK_THUMBS).collect();
        let _ = std::thread::Builder::new()
            .name("orbit-shot-thumbs".to_string())
            .spawn(move || {
                for entry in to_decode {
                    let path = PathBuf::from(&entry.file_path);
                    if let Some(thumb) = decode_square_thumbnail_from_file(&path) {
                        if let Ok(mut g) = state().lock() {
                            g.thumb_cache.insert(entry.id.clone(), Arc::new(thumb));
                            g.history_seq = g.history_seq.wrapping_add(1);
                            g.dirty = true;
                        }
                    }
                }
            });
    }

    // 3. Start event-driven Windows Screenshots directory watcher (0% idle CPU)
    if !is_test_persistence_disabled() {
        spawn_external_screenshots_watcher();
    }
}

/// Returns the current stack of up to `MAX_STACK_THUMBS` valid screenshots (newest first),
/// gracefully skipping any whose source files were deleted by the user.
pub fn history_cards() -> Vec<ScreenshotStackCard> {
    let mut g = state().lock().unwrap();
    let before_len = g.history.len();
    g.history.retain(|e| Path::new(&e.file_path).exists());
    let removed = g.history.len() != before_len;
    if removed {
        let snapshot = g.history.clone();
        let valid_ids: std::collections::HashSet<String> =
            snapshot.iter().map(|e| e.id.clone()).collect();
        g.thumb_cache.retain(|k, _| valid_ids.contains(k));
        drop(g);
        save_history_entries(&snapshot);
        g = state().lock().unwrap();
    }

    g.history
        .iter()
        .take(MAX_STACK_THUMBS)
        .map(|e| ScreenshotStackCard {
            id: e.id.clone(),
            file_path: e.file_path.clone(),
            source: e.source.clone(),
            thumb: g.thumb_cache.get(&e.id).cloned(),
        })
        .collect()
}

pub fn history_seq() -> u64 {
    state().lock().map(|g| g.history_seq).unwrap_or(0)
}

/// Called from `notch_window`'s `WM_CLIPBOARDUPDATE` subclass handler.
/// Detects external `Win + Shift + S` / `PrtScn` clipboard image captures event-driven.
pub fn on_clipboard_update() {
    if now_epoch_ms() < SELF_CLIPBOARD_UNTIL_MS.load(Ordering::Acquire) {
        return;
    }
    let has_dib = unsafe { IsClipboardFormatAvailable(CF_DIB).is_ok() };
    if !has_dib {
        return;
    }

    let _ = std::thread::Builder::new()
        .name("orbit-clip-shot".to_string())
        .spawn(move || {
            // Brief settle for Snipping Tool to finish writing clipboard memory
            std::thread::sleep(Duration::from_millis(80));
            if now_epoch_ms() < SELF_CLIPBOARD_UNTIL_MS.load(Ordering::Acquire) {
                return;
            }
            let Some((w, h, rgba)) = read_clipboard_dib_rgba() else {
                return;
            };
            // Ignore tiny icons or invalid bitmaps
            if w < 32 || h < 32 {
                return;
            }
            let hash = fast_pixel_hash(&rgba);
            // Deduplicate if identical image was already recorded recently
            {
                let g = state().lock().unwrap();
                if g.history.iter().take(4).any(|e| e.content_hash == hash && hash != 0) {
                    return;
                }
            }

            let Some(cache_dir) = clipboard_cache_dir() else {
                return;
            };
            if std::fs::create_dir_all(&cache_dir).is_err() {
                return;
            }
            let ts = now_epoch_ms();
            let path = cache_dir.join(format!("clip_{ts}.png"));
            if save_png(&path, w, h, &rgba).is_err() {
                return;
            }

            let thumb = Arc::new(square_crop_thumbnail(&rgba, w, h, STACK_THUMB_PX));
            record_history_entry(path, "clipboard", w, h, hash, Some(thumb), true);
            cleanup_old_clipboard_cache();
        });
}

/// Inserts or upgrades a screenshot reference in persistent history and updates
/// the bounded thumbnail cache. Never deletes original user screenshots.
pub fn record_history_entry(
    path: PathBuf,
    source: &str,
    width: u32,
    height: u32,
    content_hash: u64,
    thumb: Option<Arc<ScreenshotPreview>>,
    notify_activity: bool,
) {
    let path_str = path.to_string_lossy().to_string();
    let now_s = now_epoch_secs();
    let mut g = state().lock().unwrap();

    // If an external file arrives within 6s of a clipboard capture with the same
    // dimensions (e.g. Windows 11 Snipping Tool auto-save + clipboard), upgrade
    // the clipboard entry to point directly at the real user file without duplicating.
    if source == "external" {
        if let Some(existing) = g.history.iter_mut().take(3).find(|e| {
            e.source == "clipboard"
                && now_s.saturating_sub(e.created_epoch) <= 6
                && ((e.width == width && e.height == height) || (content_hash != 0 && e.content_hash == content_hash))
        }) {
            existing.file_path = path_str;
            existing.source = "external".to_string();
            let snapshot = g.history.clone();
            g.history_seq = g.history_seq.wrapping_add(1);
            g.dirty = true;
            drop(g);
            save_history_entries(&snapshot);
            return;
        }
    }

    // Deduplicate by exact path
    if g.history
        .iter()
        .any(|e| e.file_path.eq_ignore_ascii_case(&path_str))
    {
        return;
    }

    let id = format!("shot-{}", now_epoch_ms());
    let entry = ScreenshotHistoryEntry {
        id: id.clone(),
        file_path: path_str,
        source: source.to_string(),
        width,
        height,
        created_epoch: now_s,
        content_hash,
    };

    if let Some(t) = thumb {
        g.thumb_cache.insert(id.clone(), t);
    }
    g.history.insert(0, entry);
    if g.history.len() > MAX_HISTORY_ENTRIES {
        g.history.truncate(MAX_HISTORY_ENTRIES);
    }

    // Keep thumbnail cache bounded to active stack items
    let active_ids: std::collections::HashSet<String> = g
        .history
        .iter()
        .take(MAX_STACK_THUMBS)
        .map(|e| e.id.clone())
        .collect();
    g.thumb_cache.retain(|k, _| active_ids.contains(k));

    g.history_seq = g.history_seq.wrapping_add(1);
    let mut shelf_add: Option<(PathBuf, Option<Arc<ScreenshotPreview>>)> = None;
    if notify_activity {
        let preview = g.thumb_cache.get(&id).cloned();
        shelf_add = Some((path.clone(), preview.clone()));
        g.seq = g.seq.wrapping_add(1);
        g.latest = Some(ScreenshotResult {
            id: g.seq,
            success: true,
            status_message: format!("Captured ({width}×{height})"),
            file_path: Some(path),
            full_width: width,
            full_height: height,
            preview,
            captured_at: Instant::now(),
            copied_feedback: false,
        });
    }
    g.dirty = true;

    let snapshot = g.history.clone();
    drop(g);
    save_history_entries(&snapshot);
    if let Some((shelf_path, shelf_thumb)) = shelf_add {
        crate::notch_shelf::add_path_with_thumb(shelf_path, shelf_thumb);
    }
}

fn load_history_entries() -> Vec<ScreenshotHistoryEntry> {
    if is_test_persistence_disabled() {
        return Vec::new();
    }
    let Some(path) = history_file_path() else {
        return Vec::new();
    };
    let Ok(text) = std::fs::read_to_string(&path) else {
        return Vec::new();
    };
    let Ok(mut entries) = serde_json::from_str::<Vec<ScreenshotHistoryEntry>>(&text) else {
        return Vec::new();
    };
    // Gracefully skip missing/deleted files without failing
    entries.retain(|e| !e.file_path.is_empty() && Path::new(&e.file_path).exists());
    entries.truncate(MAX_HISTORY_ENTRIES);
    entries
}

fn save_history_entries(entries: &[ScreenshotHistoryEntry]) {
    if is_test_persistence_disabled() {
        return;
    }
    let Some(path) = history_file_path() else {
        return;
    };
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(json) = serde_json::to_string_pretty(entries) {
        let tmp = path.with_extension("json.tmp");
        if std::fs::write(&tmp, json).is_ok() {
            let _ = std::fs::rename(&tmp, &path);
        }
    }
}

/// Cleans up ONLY Orbit-generated clipboard cache files that are no longer
/// referenced in history. Never touches original user screenshots.
fn cleanup_old_clipboard_cache() {
    let Some(dir) = clipboard_cache_dir() else {
        return;
    };
    let referenced: std::collections::HashSet<String> = state()
        .lock()
        .map(|g| {
            g.history
                .iter()
                .map(|e| e.file_path.to_ascii_lowercase())
                .collect()
        })
        .unwrap_or_default();

    if let Ok(entries) = std::fs::read_dir(&dir) {
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_file() {
                let s = p.to_string_lossy().to_ascii_lowercase();
                if !referenced.contains(&s) {
                    let _ = std::fs::remove_file(&p);
                }
            }
        }
    }
}

fn fast_pixel_hash(rgba: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    let step = (rgba.len() / 2048).max(1);
    let mut i = 0;
    while i < rgba.len() {
        h ^= rgba[i] as u64;
        h = h.wrapping_mul(0x100000001b3);
        i += step;
    }
    h ^ (rgba.len() as u64)
}

/// Center-crops and scales RGBA pixels into a crisp rounded-square Polaroid-style
/// thumbnail (`size × size`) with an anti-aliased thick white border baked in so
/// Slint's `Image { rotation-angle }` rotates the entire bordered card smoothly.
pub fn square_crop_thumbnail(rgba: &[u8], src_w: u32, src_h: u32, size: u32) -> ScreenshotPreview {
    let size = size.max(16);
    if src_w == 0 || src_h == 0 || rgba.len() < (src_w * src_h * 4) as usize {
        return ScreenshotPreview {
            width: 1,
            height: 1,
            rgba: vec![20, 22, 28, 255],
        };
    }
    let crop = src_w.min(src_h);
    let ox = (src_w - crop) / 2;
    let oy = (src_h - crop) / 2;

    let fsize = size as f32;
    let half = fsize * 0.5;
    let outer_r = (fsize * 0.18).max(4.0);
    let border_w = (fsize * 0.045).max(2.0);
    let inner_half = half - border_w;
    let inner_r = (outer_r - border_w).max(2.0);

    // Rounded-box signed distance function
    let sdf_rbox = |px: f32, py: f32, bx: f32, by: f32, r: f32| -> f32 {
        let qx = px.abs() - (bx - r);
        let qy = py.abs() - (by - r);
        let outside = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt();
        let inside = qx.max(qy).min(0.0);
        outside + inside - r
    };

    let mut out = vec![0u8; (size * size * 4) as usize];
    for dy in 0..size {
        let sy = oy + ((dy as u64) * (crop as u64) / (size as u64)) as u32;
        let py = (dy as f32 + 0.5) - half;
        for dx in 0..size {
            let sx = ox + ((dx as u64) * (crop as u64) / (size as u64)) as u32;
            let px = (dx as f32 + 0.5) - half;
            let di = ((dy * size + dx) * 4) as usize;

            let d_outer = sdf_rbox(px, py, half - 0.5, half - 0.5, outer_r);
            if d_outer > 0.75 {
                // Transparent outside rounded corners
                out[di] = 0;
                out[di + 1] = 0;
                out[di + 2] = 0;
                out[di + 3] = 0;
                continue;
            }
            let outer_alpha = (0.75 - d_outer).clamp(0.0, 1.0);

            let d_inner = sdf_rbox(px, py, inner_half, inner_half, inner_r);
            let si = ((sy * src_w + sx) * 4) as usize;
            let img_r = rgba[si] as f32;
            let img_g = rgba[si + 1] as f32;
            let img_b = rgba[si + 2] as f32;

            // Blend smoothly between photo pixel and crisp white border (#f5f6f8)
            let border_t = (d_inner + 0.5).clamp(0.0, 1.0);
            let r = img_r * (1.0 - border_t) + 245.0 * border_t;
            let g = img_g * (1.0 - border_t) + 246.0 * border_t;
            let b = img_b * (1.0 - border_t) + 248.0 * border_t;

            out[di] = r.round() as u8;
            out[di + 1] = g.round() as u8;
            out[di + 2] = b.round() as u8;
            out[di + 3] = (outer_alpha * 255.0).round() as u8;
        }
    }
    ScreenshotPreview {
        width: size,
        height: size,
        rgba: out,
    }
}

pub(crate) fn decode_square_thumbnail_from_file(path: &Path) -> Option<ScreenshotPreview> {
    if !path.exists() {
        return None;
    }
    let decoded = crate::widgets::decode_via_shell_image_factory_sized(path, 220)?;
    Some(square_crop_thumbnail(
        &decoded.rgba,
        decoded.width,
        decoded.height,
        STACK_THUMB_PX,
    ))
}

fn read_clipboard_dib_rgba() -> Option<(u32, u32, Vec<u8>)> {
    unsafe {
        if OpenClipboard(None).is_err() {
            return None;
        }
        let result = (|| {
            let h = GetClipboardData(CF_DIB).ok()?;
            let hmem = windows::Win32::Foundation::HGLOBAL(h.0);
            let total_size = GlobalSize(hmem);
            let hdr_size = std::mem::size_of::<BITMAPINFOHEADER>();
            if total_size < hdr_size {
                return None;
            }
            let ptr = GlobalLock(hmem) as *const u8;
            if ptr.is_null() {
                return None;
            }
            let out = (|| {
                let hdr = std::ptr::read_unaligned(ptr as *const BITMAPINFOHEADER);
                let w = hdr.biWidth;
                let h_signed = hdr.biHeight;
                if w <= 0 || h_signed == 0 || w > 8192 || h_signed.abs() > 8192 {
                    return None;
                }
                let h = h_signed.unsigned_abs();
                let w_u = w as u32;
                let top_down = h_signed < 0;
                let bpp = hdr.biBitCount;
                if bpp != 32 && bpp != 24 {
                    return None;
                }

                // Account for optional BI_BITFIELDS (3) color masks (12 bytes) after header
                let extra_masks = if hdr.biCompression == 3 && hdr.biSize as usize == hdr_size {
                    12usize
                } else {
                    0usize
                };
                let offset = (hdr.biSize as usize) + extra_masks;
                let stride = (((w_u as usize) * (bpp as usize) + 31) / 32) * 4;
                let needed = offset.checked_add(stride.checked_mul(h as usize)?)?;
                if total_size < needed {
                    return None;
                }

                let src = std::slice::from_raw_parts(ptr.add(offset), stride * (h as usize));
                let mut rgba = vec![0u8; (w_u as usize) * (h as usize) * 4];
                let bytes_per_px = (bpp / 8) as usize;

                for row in 0..(h as usize) {
                    let src_row = if top_down { row } else { (h as usize) - 1 - row };
                    let s_base = src_row * stride;
                    let d_base = row * (w_u as usize) * 4;
                    for col in 0..(w_u as usize) {
                        let si = s_base + col * bytes_per_px;
                        let di = d_base + col * 4;
                        rgba[di] = src[si + 2];     // R
                        rgba[di + 1] = src[si + 1]; // G
                        rgba[di + 2] = src[si];     // B
                        rgba[di + 3] = 255;         // A
                    }
                }
                Some((w_u, h, rgba))
            })();
            let _ = GlobalUnlock(hmem);
            out
        })();
        let _ = CloseClipboard();
        result
    }
}

fn candidate_windows_screenshot_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Ok(profile) = std::env::var("USERPROFILE") {
        let p = PathBuf::from(&profile).join("Pictures").join("Screenshots");
        if p.is_dir() {
            dirs.push(p);
        }
    }
    if let Ok(onedrive) = std::env::var("OneDrive") {
        let p = PathBuf::from(&onedrive).join("Pictures").join("Screenshots");
        if p.is_dir() && !dirs.iter().any(|d| d.eq_ignore_ascii_case(&p)) {
            dirs.push(p);
        }
    }
    dirs
}

trait PathEqIgnoreCase {
    fn eq_ignore_ascii_case(&self, other: &Path) -> bool;
}

impl PathEqIgnoreCase for PathBuf {
    fn eq_ignore_ascii_case(&self, other: &Path) -> bool {
        self.to_string_lossy()
            .eq_ignore_ascii_case(&other.to_string_lossy())
    }
}

fn spawn_external_screenshots_watcher() {
    let dirs = candidate_windows_screenshot_dirs();
    if dirs.is_empty() {
        return;
    }

    let _ = std::thread::Builder::new()
        .name("orbit-ext-shots".to_string())
        .spawn(move || unsafe {
            let mut handles: Vec<HANDLE> = Vec::new();
            let mut watched_dirs: Vec<PathBuf> = Vec::new();

            for dir in dirs {
                let wide = HSTRING::from(dir.to_string_lossy().as_ref());
                if let Ok(h) = FindFirstChangeNotificationW(
                    PCWSTR(wide.as_ptr()),
                    false,
                    FILE_NOTIFY_CHANGE_FILE_NAME | FILE_NOTIFY_CHANGE_LAST_WRITE,
                ) {
                    if !h.is_invalid() {
                        handles.push(h);
                        watched_dirs.push(dir);
                    }
                }
            }

            if handles.is_empty() {
                return;
            }

            loop {
                let wait = WaitForMultipleObjects(&handles, false, INFINITE);
                let idx = wait.0 as usize;
                if idx >= handles.len() {
                    break;
                }
                let dir = &watched_dirs[idx];
                // Wait briefly for Windows Snipping Tool to finish writing the PNG
                std::thread::sleep(Duration::from_millis(260));
                ingest_newest_external_screenshot(dir);

                if FindNextChangeNotification(handles[idx]).is_err() {
                    break;
                }
            }

            for h in handles {
                let _ = FindCloseChangeNotification(h);
            }
        });
}

fn ingest_newest_external_screenshot(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let now = SystemTime::now();
    let mut newest: Option<(SystemTime, PathBuf)> = None;

    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let is_img = path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|ext| {
                ext.eq_ignore_ascii_case("png")
                    || ext.eq_ignore_ascii_case("jpg")
                    || ext.eq_ignore_ascii_case("jpeg")
            });
        if !is_img {
            continue;
        }
        if let Ok(meta) = entry.metadata() {
            if let Ok(modified) = meta.modified() {
                if let Ok(age) = now.duration_since(modified) {
                    if age <= Duration::from_secs(12) {
                        if newest.as_ref().is_none_or(|(t, _)| modified > *t) {
                            newest = Some((modified, path));
                        }
                    }
                }
            }
        }
    }

    let Some((_, path)) = newest else { return };
    if let Some(decoded) = crate::widgets::decode_via_shell_image_factory_sized(&path, 220) {
        let thumb = Arc::new(square_crop_thumbnail(
            &decoded.rgba,
            decoded.width,
            decoded.height,
            STACK_THUMB_PX,
        ));
        record_history_entry(
            path,
            "external",
            decoded.width,
            decoded.height,
            0,
            Some(thumb),
            true,
        );
    }
}
