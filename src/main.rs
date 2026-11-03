#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod apps;
mod autostart;
mod cache;
mod desktop;
mod log;

use std::rc::Rc;

use slint::winit_030::winit;
use slint::winit_030::winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use slint::winit_030::WinitWindowAccessor;
use slint::{Image, Model, ModelRc, Rgba8Pixel, SharedPixelBuffer, VecModel};
use windows::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError, HWND};
use windows::Win32::System::Threading::CreateMutexW;
use windows::core::w;

slint::include_modules!();

const USAGE: &str = "grid-launcher [--no-autostart | --enable-autostart | --disable-autostart]";

fn main() -> Result<(), Box<dyn std::error::Error>> {
    log::init();

    let args: Vec<String> = std::env::args().skip(1).collect();
    let has = |flag: &str| args.iter().any(|a| a == flag);
    if has("--help") || has("-h") {
        println!("{USAGE}");
        return Ok(());
    }
    if has("--disable-autostart") {
        autostart::disable()?;
        log!("autostart: disabled");
        return Ok(());
    }
    if has("--enable-autostart") {
        autostart::enable()?;
        log!("autostart: enabled");
        return Ok(());
    }

    // Single instance (autostart + manual launch must not stack windows).
    let _instance = unsafe { CreateMutexW(None, true, w!("Local\\GridLauncher.Instance")) }?;
    if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        log!("another instance is already running");
        return Ok(());
    }

    if !has("--no-autostart") {
        match autostart::enable() {
            Ok(()) => log!("autostart: registered"),
            Err(e) => log!("autostart: failed to register: {e}"),
        }
    }

    desktop::enable_dpi_awareness();
    let area = desktop::target_rect();
    let (width, height) = ((area.right - area.left) as u32, (area.bottom - area.top) as u32);
    log!("window: target rect {area:?}");

    // FemtoVG (OpenGL) is required: its WGL surface carries an alpha channel
    // that DWM composites per pixel. The software renderer presents through
    // GDI without alpha and would paint an opaque black background.
    slint::BackendSelector::new()
        .backend_name("winit".into())
        .renderer_name("femtovg".into())
        .with_winit_window_attributes_hook(move |attrs| {
            use winit::platform::windows::WindowAttributesExtWindows;
            attrs
                .with_title("Grid Launcher")
                .with_transparent(true)
                .with_decorations(false)
                .with_resizable(false)
                .with_skip_taskbar(true)
                .with_position(winit::dpi::PhysicalPosition::new(area.left, area.top))
                .with_inner_size(winit::dpi::PhysicalSize::new(width, height))
        })
        .select()?;

    let ui = LauncherWindow::new()?;
    ui.set_apps(ModelRc::from(Rc::new(VecModel::<AppEntry>::default())));
    ui.window().set_position(slint::PhysicalPosition::new(area.left, area.top));
    ui.window().set_size(slint::PhysicalSize::new(width, height));
    ui.on_launch(|id| apps::launch(id.to_string()));

    // Native window integration once winit has created the HWND.
    let weak = ui.as_weak();
    slint::spawn_local(async move {
        let Some(ui) = weak.upgrade() else { return };
        match ui.window().winit_window().await {
            Ok(w) => match w.window_handle().map(|h| h.as_raw()) {
                Ok(RawWindowHandle::Win32(h)) => desktop::attach(HWND(h.hwnd.get() as *mut _)),
                other => log!("window: unexpected handle {other:?}"),
            },
            Err(e) => log!("window: no winit window: {e}"),
        }
    })?;

    // Discovery runs off the UI thread; results are marshalled back.
    let weak = ui.as_weak();
    std::thread::spawn(move || {
        apps::refresh_worker(move |list| {
            let weak = weak.clone();
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(ui) = weak.upgrade() {
                    apply(&ui, list);
                }
            });
        });
    });

    ui.run()?;
    Ok(())
}

fn apply(ui: &LauncherWindow, list: Vec<apps::AppPayload>) {
    let entries: Vec<AppEntry> = list
        .into_iter()
        .map(|a| AppEntry {
            icon: a
                .icon
                .map(|i| {
                    Image::from_rgba8(SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(&i.rgba, i.width, i.height))
                })
                .unwrap_or_default(),
            id: a.id.into(),
            name: a.name.into(),
            full_bleed: a.full_bleed,
        })
        .collect();
    let model = ui.get_apps();
    match model.as_any().downcast_ref::<VecModel<AppEntry>>() {
        Some(vm) => vm.set_vec(entries),
        None => ui.set_apps(ModelRc::from(Rc::new(VecModel::from(entries)))),
    }
}
