//! Automatic Windows startup via the per-user `Run` registry key
//! (no admin rights required, visible in Task Manager → Startup apps).

use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, WIN32_ERROR};
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, REG_SZ, RegDeleteKeyValueW, RegSetKeyValueW};
use windows::core::w;

const RUN_KEY: windows::core::PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
const VALUE_NAME: windows::core::PCWSTR = w!("GridLauncher");

fn check(err: WIN32_ERROR) -> windows::core::Result<()> {
    err.ok()
}

/// Registers (or refreshes) the startup entry for the current executable.
pub fn enable() -> windows::core::Result<()> {
    let exe = std::env::current_exe().map_err(|e| windows::core::Error::new(windows::core::HRESULT(-1), e.to_string()))?;
    let command = format!("\"{}\" --autostart", exe.display());
    let wide: Vec<u16> = command.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        check(RegSetKeyValueW(
            HKEY_CURRENT_USER,
            RUN_KEY,
            VALUE_NAME,
            REG_SZ.0,
            Some(wide.as_ptr() as *const _),
            (wide.len() * 2) as u32,
        ))
    }
}

pub fn disable() -> windows::core::Result<()> {
    let r = unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN_KEY, VALUE_NAME) };
    if r == ERROR_FILE_NOT_FOUND { Ok(()) } else { check(r) }
}
