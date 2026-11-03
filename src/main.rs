#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod apps;
mod autostart;
mod cache;
mod config;
mod context_menu;
mod desktop;
mod discovery;
mod log;
mod widgets;

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::Path;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use slint::winit_030::winit;
use slint::winit_030::winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use slint::winit_030::WinitWindowAccessor;
use slint::{Image, ModelRc, Rgba8Pixel, SharedPixelBuffer, Timer, TimerMode, VecModel};
use windows::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError, HWND};
use windows::Win32::System::Threading::CreateMutexW;
use windows::core::w;

use config::{AppRecord, LauncherConfig, WorkspaceRecord};
use widgets::{
    GRID_CELL_HEIGHT, GRID_CELL_WIDTH, GRID_H_GAP, GRID_ICON_SIZE, GRID_TOP_MARGIN, GRID_V_GAP,
    WidgetRecord, WidgetType, compute_grid_columns, compute_grid_left, format_clock_and_date,
    grid_cell_to_pixel_rect, load_widget_image_data, pick_image_files, pixel_pos_to_grid_cell,
    pixel_size_to_grid_span, registry_entry, resolve_widget_grid_placement, widget_image_cache_key,
};

slint::include_modules!();

/// UI-thread cache for decoded icon `Image` handles and constructed workspace `ModelRc<GridItem>` models.
///
/// Ensures that:
/// 1. Switching or revisiting workspaces never re-reads or re-decodes PNG files from disk.
/// 2. Unmodified workspaces reuse their `ModelRc<GridItem>` in O(1) without rebuilding models.
/// 3. Off-screen workspaces outside `[active - 1, active + 1]` are not bound to Slint UI properties.
#[derive(Default)]
struct UiModelCache {
    icons: HashMap<String, Image>,
    widget_images: HashMap<String, Image>,
    workspace_models: HashMap<String, (u64, ModelRc<GridItem>, i32)>,
    last_workspace_create: Option<Instant>,
    slideshow_last_step: HashMap<String, Instant>,
    dirty_autosave: bool,
    last_autosave_edit: Option<Instant>,
    last_clock_signature: String,
}

fn workspace_layout_fingerprint(ws: &WorkspaceRecord, columns: i32) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    ws.id.hash(&mut hasher);
    columns.hash(&mut hasher);
    ws.order.hash(&mut hasher);
    for g in &ws.groups {
        g.id.hash(&mut hasher);
        g.name.hash(&mut hasher);
    }
    for a in &ws.apps {
        a.id.hash(&mut hasher);
        a.name.hash(&mut hasher);
        a.icon_file.hash(&mut hasher);
        a.full_bleed.hash(&mut hasher);
        a.group_id.hash(&mut hasher);
    }
    for w in &ws.widgets {
        w.id.hash(&mut hasher);
        w.visible.hash(&mut hasher);
        w.grid_col.hash(&mut hasher);
        w.grid_row.hash(&mut hasher);
        w.col_span.hash(&mut hasher);
        w.row_span.hash(&mut hasher);
    }
    hasher.finish()
}

impl UiModelCache {
    fn get_or_load_icon(&mut self, icon_name: &Option<String>) -> Image {
        let Some(name) = icon_name else {
            return Image::default();
        };
        if let Some(img) = self.icons.get(name) {
            return img.clone();
        };
        let img = load_icon_image_from_disk(name);
        self.icons.insert(name.clone(), img.clone());
        img
    }

    fn invalidate_workspace(&mut self, workspace_id: &str) {
        self.workspace_models.remove(workspace_id);
    }

    fn get_or_load_widget_image(&mut self, path_str: &str) -> (Image, bool, bool) {
        let trimmed = path_str.trim();
        if trimmed.is_empty() {
            return (Image::default(), false, false);
        }
        let path = Path::new(trimmed);
        if !path.exists() || !path.is_file() {
            return (Image::default(), false, true);
        }
        let Some(cache_key) = widget_image_cache_key(path) else {
            return (Image::default(), false, true);
        };
        if let Some(img) = self.widget_images.get(&cache_key) {
            return (img.clone(), true, false);
        }
        if let Some(data) = load_widget_image_data(path) {
            let img = Image::from_rgba8(SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(
                &data.rgba,
                data.width,
                data.height,
            ));
            self.widget_images.insert(cache_key, img.clone());
            (img, true, false)
        } else {
            (Image::default(), false, true)
        }
    }

    fn build_workspace_widgets_model(
        &mut self,
        ws: &WorkspaceRecord,
        columns: i32,
        screen_w: i32,
    ) -> ModelRc<WidgetItemUi> {
        let mut items = Vec::with_capacity(ws.widgets.len());
        for w in &ws.widgets {
            if !w.visible {
                continue;
            }
            items.push(self.build_widget_item_ui(w, columns, screen_w));
        }
        ModelRc::from(Rc::new(VecModel::from(items)))
    }

    fn build_widget_item_ui(
        &mut self,
        w: &WidgetRecord,
        columns: i32,
        screen_w: i32,
    ) -> WidgetItemUi {
        let entry = registry_entry(w.widget_type);
        let (px_x, px_y, px_w, px_h) = grid_cell_to_pixel_rect(
            w.grid_col,
            w.grid_row,
            w.col_span.max(1),
            w.row_span.max(1),
            screen_w,
            columns,
        );

        // 1. Clock & Date fields
        let formatted_clock = if w.widget_type == WidgetType::Clock {
            format_clock_and_date(&w.clock_config)
        } else {
            widgets::FormattedClock {
                time_text: String::new(),
                period_text: String::new(),
                date_text: String::new(),
                weekday_text: String::new(),
            }
        };

        // 2. Image Widget fields
        let (image_data, image_has_data, image_missing_file, image_file_label) =
            if w.widget_type == WidgetType::Image {
                if let Some(cur_path) = w.image_config.current_image_path() {
                    let (img, has, missing) = self.get_or_load_widget_image(cur_path);
                    let label = Path::new(cur_path)
                        .file_name()
                        .and_then(|s| s.to_str())
                        .unwrap_or("")
                        .to_string();
                    (img, has, missing, label)
                } else {
                    (Image::default(), false, false, String::new())
                }
            } else {
                (Image::default(), false, false, String::new())
            };

        // 3. Sticky Notes fields
        let active_note_idx = w
            .sticky_config
            .active_note_index
            .min(w.sticky_config.notes.len().saturating_sub(1));
        let active_note = w.sticky_config.notes.get(active_note_idx);
        let sticky_tabs: Vec<WidgetStickyTabUi> = w
            .sticky_config
            .notes
            .iter()
            .enumerate()
            .map(|(idx, n)| WidgetStickyTabUi {
                index: idx as i32,
                title: n.title.clone().into(),
                active: idx == active_note_idx,
            })
            .collect();
        let sticky_checklist: Vec<WidgetStickyChecklistUi> = active_note
            .map(|n| {
                n.checklist
                    .iter()
                    .map(|c| WidgetStickyChecklistUi {
                        id: c.id.clone().into(),
                        text: c.text.clone().into(),
                        checked: c.checked,
                    })
                    .collect()
            })
            .unwrap_or_default();

        // 4. To-do List fields
        let mut todo_tasks = Vec::with_capacity(w.todo_config.tasks.len());
        let mut incomplete_count = 0i32;
        let mut completed_count = 0i32;
        // Display incomplete tasks prominently first, followed by completed tasks
        for t in w.todo_config.tasks.iter().filter(|t| !t.completed) {
            incomplete_count += 1;
            todo_tasks.push(WidgetTodoTaskUi {
                id: t.id.clone().into(),
                title: t.title.clone().into(),
                completed: false,
                due_date: t.due_date.clone().into(),
                priority: t.priority.clone().into(),
            });
        }
        for t in w.todo_config.tasks.iter().filter(|t| t.completed) {
            completed_count += 1;
            todo_tasks.push(WidgetTodoTaskUi {
                id: t.id.clone().into(),
                title: t.title.clone().into(),
                completed: true,
                due_date: t.due_date.clone().into(),
                priority: t.priority.clone().into(),
            });
        }

        WidgetItemUi {
            id: w.id.clone().into(),
            widget_type: w.widget_type.as_str().into(),
            grid_col: w.grid_col,
            grid_row: w.grid_row,
            col_span: w.col_span.max(1),
            row_span: w.row_span.max(1),
            min_col_span: entry.min_col_span,
            min_row_span: entry.min_row_span,
            max_col_span: entry.max_col_span,
            max_row_span: entry.max_row_span,
            x: px_x as f32,
            y: px_y as f32,
            w: px_w as f32,
            h: px_h as f32,
            min_w: entry.min_width as f32,
            min_h: entry.min_height as f32,
            max_w: entry.max_width as f32,
            max_h: entry.max_height as f32,

            clock_time: formatted_clock.time_text.into(),
            clock_period: formatted_clock.period_text.into(),
            clock_date: formatted_clock.date_text.into(),
            clock_weekday: formatted_clock.weekday_text.into(),
            clock_use_24h: w.clock_config.use_24h,
            clock_show_seconds: w.clock_config.show_seconds,
            clock_show_weekday: w.clock_config.show_weekday,
            clock_date_format: w.clock_config.date_format.clone().into(),

            image_data,
            image_has_data,
            image_missing_file,
            image_count: w.image_config.images.len() as i32,
            image_active_index: w.image_config.active_index as i32,
            image_display_mode: w.image_config.display_mode.clone().into(),
            image_slideshow_enabled: w.image_config.slideshow_enabled,
            image_slideshow_interval: w.image_config.slideshow_interval_secs as i32,
            image_file_label: image_file_label.into(),

            sticky_note_count: w.sticky_config.notes.len() as i32,
            sticky_active_index: active_note_idx as i32,
            sticky_title: active_note
                .map(|n| n.title.clone())
                .unwrap_or_default()
                .into(),
            sticky_content: active_note
                .map(|n| n.content.clone())
                .unwrap_or_default()
                .into(),
            sticky_color: active_note
                .map(|n| n.color.clone())
                .unwrap_or_else(|| "yellow".to_string())
                .into(),
            sticky_format_mode: active_note
                .map(|n| n.format_mode.clone())
                .unwrap_or_else(|| "text".to_string())
                .into(),
            sticky_tabs: ModelRc::from(Rc::new(VecModel::from(sticky_tabs))),
            sticky_checklist: ModelRc::from(Rc::new(VecModel::from(sticky_checklist))),

            todo_tasks: ModelRc::from(Rc::new(VecModel::from(todo_tasks))),
            todo_incomplete_count: incomplete_count,
            todo_completed_count: completed_count,
        }
    }

