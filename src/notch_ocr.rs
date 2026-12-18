//! Screenshot OCR for Orbit Dynamic Notch.
//!
//! Uses the native Windows WinRT OCR pipeline (`Windows.Media.Ocr.OcrEngine`)
//! on a background thread so the UI never blocks:
//! 1. Decode the image into RGBA via the shell image factory.
//! 2. Wrap the pixels in a `SoftwareBitmap` (`Bgra8`).
//! 3. Recognize text with the user's installed OCR languages.
//! 4. Copy the recognized text to the clipboard and report a short status.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use windows::Graphics::Imaging::{BitmapPixelFormat, SoftwareBitmap};
use windows::Media::Ocr::OcrEngine;
use windows::Storage::Streams::DataWriter;
use windows::Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize};

const OCR_STATUS_DURATION: Duration = Duration::from_secs(4);
const MAX_OCR_IMAGE_PX: i32 = 4096;

#[derive(Default)]
struct OcrUiState {
    busy: bool,
    status: String,
    status_until: Option<Instant>,
    dirty: bool,
}

static UI_STATE: OnceLock<Mutex<OcrUiState>> = OnceLock::new();

fn ui_state() -> &'static Mutex<OcrUiState> {
    UI_STATE.get_or_init(|| Mutex::new(OcrUiState::default()))
}

fn set_busy(busy: bool, status: &str, ttl: Option<Duration>) {
    if let Ok(mut g) = ui_state().lock() {
        g.busy = busy;
        g.status = status.to_string();
        g.status_until = ttl.map(|d| Instant::now() + d);
        g.dirty = true;
    }
}

pub fn take_dirty() -> bool {
    ui_state()
        .lock()
        .map(|mut g| {
            let d = g.dirty;
            g.dirty = false;
            d
        })
        .unwrap_or(false)
}

/// Returns `(busy, status)` and lazily clears expired status text.
pub fn ui_snapshot() -> (bool, String) {
    let Ok(mut g) = ui_state().lock() else {
        return (false, String::new());
    };
    if !g.busy {
        if let Some(until) = g.status_until {
            if Instant::now() >= until {
                g.status_until = None;
                if !g.status.is_empty() {
                    g.status.clear();
                    g.dirty = true;
                }
            }
        }
    }
    (g.busy, g.status.clone())
}

/// Runs OCR on a specific image path (dragged Library/shelf image item) and
/// copies any recognized text to the clipboard.
pub fn start_path(path: PathBuf) {
    if !path.exists() {
        set_busy(false, "Image not found", Some(OCR_STATUS_DURATION));
        return;
    }
    start_file(path);
}

fn start_file(path: PathBuf) {
    {
        let Ok(mut g) = ui_state().lock() else { return };
        if g.busy {
            return;
        }
        g.busy = true;
        g.status = "Reading text...".to_string();
        g.status_until = None;
        g.dirty = true;
    }

    let spawned = std::thread::Builder::new()
        .name("orbit-ocr".to_string())
        .spawn(move || {
            let result = match ocr_file(&path) {
                Ok(text) if text.trim().is_empty() => {
                    set_busy(false, "No text found", Some(OCR_STATUS_DURATION));
                    return;
                }
                Ok(text) => text,
                Err(msg) => {
                    set_busy(false, &msg, Some(OCR_STATUS_DURATION));
                    return;
                }
            };
            let count = result.chars().count();
            if crate::notch_clipboard::copy_text(&result) {
                set_busy(false, &format!("Copied {count} chars"), Some(OCR_STATUS_DURATION));
            } else {
                set_busy(false, "Clipboard busy", Some(OCR_STATUS_DURATION));
            }
        });
    if spawned.is_err() {
        set_busy(false, "OCR unavailable", Some(OCR_STATUS_DURATION));
    }
}

/// Normalizes OCR lines into clean newline-separated text.
pub fn normalize_ocr_lines(lines: &[String]) -> String {
    let mut out = Vec::new();
    for line in lines {
        let trimmed = line.trim();
        if !trimmed.is_empty() {
            out.push(trimmed);
        }
    }
    out.join("\n")
}

fn ocr_file(path: &Path) -> Result<String, String> {
    let decoded = crate::widgets::decode_via_shell_image_factory_sized(path, MAX_OCR_IMAGE_PX)
        .ok_or_else(|| "Cannot open image".to_string())?;
    if decoded.width == 0 || decoded.height == 0 {
        return Err("Invalid image".to_string());
    }
    ocr_rgba(&decoded.rgba, decoded.width, decoded.height)
}

fn ocr_rgba(rgba: &[u8], width: u32, height: u32) -> Result<String, String> {
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|n| n.checked_mul(4))
        .ok_or_else(|| "Invalid image".to_string())?;
    if rgba.len() < expected {
        return Err("Invalid image".to_string());
    }

    // SoftwareBitmap Bgra8 expects blue, green, red, alpha byte order.
    let mut bgra = rgba[..expected].to_vec();
    for px in bgra.chunks_exact_mut(4) {
        px.swap(0, 2);
        px[3] = 255;
    }

    unsafe {
        let init = RoInitialize(RO_INIT_MULTITHREADED);
        let result = (|| -> Result<String, String> {
            let writer = DataWriter::new().map_err(|_| "OCR unavailable".to_string())?;
            writer
                .WriteBytes(&bgra)
                .map_err(|_| "OCR unavailable".to_string())?;
            let buffer = writer
                .DetachBuffer()
                .map_err(|_| "OCR unavailable".to_string())?;
            let bitmap = SoftwareBitmap::CreateCopyFromBuffer(
                &buffer,
                BitmapPixelFormat::Bgra8,
                width as i32,
                height as i32,
            )
            .map_err(|_| "OCR unavailable".to_string())?;

            let engine = OcrEngine::TryCreateFromUserProfileLanguages()
                .map_err(|_| "OCR language pack unavailable".to_string())?;
            let operation = engine
                .RecognizeAsync(&bitmap)
                .map_err(|_| "OCR failed".to_string())?;
            let ocr_result = operation.get().map_err(|_| "OCR failed".to_string())?;
            let lines = ocr_result
                .Lines()
                .map_err(|_| "OCR failed".to_string())?;
            let count = lines.Size().map_err(|_| "OCR failed".to_string())?;
            let mut texts = Vec::with_capacity(count as usize);
            for i in 0..count {
                if let Ok(line) = lines.GetAt(i) {
                    if let Ok(text) = line.Text() {
                        texts.push(text.to_string_lossy());
                    }
                }
            }
            Ok(normalize_ocr_lines(&texts))
        })();
        if init.is_ok() {
            RoUninitialize();
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_ocr_lines_trims_and_drops_empty_lines() {
        let lines = vec![
            "  Hello world  ".to_string(),
            "   ".to_string(),
            "Second line".to_string(),
        ];
        assert_eq!(normalize_ocr_lines(&lines), "Hello world\nSecond line");
        assert_eq!(normalize_ocr_lines(&[]), "");
    }
}
