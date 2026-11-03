#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod apps;
mod autostart;
mod cache;
mod config;
mod context_menu;
mod desktop;
mod log;

use std::rc::Rc;
use std::sync::{Arc, Mutex};

use slint::winit_030::winit;
use slint::winit_030::winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use slint::winit_030::WinitWindowAccessor;
use slint::{Image, ModelRc, Rgba8Pixel, SharedPixelBuffer, VecModel};
use windows::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError, HWND};
use windows::Win32::System::Threading::CreateMutexW;
use windows::core::w;

use crate::config::{AppRecord, LauncherConfig};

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

    // FemtoVG (OpenGL) is required for DWM per-pixel alpha transparency.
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
    ui.window().set_position(slint::PhysicalPosition::new(area.left, area.top));
    ui.window().set_size(slint::PhysicalSize::new(width, height));

    // Shared configuration state
    let config_arc = Arc::new(Mutex::new(config::load()));
    let hwnd_cell = Arc::new(Mutex::new(HWND(std::ptr::null_mut())));

    // Initial population of main grid
    {
        let cfg = config_arc.lock().unwrap();
        refresh_grid_model(&ui, &cfg);
    }

    // Native window integration once winit has created the HWND
    let weak = ui.as_weak();
    let hwnd_arc_clone = hwnd_cell.clone();
    slint::spawn_local(async move {
        let Some(ui) = weak.upgrade() else { return };
        match ui.window().winit_window().await {
            Ok(w) => match w.window_handle().map(|h| h.as_raw()) {
                Ok(RawWindowHandle::Win32(h)) => {
                    let hwnd = HWND(h.hwnd.get() as *mut _);
                    *hwnd_arc_clone.lock().unwrap() = hwnd;
                    desktop::attach(hwnd);
                }
                other => log!("window: unexpected handle {other:?}"),
            },
            Err(e) => log!("window: no winit window: {e}"),
        }
    })?;

    // Drag and Drop integration from Windows Explorer
    {
        let weak = ui.as_weak();
        let cfg_clone = config_arc.clone();
        desktop::on_file_drop(move |paths| {
            let weak = weak.clone();
            let cfg_clone = cfg_clone.clone();
            let _ = slint::invoke_from_event_loop(move || {
                let Some(ui) = weak.upgrade() else { return };
                let mut changed = false;
                for p in paths {
                    match apps::add_from_path(&p, None) {
                        Ok(rec) => {
                            log!("drag-drop: added app '{}' from {}", rec.name, p.display());
                            let mut cfg = cfg_clone.lock().unwrap();
                            if cfg.add_app(rec) {
                                changed = true;
                            }
                        }
                        Err(e) => log!("drag-drop: failed for {}: {e}", p.display()),
                    }
                }
                if changed {
                    let cfg = cfg_clone.lock().unwrap();
                    refresh_grid_model(&ui, &cfg);
                }
            });
        });
    }

    // 1. Launch App
    {
        let cfg_clone = config_arc.clone();
        ui.on_launch_app(move |app_id| {
            let id = app_id.to_string();
            let cfg = cfg_clone.lock().unwrap();
            if let Some(app) = cfg.apps.iter().find(|a| a.id == id) {
                apps::launch_record(app);
            } else {
                apps::launch(id);
            }
        });
    }

    // 2. Open Group Modal
    {
        let weak = ui.as_weak();
        let cfg_clone = config_arc.clone();
        ui.on_open_group(move |group_id| {
            let Some(ui) = weak.upgrade() else { return };
            let gid = group_id.to_string();
            let cfg = cfg_clone.lock().unwrap();
            if let Some(group) = cfg.groups.iter().find(|g| g.id == gid) {
                refresh_group_modal(&ui, &cfg, group);
                ui.set_modal_open(true);
                ui.set_modal_renaming(false);
            }
        });
    }

    // 3. Close Group Modal
    {
        let weak = ui.as_weak();
        ui.on_close_modal(move || {
            if let Some(ui) = weak.upgrade() {
                ui.set_modal_open(false);
                ui.set_modal_renaming(false);
            }
        });
    }

    // 4. Add App (Open Native File Dialog)
    {
        let weak = ui.as_weak();
        let cfg_clone = config_arc.clone();
        let hwnd_clone = hwnd_cell.clone();
        ui.on_add_app_clicked(move || {
            let weak = weak.clone();
            let cfg_clone = cfg_clone.clone();
            let hwnd_raw = hwnd_clone.lock().unwrap().0 as isize;
            std::thread::spawn(move || {
                let hwnd = HWND(hwnd_raw as *mut _);
                if let Some(path) = apps::pick_application_file(hwnd) {
                    match apps::add_from_path(&path, None) {
                        Ok(rec) => {
                            log!("add_app: added '{}' ({})", rec.name, path.display());
                            let weak = weak.clone();
                            let cfg_clone = cfg_clone.clone();
                            let _ = slint::invoke_from_event_loop(move || {
                                let Some(ui) = weak.upgrade() else { return };
                                let mut cfg = cfg_clone.lock().unwrap();
                                cfg.add_app(rec);
                                refresh_grid_model(&ui, &cfg);
                            });
                        }
                        Err(e) => log!("add_app: error: {e}"),
                    }
                }
            });
        });
    }

    // 5. Add App to Group OR Create New Group
    {
        let weak = ui.as_weak();
        let cfg_clone = config_arc.clone();
        let hwnd_clone = hwnd_cell.clone();
        ui.on_add_app_to_group_clicked(move |target_gid| {
            let gid_str = target_gid.to_string();
            let weak = weak.clone();
            let cfg_clone = cfg_clone.clone();
            let hwnd_raw = hwnd_clone.lock().unwrap().0 as isize;

            if gid_str.is_empty() {
                // "New Group" button from top bar
                let Some(ui) = weak.upgrade() else { return };
                let mut cfg = cfg_clone.lock().unwrap();
                let count = cfg.groups.len() + 1;
                let name = format!("Folder {count}");
                let new_gid = cfg.create_group(&name);
                log!("create_group: created '{name}' (id={new_gid})");
                refresh_grid_model(&ui, &cfg);
            } else {
                // "Add App" button inside an open group modal
                std::thread::spawn(move || {
                    let hwnd = HWND(hwnd_raw as *mut _);
                    if let Some(path) = apps::pick_application_file(hwnd) {
                        match apps::add_from_path(&path, Some(gid_str.clone())) {
                            Ok(rec) => {
                                log!("add_to_group: added '{}' to group {gid_str}", rec.name);
                                let weak = weak.clone();
                                let cfg_clone = cfg_clone.clone();
                                let _ = slint::invoke_from_event_loop(move || {
                                    let Some(ui) = weak.upgrade() else { return };
                                    let mut cfg = cfg_clone.lock().unwrap();
                                    cfg.add_app(rec);
                                    refresh_grid_model(&ui, &cfg);
                                    if let Some(group) = cfg.groups.iter().find(|g| g.id == gid_str) {
                                        refresh_group_modal(&ui, &cfg, group);
                                    }
                                });
                            }
                            Err(e) => log!("add_to_group: error: {e}"),
                        }
                    }
                });
            }
        });
    }

    // 6. Remove Item (App or Group from Home Screen)
    {
        let weak = ui.as_weak();
        let cfg_clone = config_arc.clone();
        ui.on_remove_item(move |item_id| {
            let Some(ui) = weak.upgrade() else { return };
            let id = item_id.to_string();
            let mut cfg = cfg_clone.lock().unwrap();
            if id.starts_with("group-") {
                log!("remove_item: deleting group {id} (ungrouping apps)");
                cfg.delete_group(&id);
            } else {
                log!("remove_item: removing app {id} from launcher");
                cfg.remove_app(&id);
            }
            refresh_grid_model(&ui, &cfg);
        });
    }

    // 7. Remove App from Group (moves app back to main home screen)
    {
        let weak = ui.as_weak();
        let cfg_clone = config_arc.clone();
        ui.on_remove_app_from_group(move |app_id| {
            let Some(ui) = weak.upgrade() else { return };
            let aid = app_id.to_string();
            let mut cfg = cfg_clone.lock().unwrap();
            let gid = ui.get_modal_group_id().to_string();
            cfg.move_app_to_group(&aid, None);
            refresh_grid_model(&ui, &cfg);
            if let Some(group) = cfg.groups.iter().find(|g| g.id == gid) {
                refresh_group_modal(&ui, &cfg, group);
            }
        });
    }

    // 8. Delete Active Group (from inside modal)
    {
        let weak = ui.as_weak();
        let cfg_clone = config_arc.clone();
        ui.on_delete_active_group(move || {
            let Some(ui) = weak.upgrade() else { return };
            let gid = ui.get_modal_group_id().to_string();
            let mut cfg = cfg_clone.lock().unwrap();
            cfg.delete_group(&gid);
            ui.set_modal_open(false);
            refresh_grid_model(&ui, &cfg);
        });
    }

    // 9. Rename Active Group
    {
        let weak = ui.as_weak();
        let cfg_clone = config_arc.clone();
        ui.on_rename_active_group(move |new_name| {
            let Some(ui) = weak.upgrade() else { return };
            let gid = ui.get_modal_group_id().to_string();
            let name_str = new_name.to_string();
            let mut cfg = cfg_clone.lock().unwrap();
            if cfg.rename_group(&gid, &name_str) {
                ui.set_modal_group_name(name_str.trim().into());
                refresh_grid_model(&ui, &cfg);
            }
        });
    }

    // 10. Drag-and-Drop: Reorder Items on Main Grid
    {
        let weak = ui.as_weak();
        let cfg_clone = config_arc.clone();
        ui.on_reorder_items(move |from_idx, to_idx| {
            let Some(ui) = weak.upgrade() else { return };
            let mut cfg = cfg_clone.lock().unwrap();
            if cfg.reorder_items(from_idx as usize, to_idx as usize) {
                log!("drag_reorder: moved item from {} to {}", from_idx, to_idx);
                refresh_grid_model(&ui, &cfg);
            }
        });
    }

    // 11. Drag-and-Drop: Move App into Existing Group
    {
        let weak = ui.as_weak();
        let cfg_clone = config_arc.clone();
        ui.on_drop_app_on_group(move |app_id, group_id| {
            let Some(ui) = weak.upgrade() else { return };
            let mut cfg = cfg_clone.lock().unwrap();
            let aid = app_id.to_string();
            let gid = group_id.to_string();
            log!("drag_group: moving app {aid} into existing group {gid}");
            cfg.move_app_to_group(&aid, Some(gid));
            refresh_grid_model(&ui, &cfg);
        });
    }

    // 12. Drag-and-Drop: Drop App on App to Create New Group
    {
        let weak = ui.as_weak();
        let cfg_clone = config_arc.clone();
        ui.on_drop_app_on_app(move |app1_id, app2_id| {
            let Some(ui) = weak.upgrade() else { return };
            let mut cfg = cfg_clone.lock().unwrap();
            let a1 = app1_id.to_string();
            let a2 = app2_id.to_string();
            if let Some(gid) = cfg.group_two_apps(&a1, &a2) {
                log!("drag_group: created new group {gid} from apps {a1} and {a2}");
                refresh_grid_model(&ui, &cfg);
            }
        });
    }

    // 13. Drag-and-Drop: Extract App from Group to Home Screen Grid
    {
        let weak = ui.as_weak();
        let cfg_clone = config_arc.clone();
        ui.on_extract_app_from_group(move |app_id, target_slot| {
            let Some(ui) = weak.upgrade() else { return };
            let mut cfg = cfg_clone.lock().unwrap();
            let aid = app_id.to_string();
            let slot = target_slot.max(0) as usize;
            log!("drag_extract: extracting app {aid} from group to home grid slot {slot}");
            if cfg.extract_app_from_group_to_index(&aid, slot) {
                refresh_grid_model(&ui, &cfg);
                let gid = ui.get_modal_group_id().to_string();
                if let Some(group) = cfg.groups.iter().find(|g| g.id == gid) {
                    refresh_group_modal(&ui, &cfg, group);
                }
            }
        });
    }

    // 14. Drag-and-Drop: Reorder Apps within Group
    {
        let weak = ui.as_weak();
        let cfg_clone = config_arc.clone();
        ui.on_reorder_apps_in_group(move |group_id, from_idx, to_idx| {
            let Some(ui) = weak.upgrade() else { return };
            let mut cfg = cfg_clone.lock().unwrap();
            let gid = group_id.to_string();
            if cfg.reorder_apps_in_group(&gid, from_idx as usize, to_idx as usize) {
                log!("reorder_group_apps: group {gid} from {from_idx} to {to_idx}");
                refresh_grid_model(&ui, &cfg);
                if let Some(group) = cfg.groups.iter().find(|g| g.id == gid) {
                    refresh_group_modal(&ui, &cfg, group);
                }
            }
        });
    }

    // 15. Toggle Edit Mode
    {
        let weak = ui.as_weak();
        ui.on_toggle_edit_mode(move || {
            if let Some(ui) = weak.upgrade() {
                let cur = ui.get_edit_mode();
                log!("edit_mode: toggled to {}", cur);
            }
        });
    }

    // 16. Context Menu: Open Native App Context Menu
    {
        let hwnd_clone = hwnd_cell.clone();
        let cfg_clone = config_arc.clone();
        ui.on_open_app_context_menu(move |app_id| {
            let hwnd = *hwnd_clone.lock().unwrap();
            let aid = app_id.to_string();
            let cfg = cfg_clone.lock().unwrap();
            if let Some(app) = cfg.apps.iter().find(|a| a.id == aid) {
                let target_path = std::path::PathBuf::from(&app.target);
                let args = if app.arguments.trim().is_empty() { None } else { Some(app.arguments.as_str()) };
                let working_dir = if app.working_dir.trim().is_empty() { None } else { Some(app.working_dir.as_str()) };
                log!("context_menu: opening native context menu for app '{}' ({})", app.name, app.target);
                if let Err(e) = context_menu::show_file_context_menu(hwnd, &target_path, args, working_dir, None) {
                    log!("context_menu: failed to show file context menu: {e}");
                }
            }
        });
    }

    // 17. Context Menu: Open Native Desktop Context Menu
    {
        let hwnd_clone = hwnd_cell.clone();
        ui.on_open_desktop_context_menu(move || {
            let hwnd = *hwnd_clone.lock().unwrap();
            log!("context_menu: opening native desktop background context menu");
            if let Err(e) = context_menu::show_desktop_context_menu(hwnd, None) {
                log!("context_menu: failed to show desktop context menu: {e}");
            }
        });
    }

    ui.run()?;
    Ok(())
}