    fn get_or_build_workspace_model(
        &mut self,
        ws: &WorkspaceRecord,
        columns: i32,
    ) -> (ModelRc<GridItem>, i32) {
        let cols = columns.clamp(4, 8);
        let fp = workspace_layout_fingerprint(ws, cols);
        if let Some((cached_fp, existing, total_rows)) = self.workspace_models.get(&ws.id) {
            if *cached_fp == fp {
                return (existing.clone(), *total_rows);
            }
        }
        let mut grid_items = Vec::new();
        for tag in &ws.order {
            if let Some(aid) = tag.strip_prefix("app:") {
                if let Some(app) = ws.apps.iter().find(|a| a.id == aid) {
                    let icon = self.get_or_load_icon(&app.icon_file);
                    grid_items.push(GridItem {
                        id: app.id.clone().into(),
                        name: app.name.clone().into(),
                        is_group: false,
                        icon,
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
                        grid_col: 0,
                        grid_row: 0,
                    });
                }
            } else if let Some(gid) = tag.strip_prefix("group:") {
                if let Some(group) = ws.groups.iter().find(|g| g.id == gid) {
                    let group_apps: Vec<&AppRecord> = ws
                        .apps
                        .iter()
                        .filter(|a| a.group_id.as_deref() == Some(gid))
                        .collect();
                    let p1 = group_apps
                        .first()
                        .map(|a| self.get_or_load_icon(&a.icon_file))
                        .unwrap_or_default();
                    let p2 = group_apps
                        .get(1)
                        .map(|a| self.get_or_load_icon(&a.icon_file))
                        .unwrap_or_default();
                    let p3 = group_apps
                        .get(2)
                        .map(|a| self.get_or_load_icon(&a.icon_file))
                        .unwrap_or_default();
                    let p4 = group_apps
                        .get(3)
                        .map(|a| self.get_or_load_icon(&a.icon_file))
                        .unwrap_or_default();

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
                        has_p1: !group_apps.is_empty(),
                        has_p2: group_apps.len() > 1,
                        has_p3: group_apps.len() > 2,
                        has_p4: group_apps.len() > 3,
                        count: group_apps.len() as i32,
                        grid_col: 0,
                        grid_row: 0,
                    });
                }
            }
        }

        // Compute non-overlapping unified grid cell coordinates around all visible widgets
        let app_positions = ws.compute_app_grid_positions(cols);
        let mut max_row = 1i32;
        for (item, (col, row)) in grid_items.iter_mut().zip(app_positions.iter()) {
            item.grid_col = *col;
            item.grid_row = *row;
            max_row = max_row.max(*row + 1);
        }
        for w in &ws.widgets {
            if w.visible {
                max_row = max_row.max(w.grid_row + w.row_span.max(1));
            }
        }

        let model = ModelRc::from(Rc::new(VecModel::from(grid_items)));
        self.workspace_models
            .insert(ws.id.clone(), (fp, model.clone(), max_row));
        (model, max_row)
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    log::init();

    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--uninstall") {
        let _ = autostart::disable();
        return Ok(());
    }

    // Single-instance guard: exit silently if another instance is already running.
    unsafe {
        let _mutex = CreateMutexW(None, true, w!("Local\\GridLauncher_SingleInstance_v1"))?;
        if GetLastError() == ERROR_ALREADY_EXISTS {
            log!("already running, exiting");
            return Ok(());
        }
    }

    // Register auto-start in HKCU\...\Run if not already pointing at this binary.
    if !args.iter().any(|a| a == "--no-autostart") {
        let _ = autostart::enable();
    }

    desktop::enable_dpi_awareness();
    discovery::start_background_discovery_warmup();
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

    // Shared configuration state and UI-thread model/icon cache
    let config_arc = Arc::new(Mutex::new(config::load()));
    let ui_cache = Rc::new(RefCell::new(UiModelCache::default()));
    let hwnd_cell = Arc::new(Mutex::new(HWND(std::ptr::null_mut())));

    // Initial population of active workspace and adjacent virtualized models
    {
        let cfg = config_arc.lock().unwrap();
        let mut cache = ui_cache.borrow_mut();
        refresh_grid_model(&ui, &cfg, &mut cache);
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
                    let mut cache = UiModelCache::default();
                    refresh_grid_model(&ui, &cfg, &mut cache);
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
            if let Some(app) = cfg.find_app(&id) {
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
        let cache_clone = ui_cache.clone();
        ui.on_open_group(move |group_id| {
            let Some(ui) = weak.upgrade() else { return };
            let gid = group_id.to_string();
            let cfg = cfg_clone.lock().unwrap();
            if let Some(group) = cfg.groups.iter().find(|g| g.id == gid) {
                let mut cache = cache_clone.borrow_mut();
                refresh_group_modal(&ui, &cfg, group, &mut cache);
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

    // 4. Add App (Open Native Windows Application Discovery & Selection Dialog)
    {
        let weak = ui.as_weak();
        let cfg_clone = config_arc.clone();
        let hwnd_clone = hwnd_cell.clone();
        ui.on_add_app_clicked(move || {
            let weak = weak.clone();
            let cfg_clone = cfg_clone.clone();
            let hwnd = *hwnd_clone.lock().unwrap();
            discovery::show_native_add_app_dialog(hwnd, None, move |rec| {
                let added = {
                    let mut cfg = cfg_clone.lock().unwrap();
                    cfg.add_app(rec.clone())
                };
                if added {
                    log!("add_app: added '{}' ({})", rec.name, rec.target);
                    let weak = weak.clone();
                    let cfg_clone = cfg_clone.clone();
                    let _ = slint::invoke_from_event_loop(move || {
                        let Some(ui) = weak.upgrade() else { return };
                        let cfg = cfg_clone.lock().unwrap();
                        let mut cache = UiModelCache::default();
                        refresh_grid_model(&ui, &cfg, &mut cache);
                    });
                }
                added
            });
        });
    }

    // 5. Add App to Group OR Create New Group
    {
        let weak = ui.as_weak();
        let cfg_clone = config_arc.clone();
        let cache_clone = ui_cache.clone();
        let hwnd_clone = hwnd_cell.clone();
        ui.on_add_app_to_group_clicked(move |target_gid| {
            let gid_str = target_gid.to_string();
            let weak = weak.clone();
            let cfg_clone = cfg_clone.clone();
            let hwnd = *hwnd_clone.lock().unwrap();

            if gid_str.is_empty() {
                // "New Group" button from top bar
                let Some(ui) = weak.upgrade() else { return };
                let mut cfg = cfg_clone.lock().unwrap();
                let count = cfg.groups.len() + 1;
                let name = format!("Folder {count}");
                let new_gid = cfg.create_group(&name);
                log!("create_group: created '{name}' (id={new_gid})");
                let mut cache = cache_clone.borrow_mut();
                cache.invalidate_workspace(&cfg.active_workspace_id);
                refresh_grid_model(&ui, &cfg, &mut cache);
            } else {
                // "Add App" button inside an open group modal
                discovery::show_native_add_app_dialog(hwnd, Some(gid_str.clone()), move |rec| {
                    let added = {
                        let mut cfg = cfg_clone.lock().unwrap();
                        cfg.add_app(rec.clone())
                    };
                    if added {
                        log!("add_to_group: added '{}' to group {gid_str}", rec.name);
                        let weak = weak.clone();
                        let cfg_clone = cfg_clone.clone();
                        let gid_clone = gid_str.clone();
                        let _ = slint::invoke_from_event_loop(move || {
                            let Some(ui) = weak.upgrade() else { return };
                            let cfg = cfg_clone.lock().unwrap();
                            let mut cache = UiModelCache::default();
                            refresh_grid_model(&ui, &cfg, &mut cache);
                            if let Some(group) = cfg.groups.iter().find(|g| g.id == gid_clone) {
                                refresh_group_modal(&ui, &cfg, group, &mut cache);
                            }
                        });
                    }
                    added
                });
            }
        });
    }

    // 6. Remove Item (App or Group from Home Screen)
    {
        let weak = ui.as_weak();
        let cfg_clone = config_arc.clone();
        let cache_clone = ui_cache.clone();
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
            let mut cache = cache_clone.borrow_mut();
            cache.invalidate_workspace(&cfg.active_workspace_id);
            refresh_grid_model(&ui, &cfg, &mut cache);
        });
    }

    // 7. Remove App from Group (moves app back to main home screen)
    {
        let weak = ui.as_weak();
        let cfg_clone = config_arc.clone();
        let cache_clone = ui_cache.clone();
        ui.on_remove_app_from_group(move |app_id| {
            let Some(ui) = weak.upgrade() else { return };
            let aid = app_id.to_string();
            let mut cfg = cfg_clone.lock().unwrap();
            let gid = ui.get_modal_group_id().to_string();
            cfg.move_app_to_group(&aid, None);
            let mut cache = cache_clone.borrow_mut();
            cache.invalidate_workspace(&cfg.active_workspace_id);
            refresh_grid_model(&ui, &cfg, &mut cache);
            if let Some(group) = cfg.groups.iter().find(|g| g.id == gid) {
                refresh_group_modal(&ui, &cfg, group, &mut cache);
            }
        });
    }

    // 8. Delete Active Group (from inside modal)
    {
        let weak = ui.as_weak();
        let cfg_clone = config_arc.clone();
        let cache_clone = ui_cache.clone();
        ui.on_delete_active_group(move || {
            let Some(ui) = weak.upgrade() else { return };
            let gid = ui.get_modal_group_id().to_string();
            let mut cfg = cfg_clone.lock().unwrap();
            cfg.delete_group(&gid);
            ui.set_modal_open(false);
            let mut cache = cache_clone.borrow_mut();
            cache.invalidate_workspace(&cfg.active_workspace_id);
            refresh_grid_model(&ui, &cfg, &mut cache);
        });
    }

    // 9. Rename Active Group
    {
        let weak = ui.as_weak();
        let cfg_clone = config_arc.clone();
        let cache_clone = ui_cache.clone();
        ui.on_rename_active_group(move |new_name| {
            let Some(ui) = weak.upgrade() else { return };
            let gid = ui.get_modal_group_id().to_string();
            let name_str = new_name.to_string();
            let mut cfg = cfg_clone.lock().unwrap();
            if cfg.rename_group(&gid, &name_str) {
                ui.set_modal_group_name(name_str.trim().into());
                let mut cache = cache_clone.borrow_mut();
                cache.invalidate_workspace(&cfg.active_workspace_id);
                refresh_grid_model(&ui, &cfg, &mut cache);
            }
        });
    }

    // 10. Drag-and-Drop: Reorder Items on Main Grid
    {
        let weak = ui.as_weak();
        let cfg_clone = config_arc.clone();
        let cache_clone = ui_cache.clone();
        ui.on_reorder_items(move |from_idx, to_idx| {
            let Some(ui) = weak.upgrade() else { return };
            let mut cfg = cfg_clone.lock().unwrap();
            if cfg.reorder_items(from_idx as usize, to_idx as usize) {
                log!("drag_reorder: moved item from {} to {}", from_idx, to_idx);
                let mut cache = cache_clone.borrow_mut();
                cache.invalidate_workspace(&cfg.active_workspace_id);
                refresh_grid_model(&ui, &cfg, &mut cache);
            }
        });
    }

    // 11. Drag-and-Drop: Move App into Existing Group
    {
        let weak = ui.as_weak();
        let cfg_clone = config_arc.clone();
        let cache_clone = ui_cache.clone();
        ui.on_drop_app_on_group(move |app_id, group_id| {
            let Some(ui) = weak.upgrade() else { return };
            let mut cfg = cfg_clone.lock().unwrap();
            let aid = app_id.to_string();
            let gid = group_id.to_string();
            log!("drag_group: moving app {aid} into existing group {gid}");
            cfg.move_app_to_group(&aid, Some(gid));
            let mut cache = cache_clone.borrow_mut();
            cache.invalidate_workspace(&cfg.active_workspace_id);
            refresh_grid_model(&ui, &cfg, &mut cache);
        });
    }

    // 12. Drag-and-Drop: Drop App on App to Create New Group
    {
        let weak = ui.as_weak();
        let cfg_clone = config_arc.clone();
        let cache_clone = ui_cache.clone();
        ui.on_drop_app_on_app(move |app1_id, app2_id| {
            let Some(ui) = weak.upgrade() else { return };
            let mut cfg = cfg_clone.lock().unwrap();
            let a1 = app1_id.to_string();
            let a2 = app2_id.to_string();
            if let Some(gid) = cfg.group_two_apps(&a1, &a2) {
                log!("drag_group: created new group {gid} from apps {a1} and {a2}");
                let mut cache = cache_clone.borrow_mut();
                cache.invalidate_workspace(&cfg.active_workspace_id);
                refresh_grid_model(&ui, &cfg, &mut cache);
            }
        });
    }

    // 13. Drag-and-Drop: Extract App from Group to Home Screen Grid
    {
        let weak = ui.as_weak();
        let cfg_clone = config_arc.clone();
        let cache_clone = ui_cache.clone();
        ui.on_extract_app_from_group(move |app_id, target_slot| {
            let Some(ui) = weak.upgrade() else { return };
            let mut cfg = cfg_clone.lock().unwrap();
            let aid = app_id.to_string();
            let slot = target_slot.max(0) as usize;
            log!("drag_extract: extracting app {aid} from group to home grid slot {slot}");
            if cfg.extract_app_from_group_to_index(&aid, slot) {
                let mut cache = cache_clone.borrow_mut();
                cache.invalidate_workspace(&cfg.active_workspace_id);
                refresh_grid_model(&ui, &cfg, &mut cache);
                let gid = ui.get_modal_group_id().to_string();
                if let Some(group) = cfg.groups.iter().find(|g| g.id == gid) {
                    refresh_group_modal(&ui, &cfg, group, &mut cache);
                }
            }
        });
    }

    // 14. Drag-and-Drop: Reorder Apps within Group
    {
        let weak = ui.as_weak();
        let cfg_clone = config_arc.clone();
        let cache_clone = ui_cache.clone();
        ui.on_reorder_apps_in_group(move |group_id, from_idx, to_idx| {
            let Some(ui) = weak.upgrade() else { return };
            let mut cfg = cfg_clone.lock().unwrap();
            let gid = group_id.to_string();
            if cfg.reorder_apps_in_group(&gid, from_idx as usize, to_idx as usize) {
                log!("reorder_group_apps: group {gid} from {from_idx} to {to_idx}");
                let mut cache = cache_clone.borrow_mut();
                cache.invalidate_workspace(&cfg.active_workspace_id);
                refresh_grid_model(&ui, &cfg, &mut cache);
                if let Some(group) = cfg.groups.iter().find(|g| g.id == gid) {
                    refresh_group_modal(&ui, &cfg, group, &mut cache);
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
            if let Some(app) = cfg.find_app(&aid) {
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

    // 18. Workspaces: Create New Workspace (with debounce against accidental double-clicks)
    {
        let weak = ui.as_weak();
        let cfg_clone = config_arc.clone();
        let cache_clone = ui_cache.clone();
        ui.on_create_workspace(move || {
            let Some(ui) = weak.upgrade() else { return };
            let mut cache = cache_clone.borrow_mut();
            let now = Instant::now();
            if let Some(last) = cache.last_workspace_create {
                if now.duration_since(last) < Duration::from_millis(250) {
                    log!("workspace: ignored rapid duplicate create-workspace click");
                    return;
                }
            }
            cache.last_workspace_create = Some(now);

            let mut cfg = cfg_clone.lock().unwrap();
            let new_id = cfg.create_workspace(None);
            log!("workspace: created new workspace '{new_id}' (total={})", cfg.workspaces.len());
            ui.set_modal_open(false);
            ui.set_modal_renaming(false);
            refresh_grid_model(&ui, &cfg, &mut cache);
        });
    }

    // 19. Workspaces: Switch Active Workspace by Index
    {
        let weak = ui.as_weak();
        let cfg_clone = config_arc.clone();
        let cache_clone = ui_cache.clone();
        ui.on_switch_workspace(move |target_idx| {
            let Some(ui) = weak.upgrade() else { return };
            if target_idx < 0 {
                return;
            }
            let mut cfg = cfg_clone.lock().unwrap();
            if cfg.switch_workspace_by_index(target_idx as usize) {
                log!("workspace: switched to index {target_idx} ('{}')", cfg.active_workspace_id);
                ui.set_modal_open(false);
                ui.set_modal_renaming(false);
                let mut cache = cache_clone.borrow_mut();
                refresh_grid_model(&ui, &cfg, &mut cache);
            }
        });
    }

    // 20. Workspaces: Rename Workspace
    {
        let weak = ui.as_weak();
        let cfg_clone = config_arc.clone();
        let cache_clone = ui_cache.clone();
        ui.on_rename_workspace(move |ws_id, new_name| {
            let Some(ui) = weak.upgrade() else { return };
            let id_str = ws_id.to_string();
            let name_str = new_name.to_string();
            let mut cfg = cfg_clone.lock().unwrap();
            if cfg.rename_workspace(&id_str, &name_str) {
                log!("workspace: renamed '{id_str}' to '{}'", name_str.trim());
                let mut cache = cache_clone.borrow_mut();
                refresh_grid_model(&ui, &cfg, &mut cache);
            }
        });
    }

    // 21. Workspaces: Delete Workspace
    {
        let weak = ui.as_weak();
        let cfg_clone = config_arc.clone();
        let cache_clone = ui_cache.clone();
        ui.on_delete_workspace(move |ws_id| {
            let Some(ui) = weak.upgrade() else { return };
            let id_str = ws_id.to_string();
            let mut cfg = cfg_clone.lock().unwrap();
            if cfg.delete_workspace(&id_str) {
                log!("workspace: deleted '{id_str}', active is now '{}'", cfg.active_workspace_id);
                ui.set_modal_open(false);
                ui.set_modal_renaming(false);
                let mut cache = cache_clone.borrow_mut();
                cache.invalidate_workspace(&id_str);
                refresh_grid_model(&ui, &cfg, &mut cache);
            }
        });
    }

    // 22. Workspaces: Move Application Across Workspaces via Drag-and-Drop
    {
        let weak = ui.as_weak();
        let cfg_clone = config_arc.clone();
        let cache_clone = ui_cache.clone();
        ui.on_move_app_to_workspace(move |app_id, target_ws_idx, target_slot| {
            let Some(ui) = weak.upgrade() else { return };
            if target_ws_idx < 0 {
                return;
            }
            let aid = app_id.to_string();
            let dest_idx = target_ws_idx as usize;
            let slot = target_slot.max(0) as usize;
            let mut cfg = cfg_clone.lock().unwrap();
            let prev_ws_id = cfg.active_workspace_id.clone();
            if cfg.move_app_to_workspace(&aid, dest_idx, slot) {
                let new_ws_id = cfg.active_workspace_id.clone();
                log!("workspace: moved app '{aid}' from '{prev_ws_id}' to '{new_ws_id}' at slot {slot}");
                let mut cache = cache_clone.borrow_mut();
                cache.invalidate_workspace(&prev_ws_id);
                cache.invalidate_workspace(&new_ws_id);
                refresh_grid_model(&ui, &cfg, &mut cache);
            }
        });
    }

    // =================================================================
    // 23. Widget System Callbacks & Lightweight Lifecycle Timer
    // =================================================================

    // Add Widget
    {
        let weak = ui.as_weak();
        let cfg_clone = config_arc.clone();
        let cache_clone = ui_cache.clone();
        ui.on_add_widget(move |wtype_str, screen_w, screen_h| {
            let Some(ui) = weak.upgrade() else { return };
            let Some(wtype) = WidgetType::from_str(&wtype_str) else { return };
            let mut cfg = cfg_clone.lock().unwrap();
            let wid = cfg.add_widget(wtype, screen_w, screen_h);
            log!("widget: added {:?} ('{wid}') to workspace '{}'", wtype, cfg.active_workspace_id);
            let mut cache = cache_clone.borrow_mut();
            refresh_grid_model(&ui, &cfg, &mut cache);
        });
    }

    // Remove Widget
    {
        let weak = ui.as_weak();
        let cfg_clone = config_arc.clone();
        let cache_clone = ui_cache.clone();
        ui.on_remove_widget(move |widget_id| {
            let Some(ui) = weak.upgrade() else { return };
            let wid = widget_id.to_string();
            let mut cfg = cfg_clone.lock().unwrap();
            if cfg.remove_widget(&wid) {
                log!("widget: removed '{wid}' from workspace '{}'", cfg.active_workspace_id);
                let mut cache = cache_clone.borrow_mut();
                cache.slideshow_last_step.remove(&wid);
                refresh_grid_model(&ui, &cfg, &mut cache);
            }
        });
    }

    // Move Widget (Unified Grid Cell Coordinates)
    {
        let weak = ui.as_weak();
        let cfg_clone = config_arc.clone();
        let cache_clone = ui_cache.clone();
        ui.on_move_widget(move |widget_id, grid_col, grid_row, columns, screen_w| {
            let Some(ui) = weak.upgrade() else { return };
            let wid = widget_id.to_string();
            let mut cfg = cfg_clone.lock().unwrap();
            if cfg.move_widget_grid(&wid, grid_col, grid_row, columns, screen_w) {
                let mut cache = cache_clone.borrow_mut();
                refresh_grid_model(&ui, &cfg, &mut cache);
            }
        });
    }

    // Resize Widget (Unified Grid Cell Spans)
    {
        let weak = ui.as_weak();
        let cfg_clone = config_arc.clone();
        let cache_clone = ui_cache.clone();
        ui.on_resize_widget(move |widget_id, col_span, row_span, columns, screen_w| {
            let Some(ui) = weak.upgrade() else { return };
            let wid = widget_id.to_string();
            let mut cfg = cfg_clone.lock().unwrap();
            if cfg.resize_widget_grid(&wid, col_span, row_span, columns, screen_w) {
                let mut cache = cache_clone.borrow_mut();
                refresh_grid_model(&ui, &cfg, &mut cache);
            }
        });
    }

    // Move Widget Across Workspaces (Unified Grid Cell Coordinates)
    {
        let weak = ui.as_weak();
        let cfg_clone = config_arc.clone();
        let cache_clone = ui_cache.clone();
        ui.on_move_widget_to_workspace(move |widget_id, target_ws_idx, grid_col, grid_row, columns, screen_w| {
            let Some(ui) = weak.upgrade() else { return };
            if target_ws_idx < 0 {
                return;
            }
            let wid = widget_id.to_string();
            let mut cfg = cfg_clone.lock().unwrap();
            if cfg.move_widget_to_workspace_grid(&wid, target_ws_idx as usize, grid_col, grid_row, columns, screen_w) {
                log!("widget: moved '{wid}' to workspace index {target_ws_idx}");
                let mut cache = cache_clone.borrow_mut();
                refresh_grid_model(&ui, &cfg, &mut cache);
            }
        });
    }

    // Resolve Live Widget Placement Preview (Snapped Non-Overlapping Grid Cells)
    {
        let cfg_clone = config_arc.clone();
        ui.on_resolve_widget_preview(
            move |widget_id, ws_delta, preview_x, preview_y, preview_w, preview_h, columns, screen_w| {
                let cfg = cfg_clone.lock().unwrap();
                let cols = columns.clamp(4, 8);
                let active_idx = cfg.active_workspace_index() as i32;
                let target_idx = (active_idx + ws_delta).clamp(0, (cfg.workspaces.len() as i32 - 1).max(0)) as usize;

                let wtype = cfg
                    .workspaces
                    .iter()
                    .flat_map(|ws| ws.widgets.iter())
                    .find(|w| w.id == widget_id.as_str())
                    .map(|w| w.widget_type)
                    .unwrap_or(WidgetType::Clock);

                let (col_span, row_span) = pixel_size_to_grid_span(wtype, preview_w, preview_h, cols);
                let (desired_col, desired_row) = pixel_pos_to_grid_cell(preview_x, preview_y, screen_w, cols);

                let exclude = if ws_delta == 0 {
                    Some(widget_id.as_str())
                } else {
                    None
                };
                if let Some(target_ws) = cfg.workspaces.get(target_idx) {
                    let (res_col, res_row) = resolve_widget_grid_placement(
                        &target_ws.widgets,
                        desired_col,
                        desired_row,
                        col_span,
                        row_span,
                        cols,
                        exclude,
                    );
                    WidgetPlacementPreview {
                        grid_col: res_col,
                        grid_row: res_row,
                        col_span,
                        row_span,
                    }
                } else {
                    WidgetPlacementPreview {
                        grid_col: desired_col.clamp(0, (cols - col_span).max(0)),
                        grid_row: desired_row.max(0),
                        col_span,
                        row_span,
                    }
                }
            },
        );
    }

    // Resolve Live Application Drag Preview on Unified Grid (Supports widgets as insertion targets)
    {
        let cfg_clone = config_arc.clone();
        ui.on_resolve_app_drag_preview(move |cur_x, cur_y, src_idx, ws_delta, columns, screen_w| {
            let cfg = cfg_clone.lock().unwrap();
            let cols = columns.clamp(4, 8);
            let grid_left = compute_grid_left(screen_w, cols);
            let pitch_x = GRID_CELL_WIDTH + GRID_H_GAP;
            let pitch_y = GRID_CELL_HEIGHT + GRID_V_GAP;

            let active_idx = cfg.active_workspace_index();
            let target_idx_i32 = active_idx as i32 + ws_delta;
            if target_idx_i32 < 0 || target_idx_i32 >= cfg.workspaces.len() as i32 {
                return AppDragPreview {
                    valid: false,
                    drag_onto_item: false,
                    drag_target_index: -1,
                    drop_slot: -1,
                    drop_indicator_visible: false,
                    drop_indicator_x: 0.0,
                    drop_indicator_y: 0.0,
                    drop_indicator_h: 60.0,
                };
            }
            let target_ws = &cfg.workspaces[target_idx_i32 as usize];
            let line_h = 60;

            // Check if cursor is over or near any visible widget in the target workspace
            for w in target_ws.widgets.iter().filter(|w| w.visible) {
                let w_x = grid_left + w.grid_col * pitch_x;
                let w_y = GRID_TOP_MARGIN + w.grid_row * pitch_y;
                let w_w = w.col_span * GRID_CELL_WIDTH + (w.col_span - 1) * GRID_H_GAP;
                let w_h = w.row_span * GRID_CELL_HEIGHT + (w.row_span - 1) * GRID_V_GAP;

                if cur_x >= w_x - 12 && cur_x <= w_x + w_w + 12 && cur_y >= w_y && cur_y <= w_y + w_h {
                    // Hovering over widget area: allow inserting before or after this widget
                    let w_tag = format!("widget:{}", w.id);
                    let widget_grid_idx = target_ws.grid_order.iter().position(|t| t == &w_tag);
                    let is_left_half = cur_x < (w_x + w_w / 2);

                    let target_app_slot = if let Some(g_idx) = widget_grid_idx {
                        let before_count = target_ws.grid_order[..g_idx]
                            .iter()
                            .filter(|t| t.starts_with("app:") || t.starts_with("group:"))
                            .count();
                        if is_left_half {
                            before_count as i32
                        } else {
                            (before_count as i32 + 1).min(target_ws.order.len() as i32)
                        }
                    } else {
                        target_ws.order.len() as i32
                    };

                    let ind_x = if is_left_half {
                        if w.grid_col == 0 {
                            w_x - 6
                        } else {
                            w_x - (GRID_H_GAP / 2) - 2
                        }
                    } else {
                        if w.grid_col + w.col_span >= cols {
                            w_x + w_w + 2
                        } else {
                            w_x + w_w + (GRID_H_GAP / 2) - 2
                        }
                    };
                    let ind_y = w_y + (GRID_ICON_SIZE - line_h) / 2 - 4;

                    return AppDragPreview {
                        valid: true,
                        drag_onto_item: false,
                        drag_target_index: -1,
                        drop_slot: target_app_slot,
                        drop_indicator_visible: true,
                        drop_indicator_x: ind_x as f32,
                        drop_indicator_y: ind_y as f32,
                        drop_indicator_h: line_h as f32,
                    };
                }
            }

            let raw_col = ((cur_x - grid_left + pitch_x / 2).div_euclid(pitch_x)).clamp(0, cols - 1);
            let raw_row = ((cur_y - GRID_TOP_MARGIN + pitch_y / 2).div_euclid(pitch_y)).max(0);

            let target_len = target_ws.order.len();

            if target_len == 0 {
                // Destination workspace has no app items yet: place indicator at the first unoccupied cell
                let first_pos = target_ws.compute_app_grid_positions(cols);
                let (col, row) = first_pos.first().copied().unwrap_or((0, 0));
                let cell_x = grid_left + col * pitch_x;
                let cell_y = GRID_TOP_MARGIN + row * pitch_y;
                let ind_x = if col == 0 {
                    cell_x - 6
                } else {
                    cell_x - (GRID_H_GAP / 2) - 2
                };
                let ind_y = cell_y + (GRID_ICON_SIZE - line_h) / 2 - 4;
                return AppDragPreview {
                    valid: true,
                    drag_onto_item: false,
                    drag_target_index: -1,
                    drop_slot: 0,
                    drop_indicator_visible: true,
                    drop_indicator_x: ind_x as f32,
                    drop_indicator_y: ind_y as f32,
                    drop_indicator_h: line_h as f32,
                };
            }

            let app_positions = target_ws.compute_app_grid_positions(cols);

            // Find the app item at (raw_col, raw_row), or the nearest app item in reading order
            let mut cell_idx = target_len - 1;
            for (idx, &(c, r)) in app_positions.iter().enumerate() {
                if (r, c) >= (raw_row, raw_col) {
                    cell_idx = idx;
                    break;
                }
            }

            let (col, row) = app_positions[cell_idx];
            let cell_x = grid_left + col * pitch_x;
            let cell_y = GRID_TOP_MARGIN + row * pitch_y;
            let cell_center_x = cell_x + GRID_CELL_WIDTH / 2;
            let cell_center_y = cell_y + GRID_ICON_SIZE / 2;
            let dist_x = (cur_x - cell_center_x).abs();
            let dist_y = (cur_y - cell_center_y).abs();

            // Check grouping candidate (only when dragging on active workspace)
            let src_is_group = if ws_delta == 0 && src_idx >= 0 && (src_idx as usize) < target_ws.order.len() {
                target_ws.order[src_idx as usize].starts_with("group:")
            } else {
                false
            };

            if ws_delta == 0
                && src_idx >= 0
                && cell_idx != src_idx as usize
                && (col, row) == (raw_col, raw_row)
                && dist_x < 34
                && dist_y < 34
                && !src_is_group
            {
                return AppDragPreview {
                    valid: true,
                    drag_onto_item: true,
                    drag_target_index: cell_idx as i32,
                    drop_slot: cell_idx as i32,
                    drop_indicator_visible: false,
                    drop_indicator_x: 0.0,
                    drop_indicator_y: 0.0,
                    drop_indicator_h: line_h as f32,
                };
            }

            let (drop_slot, ind_x) = if cur_x < cell_center_x {
                let x = if col == 0 {
                    cell_x - 6
                } else {
                    cell_x - (GRID_H_GAP / 2) - 2
                };
                (cell_idx as i32, x)
            } else {
                let x = if col == cols - 1 {
                    cell_x + GRID_CELL_WIDTH + 2
                } else {
                    cell_x + GRID_CELL_WIDTH + (GRID_H_GAP / 2) - 2
                };
                ((cell_idx + 1) as i32, x)
            };
            let ind_y = cell_y + (GRID_ICON_SIZE - line_h) / 2 - 4;

            AppDragPreview {
                valid: true,
                drag_onto_item: false,
                drag_target_index: cell_idx as i32,
                drop_slot,
                drop_indicator_visible: true,
                drop_indicator_x: ind_x as f32,
                drop_indicator_y: ind_y as f32,
                drop_indicator_h: line_h as f32,
            }
        });
    }

    // Recalculate grid placement when available columns change due to window/DPI changes
    {
        let weak = ui.as_weak();
        let cfg_clone = config_arc.clone();
        let cache_clone = ui_cache.clone();
        ui.on_notify_grid_columns_changed(move |columns, screen_w| {
            let Some(ui) = weak.upgrade() else { return };
            let mut cfg = cfg_clone.lock().unwrap();
            cfg.recalculate_grid_for_columns(columns, screen_w);
            let mut cache = cache_clone.borrow_mut();
            refresh_grid_model(&ui, &cfg, &mut cache);
        });
    }

    // Clock & Date Widget Callbacks
    {
        let weak = ui.as_weak();
        let cfg_clone = config_arc.clone();
        let cache_clone = ui_cache.clone();
        ui.on_widget_clock_toggle_24h(move |wid| {
            let Some(ui) = weak.upgrade() else { return };
            let mut cfg = cfg_clone.lock().unwrap();
            if cfg.toggle_clock_24h(&wid) {
                let mut cache = cache_clone.borrow_mut();
                refresh_widgets_model(&ui, &cfg, &mut cache);
            }
        });
    }
    {
        let weak = ui.as_weak();
        let cfg_clone = config_arc.clone();
        let cache_clone = ui_cache.clone();
        ui.on_widget_clock_toggle_seconds(move |wid| {
            let Some(ui) = weak.upgrade() else { return };
            let mut cfg = cfg_clone.lock().unwrap();
            if cfg.toggle_clock_seconds(&wid) {
                let mut cache = cache_clone.borrow_mut();
                refresh_widgets_model(&ui, &cfg, &mut cache);
            }
        });
    }
    {
        let weak = ui.as_weak();
        let cfg_clone = config_arc.clone();
        let cache_clone = ui_cache.clone();
        ui.on_widget_clock_toggle_weekday(move |wid| {
            let Some(ui) = weak.upgrade() else { return };
            let mut cfg = cfg_clone.lock().unwrap();
            if cfg.toggle_clock_weekday(&wid) {
                let mut cache = cache_clone.borrow_mut();
                refresh_widgets_model(&ui, &cfg, &mut cache);
            }
        });
    }
    {
        let weak = ui.as_weak();
        let cfg_clone = config_arc.clone();
        let cache_clone = ui_cache.clone();
        ui.on_widget_clock_cycle_date_format(move |wid| {
            let Some(ui) = weak.upgrade() else { return };
            let mut cfg = cfg_clone.lock().unwrap();
            if cfg.cycle_clock_date_format(&wid) {
                let mut cache = cache_clone.borrow_mut();
                refresh_widgets_model(&ui, &cfg, &mut cache);
            }
        });
    }

    // Image Widget Callbacks
    {
        let weak = ui.as_weak();
        let cfg_clone = config_arc.clone();
        let cache_clone = ui_cache.clone();
        ui.on_widget_image_pick(move |wid, append| {
            let Some(ui) = weak.upgrade() else { return };
            let wid_str = wid.to_string();
            let picked = pick_image_files();
            if picked.is_empty() {
                return;
            }
            let path_strings: Vec<String> = picked
                .into_iter()
                .map(|p| p.to_string_lossy().to_string())
                .collect();
            let mut cfg = cfg_clone.lock().unwrap();
            if cfg.set_widget_images(&wid_str, path_strings, append) {
                let mut cache = cache_clone.borrow_mut();
                cache.slideshow_last_step.insert(wid_str, Instant::now());
                refresh_widgets_model(&ui, &cfg, &mut cache);
            }
        });
    }
    {
        let weak = ui.as_weak();
        let cfg_clone = config_arc.clone();
        let cache_clone = ui_cache.clone();
        ui.on_widget_image_remove_current(move |wid| {
            let Some(ui) = weak.upgrade() else { return };
            let mut cfg = cfg_clone.lock().unwrap();
            if cfg.remove_widget_current_image(&wid) {
                let mut cache = cache_clone.borrow_mut();
                refresh_widgets_model(&ui, &cfg, &mut cache);
            }
        });
    }
    {
        let weak = ui.as_weak();
        let cfg_clone = config_arc.clone();
        let cache_clone = ui_cache.clone();
        ui.on_widget_image_step(move |wid, delta| {
            let Some(ui) = weak.upgrade() else { return };
            let wid_str = wid.to_string();
            let mut cfg = cfg_clone.lock().unwrap();
            if cfg.step_widget_image(&wid_str, delta) {
                let mut cache = cache_clone.borrow_mut();
                cache.slideshow_last_step.insert(wid_str, Instant::now());
                refresh_widgets_model(&ui, &cfg, &mut cache);
            }
        });
    }
    {
        let weak = ui.as_weak();
        let cfg_clone = config_arc.clone();
        let cache_clone = ui_cache.clone();
        ui.on_widget_image_set_mode(move |wid, mode| {
            let Some(ui) = weak.upgrade() else { return };
            let mut cfg = cfg_clone.lock().unwrap();
            if cfg.set_widget_image_display_mode(&wid, &mode) {
                let mut cache = cache_clone.borrow_mut();
                refresh_widgets_model(&ui, &cfg, &mut cache);
            }
        });
    }
    {
        let weak = ui.as_weak();
        let cfg_clone = config_arc.clone();
        let cache_clone = ui_cache.clone();
        ui.on_widget_image_toggle_slideshow(move |wid| {
            let Some(ui) = weak.upgrade() else { return };
            let wid_str = wid.to_string();
            let mut cfg = cfg_clone.lock().unwrap();
            if cfg.toggle_widget_slideshow(&wid_str) {
                let mut cache = cache_clone.borrow_mut();
                cache.slideshow_last_step.insert(wid_str, Instant::now());
                refresh_widgets_model(&ui, &cfg, &mut cache);
            }
        });
    }
    {
        let weak = ui.as_weak();
        let cfg_clone = config_arc.clone();
        let cache_clone = ui_cache.clone();
        ui.on_widget_image_cycle_interval(move |wid| {
            let Some(ui) = weak.upgrade() else { return };
            let mut cfg = cfg_clone.lock().unwrap();
            if cfg.cycle_widget_slideshow_interval(&wid) {
                let mut cache = cache_clone.borrow_mut();
                refresh_widgets_model(&ui, &cfg, &mut cache);
            }
        });
    }

    // Sticky Notes Widget Callbacks
    {
        let weak = ui.as_weak();
        let cfg_clone = config_arc.clone();
        let cache_clone = ui_cache.clone();
        ui.on_widget_sticky_add_note(move |wid| {
            let Some(ui) = weak.upgrade() else { return };
            let mut cfg = cfg_clone.lock().unwrap();
            if cfg.add_sticky_note(&wid).is_some() {
                let mut cache = cache_clone.borrow_mut();
                refresh_widgets_model(&ui, &cfg, &mut cache);
            }
        });
    }
    {
        let weak = ui.as_weak();
        let cfg_clone = config_arc.clone();
        let cache_clone = ui_cache.clone();
        ui.on_widget_sticky_delete_note(move |wid, idx| {
            let Some(ui) = weak.upgrade() else { return };
            if idx < 0 {
                return;
            }
            let mut cfg = cfg_clone.lock().unwrap();
            if cfg.delete_sticky_note(&wid, idx as usize) {
                let mut cache = cache_clone.borrow_mut();
                refresh_widgets_model(&ui, &cfg, &mut cache);
            }
        });
    }
    {
        let weak = ui.as_weak();
        let cfg_clone = config_arc.clone();
        let cache_clone = ui_cache.clone();
        ui.on_widget_sticky_select_note(move |wid, idx| {
            let Some(ui) = weak.upgrade() else { return };
            if idx < 0 {
                return;
            }
            let mut cfg = cfg_clone.lock().unwrap();
            if cfg.select_sticky_note(&wid, idx as usize) {
                let mut cache = cache_clone.borrow_mut();
                refresh_widgets_model(&ui, &cfg, &mut cache);
            }
        });
    }
    {
        let cfg_clone = config_arc.clone();
        let cache_clone = ui_cache.clone();
        ui.on_widget_sticky_update_note(move |wid, title, content, save_now| {
            let mut cfg = cfg_clone.lock().unwrap();
            if cfg.update_sticky_note_content(&wid, &title, &content, save_now) {
                let mut cache = cache_clone.borrow_mut();
                if !save_now {
                    cache.dirty_autosave = true;
                    cache.last_autosave_edit = Some(Instant::now());
                } else {
                    cache.dirty_autosave = false;
                }
            }
        });
    }
    {
        let weak = ui.as_weak();
        let cfg_clone = config_arc.clone();
        let cache_clone = ui_cache.clone();
        ui.on_widget_sticky_set_color(move |wid, color| {
            let Some(ui) = weak.upgrade() else { return };
            let mut cfg = cfg_clone.lock().unwrap();
            if cfg.set_sticky_note_color(&wid, &color) {
                let mut cache = cache_clone.borrow_mut();
                refresh_widgets_model(&ui, &cfg, &mut cache);
            }
        });
    }
    {
        let weak = ui.as_weak();
        let cfg_clone = config_arc.clone();
        let cache_clone = ui_cache.clone();
        ui.on_widget_sticky_set_format_mode(move |wid, mode| {
            let Some(ui) = weak.upgrade() else { return };
            let mut cfg = cfg_clone.lock().unwrap();
            if cfg.set_sticky_note_format_mode(&wid, &mode) {
                let mut cache = cache_clone.borrow_mut();
                refresh_widgets_model(&ui, &cfg, &mut cache);
            }
        });
    }
    {
        let weak = ui.as_weak();
        let cfg_clone = config_arc.clone();
        let cache_clone = ui_cache.clone();
        ui.on_widget_sticky_add_check(move |wid, text| {
            let Some(ui) = weak.upgrade() else { return };
            let mut cfg = cfg_clone.lock().unwrap();
            if cfg.add_sticky_checklist_item(&wid, &text) {
                let mut cache = cache_clone.borrow_mut();
                refresh_widgets_model(&ui, &cfg, &mut cache);
            }
        });
    }
    {
        let weak = ui.as_weak();
        let cfg_clone = config_arc.clone();
        let cache_clone = ui_cache.clone();
        ui.on_widget_sticky_toggle_check(move |wid, cid| {
            let Some(ui) = weak.upgrade() else { return };
            let mut cfg = cfg_clone.lock().unwrap();
            if cfg.toggle_sticky_checklist_item(&wid, &cid) {
                let mut cache = cache_clone.borrow_mut();
                refresh_widgets_model(&ui, &cfg, &mut cache);
            }
        });
    }
    {
        let weak = ui.as_weak();
        let cfg_clone = config_arc.clone();
        let cache_clone = ui_cache.clone();
        ui.on_widget_sticky_delete_check(move |wid, cid| {
            let Some(ui) = weak.upgrade() else { return };
            let mut cfg = cfg_clone.lock().unwrap();
            if cfg.delete_sticky_checklist_item(&wid, &cid) {
                let mut cache = cache_clone.borrow_mut();
                refresh_widgets_model(&ui, &cfg, &mut cache);
            }
        });
    }

    // To-do List Widget Callbacks
    {
        let weak = ui.as_weak();
        let cfg_clone = config_arc.clone();
        let cache_clone = ui_cache.clone();
        ui.on_widget_todo_add_task(move |wid, title, prio, due| {
            let Some(ui) = weak.upgrade() else { return };
            let mut cfg = cfg_clone.lock().unwrap();
            if cfg.add_todo_task(&wid, &title, &prio, &due).is_some() {
                let mut cache = cache_clone.borrow_mut();
                refresh_widgets_model(&ui, &cfg, &mut cache);
            }
        });
    }
    {
        let weak = ui.as_weak();
        let cfg_clone = config_arc.clone();
        let cache_clone = ui_cache.clone();
        ui.on_widget_todo_toggle_task(move |wid, tid| {
            let Some(ui) = weak.upgrade() else { return };
            let mut cfg = cfg_clone.lock().unwrap();
            if cfg.toggle_todo_task(&wid, &tid) {
                let mut cache = cache_clone.borrow_mut();
                refresh_widgets_model(&ui, &cfg, &mut cache);
            }
        });
    }
    {
        let weak = ui.as_weak();
        let cfg_clone = config_arc.clone();
        let cache_clone = ui_cache.clone();
        ui.on_widget_todo_edit_task(move |wid, tid, new_title| {
            let Some(ui) = weak.upgrade() else { return };
            let mut cfg = cfg_clone.lock().unwrap();
            if cfg.edit_todo_task(&wid, &tid, &new_title) {
                let mut cache = cache_clone.borrow_mut();
                refresh_widgets_model(&ui, &cfg, &mut cache);
            }
        });
    }
    {
        let weak = ui.as_weak();
        let cfg_clone = config_arc.clone();
        let cache_clone = ui_cache.clone();
        ui.on_widget_todo_delete_task(move |wid, tid| {
            let Some(ui) = weak.upgrade() else { return };
            let mut cfg = cfg_clone.lock().unwrap();
            if cfg.delete_todo_task(&wid, &tid) {
                let mut cache = cache_clone.borrow_mut();
                refresh_widgets_model(&ui, &cfg, &mut cache);
            }
        });
    }
    {
        let weak = ui.as_weak();
        let cfg_clone = config_arc.clone();
        let cache_clone = ui_cache.clone();
        ui.on_widget_todo_reorder_task(move |wid, tid, dir| {
            let Some(ui) = weak.upgrade() else { return };
            let mut cfg = cfg_clone.lock().unwrap();
            if cfg.reorder_todo_task(&wid, &tid, dir) {
                let mut cache = cache_clone.borrow_mut();
                refresh_widgets_model(&ui, &cfg, &mut cache);
            }
        });
    }
    {
        let weak = ui.as_weak();
        let cfg_clone = config_arc.clone();
        let cache_clone = ui_cache.clone();
        ui.on_widget_todo_cycle_priority(move |wid, tid| {
            let Some(ui) = weak.upgrade() else { return };
            let mut cfg = cfg_clone.lock().unwrap();
            if cfg.cycle_todo_task_priority(&wid, &tid) {
                let mut cache = cache_clone.borrow_mut();
                refresh_widgets_model(&ui, &cfg, &mut cache);
            }
        });
    }
    {
        let weak = ui.as_weak();
        let cfg_clone = config_arc.clone();
        let cache_clone = ui_cache.clone();
        ui.on_widget_todo_cycle_due_date(move |wid, tid| {
            let Some(ui) = weak.upgrade() else { return };
            let mut cfg = cfg_clone.lock().unwrap();
            if cfg.cycle_todo_task_due_date(&wid, &tid) {
                let mut cache = cache_clone.borrow_mut();
                refresh_widgets_model(&ui, &cfg, &mut cache);
            }
        });
    }
    {
        let weak = ui.as_weak();
        let cfg_clone = config_arc.clone();
        let cache_clone = ui_cache.clone();
        ui.on_widget_todo_clear_completed(move |wid| {
            let Some(ui) = weak.upgrade() else { return };
            let mut cfg = cfg_clone.lock().unwrap();
            if cfg.clear_completed_todo_tasks(&wid) {
                let mut cache = cache_clone.borrow_mut();
                refresh_widgets_model(&ui, &cfg, &mut cache);
            }
        });
    }

    // Lightweight 1-second Widget Lifecycle Timer:
    // - Flushes debounced Sticky Notes edits after 600ms of typing inactivity.
    // - Advances active workspace Image slideshows when enabled.
    // - Updates active workspace Clock widgets ONLY when displayed time/date string changes.
    let _widget_timer = {
        let timer = Timer::default();
        let weak = ui.as_weak();
        let cfg_clone = config_arc.clone();
        let cache_clone = ui_cache.clone();
        timer.start(TimerMode::Repeated, Duration::from_millis(1000), move || {
            let Some(ui) = weak.upgrade() else { return };
            let mut cfg = cfg_clone.lock().unwrap();
            let mut cache = cache_clone.borrow_mut();

            // 1. Debounced autosave flush for Sticky Notes
            if cache.dirty_autosave {
                let should_flush = cache
                    .last_autosave_edit
                    .map(|t| t.elapsed() >= Duration::from_millis(600))
                    .unwrap_or(true);
                if should_flush {
                    cfg.flush_save();
                    cache.dirty_autosave = false;
                }
            }

            let mut needs_ui_refresh = false;

            // 2. Check active workspace Clock widgets & Image slideshows
            let now = Instant::now();
            let mut clock_sig = String::new();
            let mut slideshow_steps = Vec::new();

            for w in &cfg.widgets {
                if !w.visible {
                    continue;
                }
                if w.widget_type == WidgetType::Clock {
                    let fmt = format_clock_and_date(&w.clock_config);
                    clock_sig.push_str(&format!(
                        "{}:{}:{}:{}:{};",
                        w.id, fmt.time_text, fmt.period_text, fmt.date_text, fmt.weekday_text
                    ));
                } else if w.widget_type == WidgetType::Image
                    && w.image_config.slideshow_enabled
                    && w.image_config.images.len() > 1
                {
                    let interval = Duration::from_secs(w.image_config.slideshow_interval_secs.max(5) as u64);
                    let last = cache.slideshow_last_step.entry(w.id.clone()).or_insert(now);
                    if now.duration_since(*last) >= interval {
                        *last = now;
                        slideshow_steps.push(w.id.clone());
                    }
                }
            }

            if !clock_sig.is_empty() && clock_sig != cache.last_clock_signature {
                cache.last_clock_signature = clock_sig;
                needs_ui_refresh = true;
            }

            for wid in slideshow_steps {
                if cfg.step_widget_image(&wid, 1) {
                    needs_ui_refresh = true;
                }
            }

            // Only rebuild active workspace widget model when clock text changed or slideshow stepped,
            // and never while the user is actively typing inside a Sticky Note!
            if needs_ui_refresh && !cache.dirty_autosave {
                refresh_widgets_model(&ui, &cfg, &mut cache);
            }
        });
        timer
    };

    ui.run()?;

    // Ensure any pending debounced edits are safely flushed on exit
    {
        let mut cfg = config_arc.lock().unwrap();
        cfg.flush_save();
    }
    Ok(())
}

fn load_icon_image_from_disk(icon_name: &str) -> Image {
    if let Some(icons_dir) = crate::cache::cache_dir().map(|d| d.join("icons")) {
        let path = icons_dir.join(icon_name);
        if let Some(data) = crate::cache::read_png(&path) {
            return Image::from_rgba8(
                SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(&data.rgba, data.width, data.height)
            );
        }
    }
    Image::default()
}

fn current_screen_and_columns(ui: &LauncherWindow) -> (i32, i32) {
    let win_w = ui.window().size().width as i32;
    let screen_w = if win_w >= 400 {
        win_w
    } else {
        let area = desktop::target_rect();
        (area.right - area.left).max(1280)
    };
    let columns = compute_grid_columns(screen_w);
    (screen_w, columns)
}

fn refresh_grid_model(ui: &LauncherWindow, cfg: &LauncherConfig, cache: &mut UiModelCache) {
    let active_idx = cfg.active_workspace_index();
    let ws_count = cfg.workspaces.len().max(1);
    let (_screen_w, columns) = current_screen_and_columns(ui);

    // 1. Update Workspace Bar metadata
    let ws_items: Vec<WorkspaceItem> = cfg
        .workspaces
        .iter()
        .enumerate()
        .map(|(idx, w)| WorkspaceItem {
            id: w.id.clone().into(),
            name: w.name.clone().into(),
            active: idx == active_idx,
            item_count: w.order.len() as i32,
        })
        .collect();
    ui.set_workspaces(ModelRc::from(Rc::new(VecModel::from(ws_items))));
    ui.set_workspace_count(ws_count as i32);
    ui.set_active_workspace_index(active_idx as i32);

    if let Some(active_ws) = cfg.workspaces.get(active_idx) {
        ui.set_active_workspace_id(active_ws.id.clone().into());
        ui.set_active_workspace_name(active_ws.name.clone().into());

        // 2. Bind Active Workspace Model (reusing cached ModelRc<GridItem> when unchanged)
        let (active_model, total_rows) = cache.get_or_build_workspace_model(active_ws, columns);
        ui.set_items(active_model);
        ui.set_total_grid_rows(total_rows);
    }

    // 3. Bind Adjacent Neighbor Models for smooth transition entry
    //    (Note: Slint only instantiates the neighbor component tree when workspace-offset-x != 0)
    if active_idx > 0 {
        if let Some(prev_ws) = cfg.workspaces.get(active_idx - 1) {
            let (prev_model, _) = cache.get_or_build_workspace_model(prev_ws, columns);
            ui.set_prev_workspace_items(prev_model);
        }
    } else {
        ui.set_prev_workspace_items(ModelRc::default());
    }

    if active_idx + 1 < cfg.workspaces.len() {
        if let Some(next_ws) = cfg.workspaces.get(active_idx + 1) {
            let (next_model, _) = cache.get_or_build_workspace_model(next_ws, columns);
            ui.set_next_workspace_items(next_model);
        }
    } else {
        ui.set_next_workspace_items(ModelRc::default());
    }

    // 4. Bind Unified Grid Widget Models (Active + Adjacent Virtualized)
    refresh_widgets_model(ui, cfg, cache);
}

fn refresh_widgets_model(ui: &LauncherWindow, cfg: &LauncherConfig, cache: &mut UiModelCache) {
    let active_idx = cfg.active_workspace_index();
    let (screen_w, columns) = current_screen_and_columns(ui);
    if let Some(active_ws) = cfg.workspaces.get(active_idx) {
        let active_widgets = cache.build_workspace_widgets_model(active_ws, columns, screen_w);
        ui.set_active_widgets(active_widgets);
    } else {
        ui.set_active_widgets(ModelRc::default());
    }

    if active_idx > 0 {
        if let Some(prev_ws) = cfg.workspaces.get(active_idx - 1) {
            let prev_widgets = cache.build_workspace_widgets_model(prev_ws, columns, screen_w);
            ui.set_prev_workspace_widgets(prev_widgets);
        }
    } else {
        ui.set_prev_workspace_widgets(ModelRc::default());
    }

    if active_idx + 1 < cfg.workspaces.len() {
        if let Some(next_ws) = cfg.workspaces.get(active_idx + 1) {
            let next_widgets = cache.build_workspace_widgets_model(next_ws, columns, screen_w);
            ui.set_next_workspace_widgets(next_widgets);
        }
    } else {
        ui.set_next_workspace_widgets(ModelRc::default());
    }
}

fn refresh_group_modal(
    ui: &LauncherWindow,
    cfg: &LauncherConfig,
    group: &config::GroupRecord,
    cache: &mut UiModelCache,
) {
    ui.set_modal_group_id(group.id.clone().into());
    ui.set_modal_group_name(group.name.clone().into());

    let group_apps: Vec<GroupModalApp> = cfg.apps.iter()
        .filter(|a| a.group_id.as_deref() == Some(&group.id))
        .map(|a| GroupModalApp {
            id: a.id.clone().into(),
            name: a.name.clone().into(),
            icon: cache.get_or_load_icon(&a.icon_file),
            full_bleed: a.full_bleed,
        })
        .collect();

    ui.set_modal_apps(ModelRc::from(Rc::new(VecModel::from(group_apps))));
}
