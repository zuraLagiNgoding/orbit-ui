//! Automatic Windows startup via:
//! 1. Per-user Windows Task Scheduler `LogonTrigger` (`Priority = 4`) so Orbit
//!    launches at the exact second of user logon alongside services/tasks like
//!    Windhawk and Wallpaper Engine (bypassing Explorer's 1-2 minute serial `Run` queue).
//! 2. `HKCU\Software\Microsoft\Windows\CurrentVersion\Explorer\Serialize`
//!    (`StartupDelayInMSec = 0`, `WaitForIdleState = 0`) to eliminate Windows
//!    Explorer's artificial startup throttle.
//! 3. Per-user `HKCU\...\Run` registry key (kept so Orbit remains visible in
//!    Task Manager → Startup apps and acts as a fallback; the single-instance
//!    mutex guarantees no duplicate process if both fire).

use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::Command;
use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, WIN32_ERROR};
use windows::Win32::System::Registry::{
    HKEY_CURRENT_USER, REG_DWORD, REG_SZ, RegDeleteKeyValueW, RegSetKeyValueW,
};
use windows::core::w;

const RUN_KEY: windows::core::PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
const SERIALIZE_KEY: windows::core::PCWSTR =
    w!("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Serialize");
const VALUE_NAME: windows::core::PCWSTR = w!("Orbit");
const LEGACY_VALUE_NAME: windows::core::PCWSTR = w!("GridLauncher");
const TASK_NAME: &str = "OrbitStartupTask";
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

fn check(err: WIN32_ERROR) -> windows::core::Result<()> {
    err.ok()
}

/// Disables Windows Explorer's built-in ~10s+ startup delay (`StartupDelayInMSec`
/// and `WaitForIdleState`) so all logon desktop utilities start immediately.
fn disable_explorer_startup_delay() {
    let zero: u32 = 0;
    unsafe {
        let _ = RegSetKeyValueW(
            HKEY_CURRENT_USER,
            SERIALIZE_KEY,
            w!("StartupDelayInMSec"),
            REG_DWORD.0,
            Some(&zero as *const u32 as *const _),
            std::mem::size_of::<u32>() as u32,
        );
        let _ = RegSetKeyValueW(
            HKEY_CURRENT_USER,
            SERIALIZE_KEY,
            w!("WaitForIdleState"),
            REG_DWORD.0,
            Some(&zero as *const u32 as *const _),
            std::mem::size_of::<u32>() as u32,
        );
    }
}

fn xml_escape(input: &str) -> String {
    input
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

/// Registers a per-user `LogonTrigger` task in Windows Task Scheduler (no admin
/// rights required when scoped to current user with `LeastPrivilege`) at
/// interactive priority (`Priority = 4`) so `taskhostw.exe` starts Orbit at the
/// exact instant of logon without waiting for Explorer's `Run` queue.
fn register_logon_scheduled_task(exe: &Path) {
    let username = std::env::var("USERNAME").unwrap_or_default();
    if username.trim().is_empty() {
        return;
    }
    let user_escaped = xml_escape(username.trim());
    let exe_escaped = xml_escape(&exe.to_string_lossy());
    let work_dir_escaped = exe
        .parent()
        .map(|p| xml_escape(&p.to_string_lossy()))
        .unwrap_or_default();

    let xml = format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.3" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <Triggers>
    <LogonTrigger>
      <Enabled>true</Enabled>
      <UserId>{user_escaped}</UserId>
    </LogonTrigger>
  </Triggers>
  <Principals>
    <Principal id="Author">
      <UserId>{user_escaped}</UserId>
      <LogonType>InteractiveToken</LogonType>
      <RunLevel>LeastPrivilege</RunLevel>
    </Principal>
  </Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <AllowHardTerminate>true</AllowHardTerminate>
    <StartWhenAvailable>false</StartWhenAvailable>
    <RunOnlyIfNetworkAvailable>false</RunOnlyIfNetworkAvailable>
    <AllowStartOnDemand>true</AllowStartOnDemand>
    <Enabled>true</Enabled>
    <Hidden>false</Hidden>
    <RunOnlyIfIdle>false</RunOnlyIfIdle>
    <DisallowStartOnRemoteAppSession>false</DisallowStartOnRemoteAppSession>
    <UseUnifiedSchedulingEngine>true</UseUnifiedSchedulingEngine>
    <WakeToRun>false</WakeToRun>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <Priority>4</Priority>
  </Settings>
  <Actions Context="Author">
    <Exec>
      <Command>{exe_escaped}</Command>
      <Arguments>--autostart</Arguments>
      <WorkingDirectory>{work_dir_escaped}</WorkingDirectory>
    </Exec>
  </Actions>
</Task>"#
    );

    let xml_path = std::env::temp_dir().join("orbit_logon_task.xml");
    // Write UTF-16LE with BOM as expected by schtasks.exe
    let mut utf16_bytes = Vec::with_capacity(2 + xml.len() * 2);
    utf16_bytes.extend_from_slice(&[0xFF, 0xFE]);
    for unit in xml.encode_utf16() {
        utf16_bytes.extend_from_slice(&unit.to_le_bytes());
    }
    if std::fs::write(&xml_path, &utf16_bytes).is_ok() {
        let _ = Command::new("schtasks.exe")
            .args([
                "/Create",
                "/TN",
                TASK_NAME,
                "/XML",
                &xml_path.to_string_lossy(),
                "/F",
            ])
            .creation_flags(CREATE_NO_WINDOW)
            .status();
        let _ = std::fs::remove_file(&xml_path);
    }
}

fn unregister_logon_scheduled_task() {
    let _ = Command::new("schtasks.exe")
        .args(["/Delete", "/TN", TASK_NAME, "/F"])
        .creation_flags(CREATE_NO_WINDOW)
        .status();
}

/// Registers (or refreshes) the startup entry for the current executable.
pub fn enable() -> windows::core::Result<()> {
    // Clean up legacy key if it existed
    unsafe {
        let _ = RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN_KEY, LEGACY_VALUE_NAME);
    }
    disable_explorer_startup_delay();

    let exe = std::env::current_exe()
        .map_err(|e| windows::core::Error::new(windows::core::HRESULT(-1), e.to_string()))?;

    // Spawn background thread so schtasks.exe never adds latency to Orbit's own startup
    let exe_for_task = exe.clone();
    std::thread::Builder::new()
        .name("orbit-autostart-reg".into())
        .spawn(move || {
            register_logon_scheduled_task(&exe_for_task);
        })
        .ok();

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
    unsafe {
        let _ = RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN_KEY, LEGACY_VALUE_NAME);
    }
    unregister_logon_scheduled_task();
    let r = unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN_KEY, VALUE_NAME) };
    if r == ERROR_FILE_NOT_FOUND { Ok(()) } else { check(r) }
}