fn load_icon_image(icon_name: &Option<String>) -> Image {
    if let Some(name) = icon_name {
        if let Some(icons_dir) = crate::cache::cache_dir().map(|d| d.join("icons")) {
            let path = icons_dir.join(name);
            if let Some(data) = crate::cache::read_png(&path) {
                return Image::from_rgba8(
                    SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(&data.rgba, data.width, data.height)
                );
            }
        }
    }
    Image::default()
}

fn refresh_grid_model(ui: &LauncherWindow, cfg: &LauncherConfig) {
    let mut grid_items = Vec::new();

    for tag in &cfg.order {
        if let Some(aid) = tag.strip_prefix("app:") {
            if let Some(app) = cfg.apps.iter().find(|a| a.id == aid) {
                grid_items.push(GridItem {
                    id: app.id.clone().into(),
                    name: app.name.clone().into(),
                    is_group: false,
                    icon: load_icon_image(&app.icon_file),
                    full_bleed: app.full_bleed,
                    preview1: Image::default(),
                    preview2: Image::default(),
                    preview3: Image::default(),
                    preview4: Image::default(),
                    has_p1: false,
                    has_p2: false,
                    has_p3: false,
                    has_p4: false,
                    count: 0,
                });
            }
        } else if let Some(gid) = tag.strip_prefix("group:") {
            if let Some(group) = cfg.groups.iter().find(|g| g.id == gid) {
                let group_apps: Vec<&AppRecord> = cfg.apps.iter().filter(|a| a.group_id.as_deref() == Some(gid)).collect();
                let p1 = group_apps.get(0).map(|a| load_icon_image(&a.icon_file)).unwrap_or_default();
                let p2 = group_apps.get(1).map(|a| load_icon_image(&a.icon_file)).unwrap_or_default();
                let p3 = group_apps.get(2).map(|a| load_icon_image(&a.icon_file)).unwrap_or_default();
                let p4 = group_apps.get(3).map(|a| load_icon_image(&a.icon_file)).unwrap_or_default();

                grid_items.push(GridItem {
                    id: group.id.clone().into(),
                    name: group.name.clone().into(),
                    is_group: true,
                    icon: Image::default(),
                    full_bleed: false,
                    preview1: p1,
                    preview2: p2,
                    preview3: p3,
                    preview4: p4,
                    has_p1: group_apps.len() > 0,
                    has_p2: group_apps.len() > 1,
                    has_p3: group_apps.len() > 2,
                    has_p4: group_apps.len() > 3,
                    count: group_apps.len() as i32,
                });
            }
        }
    }

    ui.set_items(ModelRc::from(Rc::new(VecModel::from(grid_items))));
}

fn refresh_group_modal(ui: &LauncherWindow, cfg: &LauncherConfig, group: &config::GroupRecord) {
    ui.set_modal_group_id(group.id.clone().into());
    ui.set_modal_group_name(group.name.clone().into());

    let group_apps: Vec<GroupModalApp> = cfg.apps.iter()
        .filter(|a| a.group_id.as_deref() == Some(&group.id))
        .map(|a| GroupModalApp {
            id: a.id.clone().into(),
            name: a.name.clone().into(),
            icon: load_icon_image(&a.icon_file),
            full_bleed: a.full_bleed,
        })
        .collect();

    ui.set_modal_apps(ModelRc::from(Rc::new(VecModel::from(group_apps))));
}
