#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod apps;
mod autostart;
mod cache;
mod config;
mod context_menu;
mod desktop;
mod discovery;
mod ai_monitor;
mod focus;
mod fonts;
mod log;
mod music;
mod notch;
mod notch_dnd;
mod notch_hud;
mod notch_lyrics;
mod notch_quick;
mod notch_clipboard;
mod notch_ocr;
mod notch_screenshot;
mod notch_weather;
mod notch_shelf;
mod notch_system;
mod notch_window;
mod sysmon;
mod tray;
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
use slint::{Image, Model, ModelRc, Rgba8Pixel, SharedPixelBuffer, Timer, TimerMode, VecModel};
use windows::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, HWND};
use windows::Win32::System::Threading::CreateMutexW;
use windows::core::w;

use config::{AppRecord, DockPosition, LauncherConfig, WorkspaceRecord};
use context_menu::MenuEntry;
use widgets::{
    GRID_TOP_MARGIN, WidgetRecord, WidgetType, compute_grid_columns, compute_grid_left,
    format_clock_and_date, grid_cell_to_pixel_rect, load_widget_image_data, pick_image_files,
    pixel_pos_to_grid_cell, pixel_size_to_grid_span, registry_entry, resolve_widget_grid_placement,
    widget_cells_overlap_any, widget_image_cache_key,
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
    workspace_widgets_models: HashMap<String, (u64, Rc<VecModel<WidgetItemUi>>)>,
    current_active_ws_id: String,
    current_prev_ws_id: String,
    current_next_ws_id: String,
    last_music_thumb_key: String,
    cached_music_thumb: Image,
    last_workspace_create: Option<Instant>,
    slideshow_last_step: HashMap<String, Instant>,
    dirty_autosave: bool,
    last_autosave_edit: Option<Instant>,
    last_clock_signature: String,
    last_music_signature: String,
    last_ai_signature: String,
    sysmon_ticks: u64,
    mem_log_ticks: u64,
    desktop_obscured: bool,
    last_user_activity: Option<Instant>,
    dock_fingerprint: u64,
}

fn workspace_layout_fingerprint(ws: &WorkspaceRecord, columns: i32) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    ws.id.hash(&mut hasher);
    columns.hash(&mut hasher);
    widgets::active_icon_size().hash(&mut hasher);
    widgets::active_h_gap().hash(&mut hasher);
    widgets::active_v_gap().hash(&mut hasher);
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

fn workspace_widgets_structure_fingerprint(
    ws: &WorkspaceRecord,
    columns: i32,
    screen_w: i32,
) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    ws.id.hash(&mut hasher);
    columns.hash(&mut hasher);
    screen_w.hash(&mut hasher);
    widgets::active_icon_size().hash(&mut hasher);
    widgets::active_h_gap().hash(&mut hasher);
    widgets::active_v_gap().hash(&mut hasher);
    for w in &ws.widgets {
        w.id.hash(&mut hasher);
        w.visible.hash(&mut hasher);
        if !w.visible {
            continue;
        }
        w.grid_col.hash(&mut hasher);
        w.grid_row.hash(&mut hasher);
        w.col_span.hash(&mut hasher);
        w.row_span.hash(&mut hasher);
        (w.widget_type as u8).hash(&mut hasher);
    }
    hasher.finish()
}

impl UiModelCache {
    #[allow(dead_code)]
    fn is_idle(&self) -> bool {
        self.last_user_activity
            .map(|t| t.elapsed() > Duration::from_secs(30))
            .unwrap_or(false)
    }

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
        self.workspace_widgets_models.remove(workspace_id);
        if self.current_active_ws_id == workspace_id {
            self.current_active_ws_id.clear();
        }
        if self.current_prev_ws_id == workspace_id {
            self.current_prev_ws_id.clear();
        }
        if self.current_next_ws_id == workspace_id {
            self.current_next_ws_id.clear();
        }
    }

    fn get_or_update_workspace_widgets_model(
        &mut self,
        ws: &WorkspaceRecord,
        columns: i32,
        screen_w: i32,
    ) -> (ModelRc<WidgetItemUi>, bool) {
        let struct_fp = workspace_widgets_structure_fingerprint(ws, columns, screen_w);
        let visible_widgets: Vec<&WidgetRecord> = ws.widgets.iter().filter(|w| w.visible).collect();

        if let Some((cached_fp, vec_model)) = self.workspace_widgets_models.get(&ws.id) {
            if *cached_fp == struct_fp && vec_model.row_count() == visible_widgets.len() {
                let vec_model = vec_model.clone();
                for (i, w) in visible_widgets.iter().enumerate() {
                    let mut updated_item = self.build_widget_item_ui(w, columns, screen_w);
                    // Keep the nested models (and so the repeated elements and their
                    // hover / popover state) alive across periodic refreshes, and skip
                    // rows that did not change at all. Rebuilding them every second
                    // (system monitor tick) made the AI monitor and notes flicker.
                    if let Some(old) = vec_model.row_data(i) {
                        reuse_widget_nested_models(&old, &mut updated_item);
                        if old == updated_item {
                            continue;
                        }
                    }
                    vec_model.set_row_data(i, updated_item);
                }
                return (ModelRc::from(vec_model), false);
            }
        }

        let mut items = Vec::with_capacity(visible_widgets.len());
        for w in &visible_widgets {
            items.push(self.build_widget_item_ui(w, columns, screen_w));
        }
        let vec_model = Rc::new(VecModel::from(items));
        self.workspace_widgets_models
            .insert(ws.id.clone(), (struct_fp, vec_model.clone()));
        (ModelRc::from(vec_model), true)
    }

    fn prune_unreferenced_widget_images(&mut self, cfg: &LauncherConfig) {
        use std::collections::HashSet;
        let active_keys: HashSet<String> = cfg
            .workspaces
            .iter()
            .flat_map(|ws| &ws.widgets)
            .filter(|w| w.widget_type == WidgetType::Image)
            .flat_map(|w| &w.image_config.images)
            .filter_map(|p| widget_image_cache_key(Path::new(p)))
            .collect();
        self.widget_images.retain(|k, _| active_keys.contains(k));
    }

    fn prune_unreferenced_icons(&mut self, cfg: &LauncherConfig) {
        use std::collections::HashSet;
        let mut active_icons: HashSet<String> = HashSet::new();
        for ws in &cfg.workspaces {
            for app in &ws.apps {
                if let Some(ref icon) = app.icon_file {
                    active_icons.insert(icon.clone());
                }
            }
        }
        for app in &cfg.dock.apps {
            if let Some(ref icon) = app.icon_file {
                active_icons.insert(icon.clone());
            }
        }
        self.icons.retain(|k, _| active_icons.contains(k));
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

    fn build_widget_item_ui(
        &mut self,
        w: &WidgetRecord,
        columns: i32,
        screen_w: i32,
    ) -> WidgetItemUi {
        let entry = registry_entry(w.widget_type);
        let cols = widgets::clamp_columns(columns);
        let (px_x, px_y, px_w, px_h) = grid_cell_to_pixel_rect(
            w.grid_col,
            w.grid_row,
            w.col_span.max(1),
            w.row_span.max(1),
            screen_w,
            cols,
        );
        let (max_cs, max_rs) = widgets::clamp_widget_span(
            w.widget_type,
            cols,
            entry.max_row_span,
            cols,
        );
        let (min_px_w, min_px_h) = widgets::grid_span_to_pixel_size(
            entry.min_col_span,
            entry.min_row_span,
        );
        let (max_px_w, max_px_h) = widgets::grid_span_to_pixel_size(max_cs, max_rs);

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
        let sticky_lines: Vec<WidgetStickyLineUi> = active_note
            .map(|n| {
                let mut numbered_counter = 0;
                n.lines
                    .iter()
                    .map(|l| {
                        let prefix = match l.line_type.as_str() {
                            "bullet" => {
                                numbered_counter = 0;
                                "•".to_string()
                            }
                            "numbered" => {
                                numbered_counter += 1;
                                format!("{}.", numbered_counter)
                            }
                            _ => {
                                numbered_counter = 0;
                                String::new()
                            }
                        };
                        let spans_ui: Vec<WidgetStickySpanUi> = l.spans.iter().map(|s| {
                            WidgetStickySpanUi {
                                text: s.text.clone().into(),
                                bold: s.bold,
                                italic: s.italic,
                                underline: s.underline,
                            }
                        }).collect();
                        WidgetStickyLineUi {
                            id: l.id.clone().into(),
                            line_type: l.line_type.clone().into(),
                            text: l.text.clone().into(),
                            checked: l.checked,
                            prefix: prefix.into(),
                            bold: l.bold,
                            italic: l.italic,
                            underline: l.underline,
                            spans: ModelRc::from(Rc::new(VecModel::from(spans_ui))),
                        }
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

        // 5. Music Controller fields
        let (music_title, music_artist, music_album, music_source, music_is_playing, music_has_media, music_has_thumb, music_thumb, music_session_count, music_session_idx) =
            if w.widget_type == WidgetType::Music {
                let track = music::get_current_media_track(&w.music_config.selected_session_id);
                let thumb_img = if let Some(thumb) = &track.thumbnail {
                    if thumb.width > 0
                        && thumb.height > 0
                        && thumb.rgba.len() == (thumb.width * thumb.height * 4) as usize
                    {
                        let thumb_key = format!(
                            "{}:{}:{}:{}",
                            track.title, track.artist, thumb.width, thumb.height
                        );
                        if !self.last_music_thumb_key.is_empty() && self.last_music_thumb_key == thumb_key {
                            self.cached_music_thumb.clone()
                        } else {
                            let img = Image::from_rgba8(SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(
                                &thumb.rgba,
                                thumb.width,
                                thumb.height,
                            ));
                            self.last_music_thumb_key = thumb_key;
                            self.cached_music_thumb = img.clone();
                            img
                        }
                    } else {
                        self.last_music_thumb_key.clear();
                        self.cached_music_thumb = Image::default();
                        Image::default()
                    }
                } else {
                    self.last_music_thumb_key.clear();
                    self.cached_music_thumb = Image::default();
                    Image::default()
                };
                let has_thumb = track.thumbnail.is_some();
                (
                    track.title,
                    track.artist,
                    track.album,
                    track.source_app,
                    track.is_playing,
                    track.has_media,
                    has_thumb,
                    thumb_img,
                    track.session_count as i32,
                    track.active_session_index as i32,
                )
            } else {
                (
                    String::new(),
                    String::new(),
                    String::new(),
                    String::new(),
                    false,
                    false,
                    false,
                    Image::default(),
                    0,
                    0,
                )
            };

        // 6. System Monitor fields
        let (sysmon_cpu, sysmon_ram, sysmon_ram_used, sysmon_ram_total, sysmon_has_gpu, sysmon_gpu_pct, sysmon_gpu_name, sysmon_has_vram, sysmon_vram_pct, sysmon_vram_used, sysmon_vram_total) =
            if w.widget_type == WidgetType::SystemMonitor {
                let m = sysmon::get_system_metrics(w.system_monitor_config.refresh_interval_secs);
                let vram_pct = match (m.vram_used_gb, m.vram_total_gb) {
                    (Some(u), Some(t)) if t > 0.0 => ((u / t) * 100.0).clamp(0.0, 100.0).round() as i32,
                    _ => 0,
                };
                (
                    m.cpu_percent.round() as i32,
                    m.ram_percent.round() as i32,
                    format!("{:.1} GB", m.ram_used_gb),
                    format!("{:.1} GB", m.ram_total_gb),
                    m.gpu_percent.is_some(),
                    m.gpu_percent.unwrap_or(0.0).round() as i32,
                    m.gpu_name,
                    m.vram_used_gb.is_some() && m.vram_total_gb.is_some(),
                    vram_pct,
                    format!("{:.1} GB", m.vram_used_gb.unwrap_or(0.0)),
                    format!("{:.1} GB", m.vram_total_gb.unwrap_or(0.0)),
                )
            } else {
                (0, 0, String::new(), String::new(), false, 0, String::new(), false, 0, String::new(), String::new())
            };

        // 7. AI Agent Monitor fields
        let (ai_sessions_vec, ai_active_cnt, ai_attention_cnt, ai_providers_vec) =
            if w.widget_type == WidgetType::AiAgentMonitor {
                let svc = ai_monitor::get_service();
                let guard = svc.lock().unwrap();
                let now_sec = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_secs();

                let mut sess_list: Vec<&ai_monitor::AgentSession> = guard.sessions.values().collect();
                sess_list.sort_by(|a, b| {
                    b.needs_attention
                        .cmp(&a.needs_attention)
                        .then_with(|| {
                            (a.status != ai_monitor::AgentStatus::Completed)
                                .cmp(&(b.status != ai_monitor::AgentStatus::Completed))
                                .reverse()
                        })
                        .then_with(|| b.last_update.cmp(&a.last_update))
                });

                let mut active_cnt = 0;
                let mut attention_cnt = 0;

                let ui_sessions: Vec<AiAgentSessionUi> = sess_list
                    .into_iter()
                    .map(|s| {
                        if s.status != ai_monitor::AgentStatus::Completed {
                            active_cnt += 1;
                        }
                        if s.needs_attention {
                            attention_cnt += 1;
                        }

                        let diff = now_sec.saturating_sub(s.start_time);
                        let elapsed_str = if diff < 60 {
                            format!("{diff}s")
                        } else if diff < 3600 {
                            format!("{}m {}s", diff / 60, diff % 60)
                        } else {
                            format!("{}h {}m", diff / 3600, (diff % 3600) / 60)
                        };

                        AiAgentSessionUi {
                            session_id: s.id.clone().into(),
                            provider_id: s.provider_id.clone().into(),
                            provider_name: s.provider_name.clone().into(),
                            project_name: s.project_name.clone().into(),
                            working_dir: s.working_dir.clone().into(),
                            status: s.status.as_str().into(),
                            activity: s.activity.clone().into(),
                            needs_attention: s.needs_attention,
                            attention_reason: s.attention_reason.clone().into(),
                            can_open: s.pid.is_some() || !s.working_dir.is_empty() || s.provider_id == "gemini" || s.provider_id == "agy",
                            elapsed_time: elapsed_str.into(),
                        }
                    })
                    .collect();

                let ui_providers: Vec<AiProviderConfigUi> = ai_monitor::get_available_providers()
                    .into_iter()
                    .map(|p| AiProviderConfigUi {
                        id: p.id.as_str().into(),
                        name: p.name.into(),
                        enabled: w.ai_monitor_config.is_provider_enabled(&p.id),
                        hook_installed: p.hook_installed,
                        status_summary: p.status_summary.into(),
                    })
                    .collect();

                (ui_sessions, active_cnt, attention_cnt, ui_providers)
            } else {
                (Vec::new(), 0, 0, Vec::new())
            };

        // 8. Sessions grouped per provider, each group with its usage meter
        let ai_groups_vec = if w.widget_type == WidgetType::AiAgentMonitor {
            build_ai_groups(&ai_sessions_vec)
        } else {
            Vec::new()
        };

        WidgetItemUi {
            id: w.id.clone().into(),
            widget_type: w.widget_type.as_str().into(),
            grid_col: w.grid_col,
            grid_row: w.grid_row,
            col_span: w.col_span.max(1),
            row_span: w.row_span.max(1),
            min_col_span: entry.min_col_span,
            min_row_span: entry.min_row_span,
            max_col_span: max_cs,
            max_row_span: max_rs,
            x: px_x as f32,
            y: px_y as f32,
            w: px_w as f32,
            h: px_h as f32,
            min_w: min_px_w as f32,
            min_h: min_px_h as f32,
            max_w: max_px_w as f32,
            max_h: max_px_h as f32,

            clock_time: formatted_clock.time_text.into(),
            clock_period: formatted_clock.period_text.into(),
            clock_date: formatted_clock.date_text.into(),
            clock_weekday: formatted_clock.weekday_text.into(),
            clock_use_24h: w.clock_config.use_24h,
            clock_show_seconds: w.clock_config.show_seconds,
            clock_show_weekday: w.clock_config.show_weekday,
            clock_date_format: w.clock_config.date_format.clone().into(),
            clock_transparent_bg: w.clock_config.transparent_bg,
            clock_bg_mode: w.clock_config.bg_mode.clone().into(),
            clock_font_family: w.clock_config.font_family.clone().into(),
            clock_alignment: w.clock_config.alignment.clone().into(),
            clock_size: w.clock_config.clock_size,
            clock_weight: w.clock_config.clock_weight,
            clock_date_size: w.clock_config.date_size,
            clock_date_weight: w.clock_config.date_weight,
            clock_weekday_size: w.clock_config.weekday_size,
            clock_weekday_weight: w.clock_config.weekday_weight,
            clock_line_height: w.clock_config.line_height,

            image_data,
            image_has_data,
            image_missing_file,
            image_count: w.image_config.images.len() as i32,
            image_active_index: w.image_config.active_index as i32,
            image_display_mode: w.image_config.display_mode.clone().into(),
            image_zoom: w.image_config.current_cover_transform().zoom,
            image_offset_x: w.image_config.current_cover_transform().offset_x,
            image_offset_y: w.image_config.current_cover_transform().offset_y,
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
            sticky_lines: ModelRc::from(Rc::new(VecModel::from(sticky_lines))),

            todo_tasks: ModelRc::from(Rc::new(VecModel::from(todo_tasks))),
            todo_incomplete_count: incomplete_count,
            todo_completed_count: completed_count,
            todo_total_count: (incomplete_count + completed_count) as i32,
            todo_progress_percent: w.todo_config.progress_percent(),

            music_title: music_title.into(),
            music_artist: music_artist.into(),
            music_album: music_album.into(),
            music_source: music_source.into(),
            music_is_playing,
            music_has_media,
            music_has_thumb,
            music_thumb,
            music_session_count,
            music_session_idx,

            sysmon_cpu_percent: sysmon_cpu,
            sysmon_ram_percent: sysmon_ram,
            sysmon_ram_used_gb: sysmon_ram_used.into(),
            sysmon_ram_total_gb: sysmon_ram_total.into(),
            sysmon_has_gpu,
            sysmon_gpu_percent: sysmon_gpu_pct,
            sysmon_gpu_name: sysmon_gpu_name.into(),
            sysmon_has_vram,
            sysmon_vram_percent: sysmon_vram_pct,
            sysmon_vram_used_gb: sysmon_vram_used.into(),
            sysmon_vram_total_gb: sysmon_vram_total.into(),
            sysmon_refresh_interval: w.system_monitor_config.refresh_interval_secs as i32,

            ai_sessions: ModelRc::from(Rc::new(VecModel::from(ai_sessions_vec.clone()))),
            ai_active_count: ai_active_cnt,
            ai_attention_count: ai_attention_cnt,
            ai_show_settings: w.ai_monitor_config.show_settings,
            ai_providers: ModelRc::from(Rc::new(VecModel::from(ai_providers_vec))),

            ai_groups: ModelRc::from(Rc::new(VecModel::from(ai_groups_vec))),
        }
    }

    fn get_or_build_workspace_model(
        &mut self,
        ws: &WorkspaceRecord,
        columns: i32,
    ) -> (ModelRc<GridItem>, i32) {
        let cols = widgets::clamp_columns(columns);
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

fn main() {
    log::init();
    std::panic::set_hook(Box::new(|info| {
        log!("PANIC OCCURRED: {info}");
        eprintln!("PANIC OCCURRED: {info}");
    }));
    if let Err(e) = run() {
        log!("FATAL ERROR: {e:?}");
        eprintln!("FATAL ERROR: {e:?}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    log!("=== Orbit starting (PID {}) ===", std::process::id());
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--uninstall") {
        let _ = autostart::disable();
        return Ok(());
    }

    // Clicked AI attention toast: the shell starts us with an `orbit-ai:` URI.
    // Focus the agent's terminal / IDE and exit (before the single-instance guard,
    // since the main instance is normally already running).
    if let Some(uri) = args.iter().find(|a| a.trim_matches('"').starts_with("orbit-ai:")) {
        if !ai_monitor::handle_focus_uri(uri) {
            log!("focus: no window found for {uri}");
        }
        return Ok(());
    }

    // Single-instance guard: exit silently if another instance is already running.
    // When launched via tray "Restart Orbit" (--restarting), wait briefly for the previous instance to release the mutex.
    let is_restarting = args.iter().any(|a| a == "--restarting");
    let single_instance_mutex: HANDLE = unsafe {
        let mut attempts = 0;
        loop {
            let m = CreateMutexW(None, true, w!("Local\\Orbit_SingleInstance_v1"))?;
            if GetLastError() == ERROR_ALREADY_EXISTS {
                let _ = CloseHandle(m);
                if is_restarting && attempts < 40 {
                    attempts += 1;
                    std::thread::sleep(Duration::from_millis(100));
                    continue;
                }
                log!("already running, exiting");
                return Ok(());
            }
            break m;
        }
    };

    // Register auto-start in HKCU\...\Run if not already pointing at this binary.
    if !args.iter().any(|a| a == "--no-autostart") {
        let _ = autostart::enable();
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
            if attrs.title == "Orbit Dynamic Notch" {
                let (nx, ny, nw, nh) = notch_window::initial_physical_rect(276, 34);
                return attrs
                    .with_title("Orbit Dynamic Notch")
                    .with_transparent(true)
                    .with_decorations(false)
                    .with_resizable(false)
                    .with_skip_taskbar(true)
                    .with_active(false)
                    .with_position(winit::dpi::PhysicalPosition::new(nx, ny))
                    .with_inner_size(winit::dpi::PhysicalSize::new(nw, nh));
            }
            attrs
                .with_title("Orbit")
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

    // Initialize Live AI Agent Monitor background service
    ai_monitor::init_service();

    // Shared configuration state and UI-thread model/icon cache
    let config_arc = Arc::new(Mutex::new(config::load()));
    // Synchronize saved disabled providers and Notch notification suppression to background AI monitor service
    {
        let cfg = config_arc.lock().unwrap();
        ai_monitor::sync_disabled_providers(&cfg.get_all_disabled_providers());
        ai_monitor::set_notch_enabled(cfg.notch.enabled);
    }
    let ui_cache = Rc::new(RefCell::new(UiModelCache::default()));
    let hwnd_cell = Arc::new(Mutex::new(HWND(std::ptr::null_mut())));

    // Initial population of active workspace and adjacent virtualized models
    {
        let mut cfg = config_arc.lock().unwrap();
        // Always start Orbit on the first (leftmost) workspace on launch
        cfg.select_first_workspace_on_startup();
        cfg.active_screen_w = width as i32;
        cfg.active_columns = widgets::compute_grid_columns(width as i32);
        let mut cache = ui_cache.borrow_mut();
        cache.last_user_activity = Some(Instant::now());
        refresh_grid_model(&ui, &cfg, &mut cache);
    }

    // Start live desktop wallpaper Gaussian blur worker thread for frosted glass surfaces
    start_backdrop_blur_worker(ui.as_weak());
    // Set popular fonts immediately so startup never blocks on scanning hundreds of
    // registry font entries, then populate the full catalog asynchronously.
    {
        let initial_fonts: Vec<slint::SharedString> = [
            "Segoe UI",
            "Segoe UI Variable",
            "Arial",
            "Calibri",
            "Consolas",
            "Courier New",
            "Georgia",
            "Impact",
            "Tahoma",
            "Times New Roman",
            "Trebuchet MS",
            "Verdana",
        ]
        .iter()
        .map(|&f| slint::SharedString::from(f))
        .collect();
        ui.set_available_font_families(ModelRc::from(Rc::new(VecModel::from(initial_fonts))));

        let weak = ui.as_weak();
        std::thread::Builder::new()
            .name("orbit-fonts-loader".into())
            .spawn(move || {
                let all_fonts = fonts::get_installed_font_families();
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(ui) = weak.upgrade() {
                        let font_families: Vec<slint::SharedString> = all_fonts
                            .iter()
                            .map(|f| slint::SharedString::from(f.as_str()))
                            .collect();
                        ui.set_available_font_families(ModelRc::from(Rc::new(VecModel::from(
                            font_families,
                        ))));
                    }
                });
            })
            .ok();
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
            let (screen_w, cols) = current_screen_and_columns(&ui);
            let mut cfg = cfg_clone.lock().unwrap();
            cfg.active_columns = cols;
            cfg.active_screen_w = screen_w;
            if cfg.reorder_items(from_idx as usize, to_idx as usize) {
                log!("drag_reorder: moved item from {} to {}", from_idx, to_idx);
                let mut cache = cache_clone.borrow_mut();
                cache.invalidate_workspace(&cfg.active_workspace_id);
                refresh_grid_model(&ui, &cfg, &mut cache);
            }
        });
    }

    // 10b. Drag-and-Drop: Free Grid Placement of Application Item or Group Folder
    {
        let weak = ui.as_weak();
        let cfg_clone = config_arc.clone();
        let cache_clone = ui_cache.clone();
        ui.on_move_item_to_cell(move |item_id, target_col, target_row| {
            let Some(ui) = weak.upgrade() else { return };
            let (screen_w, cols) = current_screen_and_columns(&ui);
            let mut cfg = cfg_clone.lock().unwrap();
            cfg.active_columns = cols;
            cfg.active_screen_w = screen_w;
            let iid = item_id.to_string();
            if cfg.move_item_free_grid(&iid, target_col, target_row, cols) {
                log!("drag_free: moved item {iid} to cell ({target_col}, {target_row})");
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
            let (screen_w, cols) = current_screen_and_columns(&ui);
            let mut cfg = cfg_clone.lock().unwrap();
            cfg.active_columns = cols;
            cfg.active_screen_w = screen_w;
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
            let (screen_w, cols) = current_screen_and_columns(&ui);
            let mut cfg = cfg_clone.lock().unwrap();
            cfg.active_columns = cols;
            cfg.active_screen_w = screen_w;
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

    // 16. Context Menu: compact app menu (instant) + "Show more options" for the full shell menu
    {
        let weak = ui.as_weak();
        let hwnd_clone = hwnd_cell.clone();
        let cfg_clone = config_arc.clone();
        let cache_clone = ui_cache.clone();
        ui.on_open_app_context_menu(move |app_id| {
            let _menu_guard = weak.upgrade().map(|ui| MenuGuard::new(&ui));
            let hwnd = *hwnd_clone.lock().unwrap();
            let aid = app_id.to_string();
            // Copy what the menu needs and release the lock: menus run a nested modal loop.
            let (app, pinned, dock_entries) = {
                let cfg = cfg_clone.lock().unwrap();
                let Some(app) = cfg.find_app(&aid).cloned() else { return };
                (app, cfg.is_app_pinned_to_dock(&aid), dock_settings_entries(&cfg))
            };
            let pin = if pinned {
                MenuEntry::item(CMD_UNPIN_FROM_DOCK, "Unpin from Dock")
            } else {
                MenuEntry::item(CMD_PIN_TO_DOCK, "Pin to Dock")
            };
            let mut shell_extra = vec![pin.clone()];
            shell_extra.extend(dock_entries.clone());

            let file_ok = context_menu::is_file_target(&app.target);
            let mut compact = app_action_entries(file_ok);
            compact.push(pin);
            compact.extend(dock_entries);
            compact.push(MenuEntry::item(CMD_REMOVE_FROM_HOME, "Remove from Home Screen"));
            compact.extend(app_info_entries(file_ok));

            let Some(cmd) = show_app_menu(hwnd, &app, &compact, &shell_extra) else { return };
            if run_app_action(hwnd, &app, cmd) {
                return;
            }
            let Some(ui) = weak.upgrade() else { return };
            if cmd == CMD_REMOVE_FROM_HOME {
                ui.invoke_remove_item(app_id.clone());
                return;
            }
            let mut cfg = cfg_clone.lock().unwrap();
            let changed = match cmd {
                CMD_PIN_TO_DOCK => cfg.pin_app_to_dock(&aid, -1),
                CMD_UNPIN_FROM_DOCK => cfg.unpin_grid_app_from_dock(&aid),
                other => apply_dock_settings_command(&mut cfg, other),
            };
            if changed {
                refresh_dock_model(&ui, &cfg, &mut cache_clone.borrow_mut());
            }
        });
    }

    // 17. Context Menu: compact desktop menu (instant) + "Show more options" for the shell menu
    {
        let weak = ui.as_weak();
        let hwnd_clone = hwnd_cell.clone();
        let cfg_clone = config_arc.clone();
        let cache_clone = ui_cache.clone();
        ui.on_open_desktop_context_menu(move || {
            let _menu_guard = weak.upgrade().map(|ui| MenuGuard::new(&ui));
            let Some(ui) = weak.upgrade() else { return };
            let hwnd = *hwnd_clone.lock().unwrap();
            let dock_entries = dock_settings_entries(&cfg_clone.lock().unwrap());
            let pos = context_menu::cursor_pos();
            let full_menu = |pos| match context_menu::show_desktop_context_menu(hwnd, pos, &dock_entries) {
                Ok(cmd) => cmd,
                Err(e) => {
                    log!("context_menu: failed to show desktop context menu: {e}");
                    None
                }
            };
            let cmd = if context_menu::is_shift_down() {
                full_menu(pos)
            } else {
                let editing = ui.get_edit_mode();
                let mut compact = vec![
                    MenuEntry::item(CMD_DESK_ADD_APP, "Add App"),
                    MenuEntry::item(CMD_DESK_NEW_GROUP, "New Group"),
                    MenuEntry::item(CMD_DESK_ADD_WIDGET, "Add Widget"),
                    MenuEntry::item(CMD_DESK_NEW_WORKSPACE, "New Workspace"),
                    MenuEntry::Separator,
                    MenuEntry::item(CMD_DESK_EDIT, if editing { "Done Editing" } else { "Edit Home Screen" }),
                    MenuEntry::Separator,
                ];
                compact.extend(dock_entries.clone());
                compact.extend([
                    MenuEntry::Separator,
                    MenuEntry::item(CMD_DESK_DISPLAY, "Display settings"),
                    MenuEntry::item(CMD_DESK_PERSONALIZE, "Personalize"),
                    MenuEntry::Separator,
                    MenuEntry::item(CMD_MORE_OPTIONS, "Show more options"),
                ]);
                match context_menu::show_custom_menu(hwnd, &compact, pos) {
                    Ok(Some(CMD_MORE_OPTIONS)) => full_menu(pos),
                    Ok(cmd) => cmd,
                    Err(e) => {
                        log!("context_menu: failed to show desktop menu: {e}");
                        None
                    }
                }
            };
            let Some(cmd) = cmd else { return };
            match cmd {
                CMD_DESK_ADD_APP => ui.invoke_add_app_clicked(),
                CMD_DESK_NEW_GROUP => ui.invoke_add_app_to_group_clicked("".into()),
                CMD_DESK_ADD_WIDGET => ui.set_widget_picker_open(true),
                CMD_DESK_NEW_WORKSPACE => ui.invoke_create_workspace(),
                CMD_DESK_EDIT => {
                    ui.set_edit_mode(!ui.get_edit_mode());
                    ui.invoke_toggle_edit_mode();
                }
                CMD_DESK_DISPLAY => {
                    let _ = context_menu::shell_verb(hwnd, "ms-settings:display", "open", None, None);
                }
                CMD_DESK_PERSONALIZE => {
                    let _ = context_menu::shell_verb(hwnd, "ms-settings:personalization", "open", None, None);
                }
                other => {
                    let mut cfg = cfg_clone.lock().unwrap();
                    if apply_dock_settings_command(&mut cfg, other) {
                        refresh_dock_model(&ui, &cfg, &mut cache_clone.borrow_mut());
                    }
                }
            }
        });
    }

    // 17b. Persistent Dock: launch, context menus, pin / unpin / reorder
    {
        let cfg_clone = config_arc.clone();
        ui.on_launch_dock_app(move |dock_id| {
            let app = cfg_clone.lock().unwrap().find_dock_app(dock_id.as_str()).cloned();
            match app {
                Some(app) => apps::launch_record(&app),
                None => log!("dock: launch requested for unknown entry {dock_id}"),
            }
        });
    }
    {
        let weak = ui.as_weak();
        let hwnd_clone = hwnd_cell.clone();
        let cfg_clone = config_arc.clone();
        let cache_clone = ui_cache.clone();
        ui.on_open_dock_app_context_menu(move |dock_id| {
            let _menu_guard = weak.upgrade().map(|ui| MenuGuard::new(&ui));
            let hwnd = *hwnd_clone.lock().unwrap();
            let did = dock_id.to_string();
            let (app, dock_entries) = {
                let cfg = cfg_clone.lock().unwrap();
                let Some(app) = cfg.find_dock_app(&did).cloned() else { return };
                (app, dock_settings_entries(&cfg))
            };
            let mut shell_extra = vec![MenuEntry::item(CMD_REMOVE_FROM_DOCK, "Remove from Dock")];
            shell_extra.extend(dock_entries.clone());

            let file_ok = context_menu::is_file_target(&app.target);
            let mut compact = app_action_entries(file_ok);
            compact.push(MenuEntry::item(CMD_REMOVE_FROM_DOCK, "Remove from Dock"));
            compact.extend(dock_entries);
            compact.extend(app_info_entries(file_ok));

            let Some(cmd) = show_app_menu(hwnd, &app, &compact, &shell_extra) else { return };
            if run_app_action(hwnd, &app, cmd) {
                return;
            }
            let Some(ui) = weak.upgrade() else { return };
            let mut cfg = cfg_clone.lock().unwrap();
            let changed = match cmd {
                CMD_REMOVE_FROM_DOCK => cfg.remove_dock_app(&did),
                other => apply_dock_settings_command(&mut cfg, other),
            };
            if changed {
                refresh_dock_model(&ui, &cfg, &mut cache_clone.borrow_mut());
            }
        });
    }
    {
        let weak = ui.as_weak();
        let hwnd_clone = hwnd_cell.clone();
        let cfg_clone = config_arc.clone();
        let cache_clone = ui_cache.clone();
        ui.on_open_dock_context_menu(move || {
            let _menu_guard = weak.upgrade().map(|ui| MenuGuard::new(&ui));
            let hwnd = *hwnd_clone.lock().unwrap();
            let entries = dock_settings_items(&cfg_clone.lock().unwrap());
            match context_menu::show_custom_menu(hwnd, &entries, None) {
                Ok(Some(cmd)) => {
                    let Some(ui) = weak.upgrade() else { return };
                    let mut cfg = cfg_clone.lock().unwrap();
                    if apply_dock_settings_command(&mut cfg, cmd) {
                        refresh_dock_model(&ui, &cfg, &mut cache_clone.borrow_mut());
                    }
                }
                Ok(None) => {}
                Err(e) => log!("dock: failed to show dock menu: {e}"),
            }
        });
    }
    {
        let weak = ui.as_weak();
        let cfg_clone = config_arc.clone();
        let cache_clone = ui_cache.clone();
        ui.on_pin_app_to_dock(move |app_id, index| {
            let Some(ui) = weak.upgrade() else { return };
            let mut cfg = cfg_clone.lock().unwrap();
            if cfg.pin_app_to_dock(app_id.as_str(), index) {
                log!("dock: pinned app {app_id} at {index}");
                refresh_dock_model(&ui, &cfg, &mut cache_clone.borrow_mut());
            }
        });
    }
    {
        let weak = ui.as_weak();
        let cfg_clone = config_arc.clone();
        let cache_clone = ui_cache.clone();
        ui.on_remove_dock_app(move |dock_id| {
            let Some(ui) = weak.upgrade() else { return };
            let mut cfg = cfg_clone.lock().unwrap();
            if cfg.remove_dock_app(dock_id.as_str()) {
                refresh_dock_model(&ui, &cfg, &mut cache_clone.borrow_mut());
            }
        });
    }
    {
        let weak = ui.as_weak();
        let cfg_clone = config_arc.clone();
        let cache_clone = ui_cache.clone();
        ui.on_reorder_dock_app(move |from, to| {
            let Some(ui) = weak.upgrade() else { return };
            let mut cfg = cfg_clone.lock().unwrap();
            if cfg.reorder_dock_app(from, to) {
                refresh_dock_model(&ui, &cfg, &mut cache_clone.borrow_mut());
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

    // 22b. Workspaces: Move Application to Workspace at Specific Free Grid Cell
    {
        let weak = ui.as_weak();
        let cfg_clone = config_arc.clone();
        let cache_clone = ui_cache.clone();
        ui.on_move_app_to_workspace_cell(move |app_id, target_ws_idx, target_col, target_row| {
            let Some(ui) = weak.upgrade() else { return };
            if target_ws_idx < 0 {
                return;
            }
            let aid = app_id.to_string();
            let dest_idx = target_ws_idx as usize;
            let (screen_w, cols) = current_screen_and_columns(&ui);
            let mut cfg = cfg_clone.lock().unwrap();
            cfg.active_columns = cols;
            cfg.active_screen_w = screen_w;
            let prev_ws_id = cfg.active_workspace_id.clone();
            if cfg.move_app_to_workspace_grid(&aid, dest_idx, target_col, target_row, cols) {
                let new_ws_id = cfg.active_workspace_id.clone();
                log!("workspace: moved app '{aid}' from '{prev_ws_id}' to '{new_ws_id}' at cell ({target_col}, {target_row})");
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
            let cols = widgets::compute_grid_columns(screen_w);
            cfg.active_columns = cols;
            cfg.active_screen_w = screen_w;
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
            let (screen_w, cols) = current_screen_and_columns(&ui);
            let mut cfg = cfg_clone.lock().unwrap();
            cfg.active_columns = cols;
            cfg.active_screen_w = screen_w;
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
            let cols = widgets::clamp_columns(columns);
            cfg.active_columns = cols;
            cfg.active_screen_w = screen_w;
            if cfg.move_widget_grid(&wid, grid_col, grid_row, cols, screen_w) {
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
        let weak2 = ui.as_weak();
        let cfg_clone2 = cfg_clone.clone();
        let cache_clone2 = cache_clone.clone();
        ui.on_resize_widget_rect(move |widget_id, col, row, col_span, row_span, columns, screen_w| {
            let Some(ui) = weak2.upgrade() else { return };
            let mut cfg = cfg_clone2.lock().unwrap();
            let cols = widgets::clamp_columns(columns);
            cfg.active_columns = cols;
            cfg.active_screen_w = screen_w;
            if cfg.resize_widget_grid_rect(&widget_id, col, row, col_span, row_span, cols, screen_w) {
                let mut cache = cache_clone2.borrow_mut();
                refresh_grid_model(&ui, &cfg, &mut cache);
            }
        });
        let cfg_clone3 = cfg_clone.clone();
        ui.on_resolve_widget_resize(move |widget_id, dir_x, dir_y, new_w, new_h, columns| {
            let cfg = cfg_clone3.lock().unwrap();
            resolve_widget_resize(&cfg.widgets, &widget_id, dir_x, dir_y, new_w, new_h, columns)
        });
        ui.on_resize_widget(move |widget_id, col_span, row_span, columns, screen_w| {
            let Some(ui) = weak.upgrade() else { return };
            let wid = widget_id.to_string();
            let mut cfg = cfg_clone.lock().unwrap();
            let cols = widgets::clamp_columns(columns);
            cfg.active_columns = cols;
            cfg.active_screen_w = screen_w;
            if cfg.resize_widget_grid(&wid, col_span, row_span, cols, screen_w) {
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
            let cols = widgets::clamp_columns(columns);
            cfg.active_columns = cols;
            cfg.active_screen_w = screen_w;
            if cfg.move_widget_to_workspace_grid(&wid, target_ws_idx as usize, grid_col, grid_row, cols, screen_w) {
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
                let cols = widgets::clamp_columns(columns);
                let active_idx = cfg.active_workspace_index() as i32;
                let target_idx = (active_idx + ws_delta).clamp(0, (cfg.workspaces.len() as i32 - 1).max(0)) as usize;

                let found_widget = cfg
                    .workspaces
                    .iter()
                    .flat_map(|ws| ws.widgets.iter())
                    .find(|w| w.id == widget_id.as_str());

                let wtype = found_widget
                    .map(|w| w.widget_type)
                    .unwrap_or(WidgetType::Clock);

                let (col_span, row_span) = if let Some(w) = found_widget {
                    widgets::clamp_widget_span(wtype, w.col_span.max(1), w.row_span.max(1), cols)
                } else {
                    pixel_size_to_grid_span(wtype, preview_w, preview_h, cols)
                };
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

    // Resolve Live Application Drag Preview on Unified Grid (Supports widgets as insertion targets, grouping, and free grid placement)
    {
        let cfg_clone = config_arc.clone();
        ui.on_resolve_app_drag_preview(move |cur_x, cur_y, src_idx, ws_delta, columns, screen_w| {
            let cfg = cfg_clone.lock().unwrap();
            let cols = widgets::clamp_columns(columns);
            let grid_left = compute_grid_left(screen_w, cols);
            let cell_w = widgets::active_cell_width();
            let cell_h = widgets::active_cell_height();
            let h_gap = widgets::active_h_gap();
            let v_gap = widgets::active_v_gap();
            let icon_sz = widgets::active_icon_size();
            let pitch_x = cell_w + h_gap;
            let pitch_y = cell_h + v_gap;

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
                    is_free_drop: false,
                    free_drop_col: -1,
                    free_drop_row: -1,
                };
            }
            let target_ws = &cfg.workspaces[target_idx_i32 as usize];
            let line_h = 60;

            // 1. Check if cursor is over any visible widget in the target workspace (strict exact widget bounds)
            for w in target_ws.widgets.iter().filter(|w| w.visible) {
                let w_x = grid_left + w.grid_col * pitch_x;
                let w_y = GRID_TOP_MARGIN + w.grid_row * pitch_y;
                let w_w = w.col_span * cell_w + (w.col_span - 1) * h_gap;
                let w_h = w.row_span * cell_h + (w.row_span - 1) * v_gap;

                if cur_x >= w_x && cur_x <= w_x + w_w && cur_y >= w_y && cur_y <= w_y + w_h {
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
                            w_x - (h_gap / 2) - 2
                        }
                    } else {
                        if w.grid_col + w.col_span >= cols {
                            w_x + w_w + 2
                        } else {
                            w_x + w_w + (h_gap / 2) - 2
                        }
                    };
                    let ind_y = w_y + (icon_sz - line_h) / 2 - 4;

                    return AppDragPreview {
                        valid: true,
                        drag_onto_item: false,
                        drag_target_index: -1,
                        drop_slot: target_app_slot,
                        drop_indicator_visible: true,
                        drop_indicator_x: ind_x as f32,
                        drop_indicator_y: ind_y as f32,
                        drop_indicator_h: line_h as f32,
                        is_free_drop: false,
                        free_drop_col: -1,
                        free_drop_row: -1,
                    };
                }
            }

            // 2. Map cursor to the home screen grid cell directly under the mouse pointer.
            // Center cell hit territory at [cell_left - h_gap/2, cell_left + cell_w + h_gap/2).
            let raw_col = (cur_x - grid_left + h_gap / 2).div_euclid(pitch_x);
            let raw_row = (cur_y - GRID_TOP_MARGIN + v_gap / 2).div_euclid(pitch_y);

            if raw_col < 0 || raw_col >= cols || raw_row < 0 {
                return AppDragPreview {
                    valid: false,
                    drag_onto_item: false,
                    drag_target_index: -1,
                    drop_slot: -1,
                    drop_indicator_visible: false,
                    drop_indicator_x: 0.0,
                    drop_indicator_y: 0.0,
                    drop_indicator_h: line_h as f32,
                    is_free_drop: false,
                    free_drop_col: -1,
                    free_drop_row: -1,
                };
            }

            // Reject if cell overlaps any visible widget
            if widget_cells_overlap_any(&target_ws.widgets, raw_col, raw_row, 1, 1, None) {
                return AppDragPreview {
                    valid: false,
                    drag_onto_item: false,
                    drag_target_index: -1,
                    drop_slot: -1,
                    drop_indicator_visible: false,
                    drop_indicator_x: 0.0,
                    drop_indicator_y: 0.0,
                    drop_indicator_h: line_h as f32,
                    is_free_drop: false,
                    free_drop_col: -1,
                    free_drop_row: -1,
                };
            }

            let app_positions = target_ws.compute_app_grid_positions(cols);
            let item_at_cell_idx = app_positions.iter().position(|&pos| pos == (raw_col, raw_row));

            if let Some(cell_idx) = item_at_cell_idx {
                // If dragging over its own cell on the active workspace
                if ws_delta == 0 && src_idx >= 0 && cell_idx == src_idx as usize {
                    return AppDragPreview {
                        valid: true,
                        drag_onto_item: false,
                        drag_target_index: cell_idx as i32,
                        drop_slot: cell_idx as i32,
                        drop_indicator_visible: false,
                        drop_indicator_x: 0.0,
                        drop_indicator_y: 0.0,
                        drop_indicator_h: line_h as f32,
                        is_free_drop: false,
                        free_drop_col: -1,
                        free_drop_row: -1,
                    };
                }

                let cell_x = grid_left + raw_col * pitch_x;
                let cell_y = GRID_TOP_MARGIN + raw_row * pitch_y;
                let cell_center_x = cell_x + cell_w / 2;
                let cell_center_y = cell_y + icon_sz / 2;
                let dist_x = (cur_x - cell_center_x).abs();
                let dist_y = (cur_y - cell_center_y).abs();
                let group_hit_r = (icon_sz / 3).clamp(22, 38);

                let src_is_group = if ws_delta == 0 && src_idx >= 0 && (src_idx as usize) < target_ws.order.len() {
                    target_ws.order[src_idx as usize].starts_with("group:")
                } else {
                    false
                };

                // Check grouping candidate (only when dropping near center of another item)
                if ws_delta == 0
                    && src_idx >= 0
                    && cell_idx != src_idx as usize
                    && dist_x < group_hit_r
                    && dist_y < group_hit_r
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
                        is_free_drop: false,
                        free_drop_col: -1,
                        free_drop_row: -1,
                    };
                }

                // Insertion candidate: inserting before or after this item
                let (drop_slot, ind_x) = if cur_x < cell_center_x {
                    let x = if raw_col == 0 {
                        cell_x - 6
                    } else {
                        cell_x - (h_gap / 2) - 2
                    };
                    (cell_idx as i32, x)
                } else {
                    let x = if raw_col == cols - 1 {
                        cell_x + cell_w + 2
                    } else {
                        cell_x + cell_w + (h_gap / 2) - 2
                    };
                    ((cell_idx + 1) as i32, x)
                };
                let ind_y = cell_y + (icon_sz - line_h) / 2 - 4;

                return AppDragPreview {
                    valid: true,
                    drag_onto_item: false,
                    drag_target_index: cell_idx as i32,
                    drop_slot,
                    drop_indicator_visible: true,
                    drop_indicator_x: ind_x as f32,
                    drop_indicator_y: ind_y as f32,
                    drop_indicator_h: line_h as f32,
                    is_free_drop: false,
                    free_drop_col: -1,
                    free_drop_row: -1,
                };
            }

            // Cell is empty: allow free placement at this cell
            AppDragPreview {
                valid: true,
                drag_onto_item: false,
                drag_target_index: -1,
                drop_slot: -1,
                drop_indicator_visible: false,
                drop_indicator_x: 0.0,
                drop_indicator_y: 0.0,
                drop_indicator_h: line_h as f32,
                is_free_drop: true,
                free_drop_col: raw_col,
                free_drop_row: raw_row,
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
    {
        let weak = ui.as_weak();
        let cfg_clone = config_arc.clone();
        let cache_clone = ui_cache.clone();
        ui.on_widget_clock_toggle_transparent_bg(move |wid| {
            let Some(ui) = weak.upgrade() else { return };
            let mut cfg = cfg_clone.lock().unwrap();
            if cfg.toggle_clock_transparent_bg(&wid) {
                let mut cache = cache_clone.borrow_mut();
                refresh_widgets_model(&ui, &cfg, &mut cache);
            }
        });
    }
    {
        let weak = ui.as_weak();
        let cfg_clone = config_arc.clone();
        let cache_clone = ui_cache.clone();
        ui.on_widget_clock_set_bg_mode(move |wid, mode| {
            let Some(ui) = weak.upgrade() else { return };
            let mut cfg = cfg_clone.lock().unwrap();
            if cfg.set_clock_bg_mode(&wid, &mode) {
                let mut cache = cache_clone.borrow_mut();
                refresh_widgets_model(&ui, &cfg, &mut cache);
            }
        });
    }
    {
        let weak = ui.as_weak();
        let cfg_clone = config_arc.clone();
        let cache_clone = ui_cache.clone();
        ui.on_widget_clock_cycle_font_family(move |wid, delta| {
            let Some(ui) = weak.upgrade() else { return };
            let mut cfg = cfg_clone.lock().unwrap();
            if cfg.cycle_clock_font_family(&wid, delta).is_some() {
                let mut cache = cache_clone.borrow_mut();
                refresh_widgets_model(&ui, &cfg, &mut cache);
            }
        });
    }
    {
        let weak = ui.as_weak();
        let cfg_clone = config_arc.clone();
        let cache_clone = ui_cache.clone();
        ui.on_widget_clock_set_font_family(move |wid, family| {
            let Some(ui) = weak.upgrade() else { return };
            let mut cfg = cfg_clone.lock().unwrap();
            if cfg.set_clock_font_family(&wid, &family) {
                let mut cache = cache_clone.borrow_mut();
                refresh_widgets_model(&ui, &cfg, &mut cache);
            }
        });
    }
    {
        let weak = ui.as_weak();
        let cfg_clone = config_arc.clone();
        let cache_clone = ui_cache.clone();
        ui.on_widget_clock_set_alignment(move |wid, alignment| {
            let Some(ui) = weak.upgrade() else { return };
            let mut cfg = cfg_clone.lock().unwrap();
            if cfg.set_clock_alignment(&wid, &alignment) {
                let mut cache = cache_clone.borrow_mut();
                refresh_widgets_model(&ui, &cfg, &mut cache);
            }
        });
    }
    {
        let weak = ui.as_weak();
        let cfg_clone = config_arc.clone();
        let cache_clone = ui_cache.clone();
        ui.on_widget_clock_adjust_clock_size(move |wid, delta| {
            let Some(ui) = weak.upgrade() else { return };
            let mut cfg = cfg_clone.lock().unwrap();
            if cfg.adjust_clock_size(&wid, delta) {
                let mut cache = cache_clone.borrow_mut();
                refresh_widgets_model(&ui, &cfg, &mut cache);
            }
        });
    }
    {
        let weak = ui.as_weak();
        let cfg_clone = config_arc.clone();
        let cache_clone = ui_cache.clone();
        ui.on_widget_clock_adjust_date_size(move |wid, delta| {
            let Some(ui) = weak.upgrade() else { return };
            let mut cfg = cfg_clone.lock().unwrap();
            if cfg.adjust_clock_date_size(&wid, delta) {
                let mut cache = cache_clone.borrow_mut();
                refresh_widgets_model(&ui, &cfg, &mut cache);
            }
        });
    }
    {
        let weak = ui.as_weak();
        let cfg_clone = config_arc.clone();
        let cache_clone = ui_cache.clone();
        ui.on_widget_clock_adjust_weekday_size(move |wid, delta| {
            let Some(ui) = weak.upgrade() else { return };
            let mut cfg = cfg_clone.lock().unwrap();
            if cfg.adjust_clock_weekday_size(&wid, delta) {
                let mut cache = cache_clone.borrow_mut();
                refresh_widgets_model(&ui, &cfg, &mut cache);
            }
        });
    }
    {
        let weak = ui.as_weak();
        let cfg_clone = config_arc.clone();
        let cache_clone = ui_cache.clone();
        ui.on_widget_clock_adjust_line_height(move |wid, delta| {
            let Some(ui) = weak.upgrade() else { return };
            let mut cfg = cfg_clone.lock().unwrap();
            if cfg.adjust_clock_line_height(&wid, delta) {
                let mut cache = cache_clone.borrow_mut();
                refresh_widgets_model(&ui, &cfg, &mut cache);
            }
        });
    }
    {
        let weak = ui.as_weak();
        let cfg_clone = config_arc.clone();
        let cache_clone = ui_cache.clone();
        ui.on_widget_clock_adjust_clock_weight(move |wid, delta| {
            let Some(ui) = weak.upgrade() else { return };
            let mut cfg = cfg_clone.lock().unwrap();
            if cfg.adjust_clock_weight(&wid, delta) {
                let mut cache = cache_clone.borrow_mut();
                refresh_widgets_model(&ui, &cfg, &mut cache);
            }
        });
    }
    {
        let weak = ui.as_weak();
        let cfg_clone = config_arc.clone();
        let cache_clone = ui_cache.clone();
        ui.on_widget_clock_adjust_date_weight(move |wid, delta| {
            let Some(ui) = weak.upgrade() else { return };
            let mut cfg = cfg_clone.lock().unwrap();
            if cfg.adjust_clock_date_weight(&wid, delta) {
                let mut cache = cache_clone.borrow_mut();
                refresh_widgets_model(&ui, &cfg, &mut cache);
            }
        });
    }
    {
        let weak = ui.as_weak();
        let cfg_clone = config_arc.clone();
        let cache_clone = ui_cache.clone();
        ui.on_widget_clock_adjust_weekday_weight(move |wid, delta| {
            let Some(ui) = weak.upgrade() else { return };
            let mut cfg = cfg_clone.lock().unwrap();
            if cfg.adjust_clock_weekday_weight(&wid, delta) {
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
        let weak2 = ui.as_weak();
        let cfg_clone2 = config_arc.clone();
        let cache_clone2 = cache_clone.clone();
        ui.on_widget_image_set_transform(move |wid, zoom, ox, oy| {
            let Some(ui) = weak2.upgrade() else { return };
            let mut cfg = cfg_clone2.lock().unwrap();
            if cfg.set_widget_image_cover_transform(&wid, zoom, ox, oy) {
                let mut cache = cache_clone2.borrow_mut();
                refresh_widgets_model(&ui, &cfg, &mut cache);
            }
        });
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
    {
        let weak = ui.as_weak();
        let cfg_clone = config_arc.clone();
        let cache_clone = ui_cache.clone();
        ui.on_widget_sticky_cycle_note(move |wid, delta| {
            let Some(ui) = weak.upgrade() else { return };
            let mut cfg = cfg_clone.lock().unwrap();
            if cfg.cycle_sticky_note(&wid, delta > 0) {
                let mut cache = cache_clone.borrow_mut();
                refresh_widgets_model(&ui, &cfg, &mut cache);
            }
        });
    }
    {
        let weak = ui.as_weak();
        let cfg_clone = config_arc.clone();
        let cache_clone = ui_cache.clone();
        ui.on_widget_sticky_update_line_text(move |wid, lid, text| {
            let Some(ui) = weak.upgrade() else { return };
            let mut cfg = cfg_clone.lock().unwrap();
            if let Some(structural_change) = cfg.update_sticky_line_text_structural(&wid, &lid, &text, false) {
                if structural_change {
                    let _ = config::save(&cfg);
                    let mut cache = cache_clone.borrow_mut();
                    refresh_widgets_model(&ui, &cfg, &mut cache);
                }
                // Normal text keystrokes update in-place without destroying the TextInput component!
            }
        });
    }
    {
        let weak = ui.as_weak();
        let cfg_clone = config_arc.clone();
        let cache_clone = ui_cache.clone();
        ui.on_widget_sticky_toggle_line_check(move |wid, lid| {
            let Some(ui) = weak.upgrade() else { return };
            let mut cfg = cfg_clone.lock().unwrap();
            if cfg.toggle_sticky_line_check(&wid, &lid) {
                let mut cache = cache_clone.borrow_mut();
                refresh_widgets_model(&ui, &cfg, &mut cache);
            }
        });
    }
    {
        let weak = ui.as_weak();
        let cfg_clone = config_arc.clone();
        let cache_clone = ui_cache.clone();
        ui.on_widget_sticky_insert_line(move |wid, after_lid, ltype| {
            let Some(ui) = weak.upgrade() else { return slint::SharedString::default() };
            let mut cfg = cfg_clone.lock().unwrap();
            if let Some(new_id) = cfg.insert_sticky_line(&wid, &after_lid, &ltype) {
                let mut cache = cache_clone.borrow_mut();
                refresh_widgets_model(&ui, &cfg, &mut cache);
                slint::SharedString::from(new_id)
            } else {
                slint::SharedString::default()
            }
        });
    }
    {
        let weak = ui.as_weak();
        let cfg_clone = config_arc.clone();
        let cache_clone = ui_cache.clone();
        ui.on_widget_sticky_delete_line(move |wid, lid| {
            let Some(ui) = weak.upgrade() else { return slint::SharedString::default() };
            let mut cfg = cfg_clone.lock().unwrap();
            if let Some(prev_id) = cfg.delete_sticky_line_with_prev(&wid, &lid) {
                let mut cache = cache_clone.borrow_mut();
                refresh_widgets_model(&ui, &cfg, &mut cache);
                slint::SharedString::from(prev_id)
            } else {
                slint::SharedString::default()
            }
        });
    }
    {
        let weak = ui.as_weak();
        let cfg_clone = config_arc.clone();
        let cache_clone = ui_cache.clone();
        ui.on_widget_sticky_set_line_format(move |wid, lid, format_mode| {
            let Some(ui) = weak.upgrade() else { return };
            let mut cfg = cfg_clone.lock().unwrap();
            if cfg.set_sticky_line_format(&wid, &lid, &format_mode) {
                let mut cache = cache_clone.borrow_mut();
                refresh_widgets_model(&ui, &cfg, &mut cache);
            }
        });
    }
    {
        let weak = ui.as_weak();
        let cfg_clone = config_arc.clone();
        let cache_clone = ui_cache.clone();
        ui.on_widget_sticky_set_line_format_range(move |wid, lid, format, s, e| {
            let Some(ui) = weak.upgrade() else { return };
            let mut cfg = cfg_clone.lock().unwrap();
            if cfg.set_sticky_line_format_range(&wid, &lid, &format, s, e) {
                let _ = config::save(&cfg);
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

    // Free Item Extraction from Group Folder Modal directly to Empty Grid Cell
    {
        let weak = ui.as_weak();
        let cfg_clone = config_arc.clone();
        let cache_clone = ui_cache.clone();
        ui.on_extract_app_from_group_to_cell(move |app_id, col, row| {
            let Some(ui) = weak.upgrade() else { return };
            let mut cfg = cfg_clone.lock().unwrap();
            let cols = cfg.effective_columns();
            if cfg.extract_app_from_group_to_cell(&app_id, col, row, cols) {
                let mut cache = cache_clone.borrow_mut();
                cache.last_user_activity = Some(Instant::now());
                cache.invalidate_workspace(&cfg.active_workspace_id.clone());
                refresh_grid_model(&ui, &cfg, &mut cache);
                refresh_widgets_model(&ui, &cfg, &mut cache);
            }
        });
    }

    // Music Controller Widget Callbacks
    {
        let weak = ui.as_weak();
        let cfg_clone = config_arc.clone();
        let cache_clone = ui_cache.clone();
        ui.on_widget_music_play_pause(move |wid| {
            let Some(ui) = weak.upgrade() else { return };
            let target_id = {
                let cfg = cfg_clone.lock().unwrap();
                cfg.find_widget(&wid)
                    .map(|w| w.music_config.selected_session_id.clone())
                    .unwrap_or_default()
            };
            music::media_play_pause(&target_id);
            music::refresh_media_now(&target_id);
            let cfg = cfg_clone.lock().unwrap();
            let mut cache = cache_clone.borrow_mut();
            cache.last_user_activity = Some(Instant::now());
            refresh_widgets_model(&ui, &cfg, &mut cache);
        });
    }
    {
        let weak = ui.as_weak();
        let cfg_clone = config_arc.clone();
        let cache_clone = ui_cache.clone();
        ui.on_widget_music_next(move |wid| {
            let Some(ui) = weak.upgrade() else { return };
            let target_id = {
                let cfg = cfg_clone.lock().unwrap();
                cfg.find_widget(&wid)
                    .map(|w| w.music_config.selected_session_id.clone())
                    .unwrap_or_default()
            };
            music::media_skip_next(&target_id);
            music::refresh_media_now(&target_id);
            let cfg = cfg_clone.lock().unwrap();
            let mut cache = cache_clone.borrow_mut();
            cache.last_user_activity = Some(Instant::now());
            refresh_widgets_model(&ui, &cfg, &mut cache);
        });
    }
    {
        let weak = ui.as_weak();
        let cfg_clone = config_arc.clone();
        let cache_clone = ui_cache.clone();
        ui.on_widget_music_prev(move |wid| {
            let Some(ui) = weak.upgrade() else { return };
            let target_id = {
                let cfg = cfg_clone.lock().unwrap();
                cfg.find_widget(&wid)
                    .map(|w| w.music_config.selected_session_id.clone())
                    .unwrap_or_default()
            };
            music::media_skip_prev(&target_id);
            music::refresh_media_now(&target_id);
            let cfg = cfg_clone.lock().unwrap();
            let mut cache = cache_clone.borrow_mut();
            cache.last_user_activity = Some(Instant::now());
            refresh_widgets_model(&ui, &cfg, &mut cache);
        });
    }
    {
        let weak = ui.as_weak();
        let cfg_clone = config_arc.clone();
        let cache_clone = ui_cache.clone();
        ui.on_widget_music_cycle_session(move |wid| {
            let Some(ui) = weak.upgrade() else { return };
            let mut cfg = cfg_clone.lock().unwrap();
            if cfg.cycle_music_session(&wid, 1) {
                if let Some(w) = cfg.widgets.iter().find(|w| w.id == wid.as_str()) {
                    cfg.notch.selected_media_session_id = w.music_config.selected_session_id.clone();
                }
                let mut cache = cache_clone.borrow_mut();
                cache.last_user_activity = Some(Instant::now());
                refresh_widgets_model(&ui, &cfg, &mut cache);
            }
        });
    }

    // System Monitor Widget Callbacks
    {
        let weak = ui.as_weak();
        let cfg_clone = config_arc.clone();
        let cache_clone = ui_cache.clone();
        ui.on_widget_sysmon_adjust_refresh(move |wid, delta| {
            let Some(ui) = weak.upgrade() else { return };
            let mut cfg = cfg_clone.lock().unwrap();
            if cfg.adjust_sysmon_refresh(&wid, delta) {
                let mut cache = cache_clone.borrow_mut();
                cache.last_user_activity = Some(Instant::now());
                refresh_widgets_model(&ui, &cfg, &mut cache);
            }
        });
    }

    // AI Agent Monitor Widget Callbacks
    {
        let weak = ui.as_weak();
        let cfg_clone = config_arc.clone();
        let cache_clone = ui_cache.clone();

        let weak_dism = weak.clone();
        let cfg_dism = cfg_clone.clone();
        let cache_dism = cache_clone.clone();
        ui.on_widget_ai_dismiss_session(move |sid| {
            let Some(ui) = weak_dism.upgrade() else { return };
            ai_monitor::dismiss_session(&sid);
            let cfg = cfg_dism.lock().unwrap();
            let mut cache = cache_dism.borrow_mut();
            cache.last_user_activity = Some(Instant::now());
            refresh_widgets_model(&ui, &cfg, &mut cache);
        });

        let weak_toggle = weak.clone();
        let cfg_toggle = cfg_clone.clone();
        let cache_toggle = cache_clone.clone();
        ui.on_widget_ai_toggle_provider(move |wid, pid| {
            let Some(ui) = weak_toggle.upgrade() else { return };
            let mut cfg = cfg_toggle.lock().unwrap();
            if cfg.toggle_ai_monitor_provider(&wid, &pid) {
                let mut cache = cache_toggle.borrow_mut();
                cache.last_user_activity = Some(Instant::now());
                refresh_widgets_model(&ui, &cfg, &mut cache);
            }
        });

        ui.on_widget_ai_open_session(move |sid| {
            ai_monitor::open_session(&sid);
        });

        let weak_set = weak.clone();
        let cfg_set = cfg_clone.clone();
        let cache_set = cache_clone.clone();
        ui.on_widget_ai_toggle_settings(move |wid| {
            let Some(ui) = weak_set.upgrade() else { return };
            let mut cfg = cfg_set.lock().unwrap();
            if cfg.toggle_ai_monitor_settings(&wid) {
                let mut cache = cache_set.borrow_mut();
                cache.last_user_activity = Some(Instant::now());
                refresh_widgets_model(&ui, &cfg, &mut cache);
            }
        });

        let weak_inst = weak.clone();
        let cfg_inst = cfg_clone.clone();
        let cache_inst = cache_clone.clone();
        ui.on_widget_ai_install_claude_hook(move |_wid| {
            let Some(ui) = weak_inst.upgrade() else { return };
            if let Err(e) = ai_monitor::install_claude_hook() {
                log!("ai_monitor: failed to install Claude hook: {e}");
            }
            ai_monitor::mark_dirty();
            let cfg = cfg_inst.lock().unwrap();
            let mut cache = cache_inst.borrow_mut();
            refresh_widgets_model(&ui, &cfg, &mut cache);
        });

        let weak_uninst = weak.clone();
        let cfg_uninst = cfg_clone.clone();
        let cache_uninst = cache_clone.clone();
        ui.on_widget_ai_uninstall_claude_hook(move |_wid| {
            let Some(ui) = weak_uninst.upgrade() else { return };
            if let Err(e) = ai_monitor::uninstall_claude_hook() {
                log!("ai_monitor: failed to uninstall Claude hook: {e}");
            }
            ai_monitor::mark_dirty();
            let cfg = cfg_uninst.lock().unwrap();
            let mut cache = cache_uninst.borrow_mut();
            refresh_widgets_model(&ui, &cfg, &mut cache);
        });

        let weak_agy_inst = weak.clone();
        let cfg_agy_inst = cfg_clone.clone();
        let cache_agy_inst = cache_clone.clone();
        ui.on_widget_ai_install_agy_hook(move |_wid| {
            let Some(ui) = weak_agy_inst.upgrade() else { return };
            if let Err(e) = ai_monitor::install_agy_hook() {
                log!("ai_monitor: failed to install Antigravity (agy) hook: {e}");
            }
            ai_monitor::mark_dirty();
            let cfg = cfg_agy_inst.lock().unwrap();
            let mut cache = cache_agy_inst.borrow_mut();
            refresh_widgets_model(&ui, &cfg, &mut cache);
        });

        let weak_agy_uninst = weak.clone();
        let cfg_agy_uninst = cfg_clone.clone();
        let cache_agy_uninst = cache_clone.clone();
        ui.on_widget_ai_uninstall_agy_hook(move |_wid| {
            let Some(ui) = weak_agy_uninst.upgrade() else { return };
            if let Err(e) = ai_monitor::uninstall_agy_hook() {
                log!("ai_monitor: failed to uninstall Antigravity (agy) hook: {e}");
            }
            ai_monitor::mark_dirty();
            let cfg = cfg_agy_uninst.lock().unwrap();
            let mut cache = cache_agy_uninst.borrow_mut();
            refresh_widgets_model(&ui, &cfg, &mut cache);
        });

        let weak_test = weak.clone();
        let cfg_test = cfg_clone.clone();
        let cache_test = cache_clone.clone();
        ui.on_widget_ai_send_test_event(move |_wid| {
            let Some(ui) = weak_test.upgrade() else { return };
            ai_monitor::inject_test_attention_session();
            ai_monitor::mark_dirty();
            let cfg = cfg_test.lock().unwrap();
            let mut cache = cache_test.borrow_mut();
            refresh_widgets_model(&ui, &cfg, &mut cache);
        });
    }

    // Orbit Desktop Settings Callbacks (True Glass Theme, Global Font, Grid Size, Notch & System)
    {
        let weak = ui.as_weak();
        let cfg_clone = config_arc.clone();
        let cache_clone = ui_cache.clone();
        ui.on_settings_set_theme_style(move |style| {
            let Some(ui) = weak.upgrade() else { return };
            let mut cfg = cfg_clone.lock().unwrap();
            cfg.settings.theme_style = style.to_string();
            cfg.settings.normalize();
            cfg.flush_save();
            let mut cache = cache_clone.borrow_mut();
            refresh_grid_model(&ui, &cfg, &mut cache);
        });
    }
    {
        let weak = ui.as_weak();
        let cfg_clone = config_arc.clone();
        let cache_clone = ui_cache.clone();
        ui.on_settings_set_accent_color(move |accent| {
            let Some(ui) = weak.upgrade() else { return };
            let mut cfg = cfg_clone.lock().unwrap();
            cfg.settings.accent_color = accent.to_string();
            cfg.settings.normalize();
            cfg.flush_save();
            let mut cache = cache_clone.borrow_mut();
            refresh_grid_model(&ui, &cfg, &mut cache);
        });
    }
    {
        let weak = ui.as_weak();
        let cfg_clone = config_arc.clone();
        let cache_clone = ui_cache.clone();
        ui.on_settings_set_glass_opacity(move |opacity| {
            let Some(ui) = weak.upgrade() else { return };
            let mut cfg = cfg_clone.lock().unwrap();
            cfg.settings.glass_opacity = opacity.clamp(10, 95);
            cfg.flush_save();
            let mut cache = cache_clone.borrow_mut();
            refresh_grid_model(&ui, &cfg, &mut cache);
        });
    }
    {
        let weak = ui.as_weak();
        let cfg_clone = config_arc.clone();
        let cache_clone = ui_cache.clone();
        ui.on_settings_set_glass_blur_radius(move |radius| {
            let Some(ui) = weak.upgrade() else { return };
            let mut cfg = cfg_clone.lock().unwrap();
            cfg.settings.glass_blur_radius = radius.clamp(0, 36);
            cfg.flush_save();
            let mut cache = cache_clone.borrow_mut();
            refresh_grid_model(&ui, &cfg, &mut cache);
            wake_backdrop_blur_worker();
        });
    }
    {
        let weak = ui.as_weak();
        let cfg_clone = config_arc.clone();
        let cache_clone = ui_cache.clone();
        ui.on_settings_toggle_apply_theme_to_widgets(move || {
            let Some(ui) = weak.upgrade() else { return };
            let mut cfg = cfg_clone.lock().unwrap();
            cfg.settings.apply_theme_to_widgets = !cfg.settings.apply_theme_to_widgets;
            cfg.flush_save();
            let mut cache = cache_clone.borrow_mut();
            refresh_grid_model(&ui, &cfg, &mut cache);
        });
    }
    {
        let weak = ui.as_weak();
        let cfg_clone = config_arc.clone();
        let cache_clone = ui_cache.clone();
        ui.on_settings_set_app_tile_style(move |style| {
            let Some(ui) = weak.upgrade() else { return };
            let mut cfg = cfg_clone.lock().unwrap();
            cfg.settings.app_tile_style = style.to_string();
            cfg.settings.normalize();
            cfg.flush_save();
            let mut cache = cache_clone.borrow_mut();
            refresh_grid_model(&ui, &cfg, &mut cache);
        });
    }
    {
        let weak = ui.as_weak();
        let cfg_clone = config_arc.clone();
        let cache_clone = ui_cache.clone();
        ui.on_settings_set_app_tile_opacity(move |opacity| {
            let Some(ui) = weak.upgrade() else { return };
            let mut cfg = cfg_clone.lock().unwrap();
            cfg.settings.app_tile_opacity = opacity.clamp(10, 95);
            cfg.flush_save();
            let mut cache = cache_clone.borrow_mut();
            refresh_grid_model(&ui, &cfg, &mut cache);
        });
    }
    {
        let weak = ui.as_weak();
        let cfg_clone = config_arc.clone();
        let cache_clone = ui_cache.clone();
        ui.on_settings_toggle_app_tile_blur(move || {
            let Some(ui) = weak.upgrade() else { return };
            let mut cfg = cfg_clone.lock().unwrap();
            cfg.settings.app_tile_blur = !cfg.settings.app_tile_blur;
            cfg.flush_save();
            let mut cache = cache_clone.borrow_mut();
            refresh_grid_model(&ui, &cfg, &mut cache);
        });
    }
    {
        let weak = ui.as_weak();
        let cfg_clone = config_arc.clone();
        let cache_clone = ui_cache.clone();
        ui.on_settings_set_global_font(move |fam| {
            let Some(ui) = weak.upgrade() else { return };
            let mut cfg = cfg_clone.lock().unwrap();
            let trimmed = fam.trim();
            if !trimmed.is_empty() {
                cfg.settings.global_font_family = trimmed.to_string();
                cfg.flush_save();
                let mut cache = cache_clone.borrow_mut();
                refresh_grid_model(&ui, &cfg, &mut cache);
            }
        });
    }
    {
        let weak = ui.as_weak();
        let cfg_clone = config_arc.clone();
        let cache_clone = ui_cache.clone();
        ui.on_settings_apply_font_to_clocks(move || {
            let Some(ui) = weak.upgrade() else { return };
            let mut cfg = cfg_clone.lock().unwrap();
            let fam = cfg.settings.global_font_family.clone();
            for ws in &mut cfg.workspaces {
                for w in &mut ws.widgets {
                    if w.widget_type == WidgetType::Clock {
                        w.clock_config.font_family = fam.clone();
                    }
                }
            }
            for w in &mut cfg.widgets {
                if w.widget_type == WidgetType::Clock {
                    w.clock_config.font_family = fam.clone();
                }
            }
            cfg.flush_save();
            let mut cache = cache_clone.borrow_mut();
            cache.workspace_widgets_models.clear();
            refresh_grid_model(&ui, &cfg, &mut cache);
        });
    }
    {
        let weak = ui.as_weak();
        let cfg_clone = config_arc.clone();
        let cache_clone = ui_cache.clone();
        ui.on_settings_set_app_label_size(move |sz| {
            let Some(ui) = weak.upgrade() else { return };
            let mut cfg = cfg_clone.lock().unwrap();
            cfg.settings.app_label_size = sz.clamp(10, 16);
            cfg.flush_save();
            let mut cache = cache_clone.borrow_mut();
            refresh_grid_model(&ui, &cfg, &mut cache);
        });
    }
    {
        let weak = ui.as_weak();
        let cfg_clone = config_arc.clone();
        let cache_clone = ui_cache.clone();
        ui.on_settings_toggle_show_app_labels(move || {
            let Some(ui) = weak.upgrade() else { return };
            let mut cfg = cfg_clone.lock().unwrap();
            cfg.settings.show_app_labels = !cfg.settings.show_app_labels;
            cfg.flush_save();
            let mut cache = cache_clone.borrow_mut();
            refresh_grid_model(&ui, &cfg, &mut cache);
        });
    }
    {
        let weak = ui.as_weak();
        let cfg_clone = config_arc.clone();
        let cache_clone = ui_cache.clone();
        ui.on_settings_set_grid_columns(move |cols| {
            let Some(ui) = weak.upgrade() else { return };
            let (sw, _) = current_screen_and_columns(&ui);
            let mut cfg = cfg_clone.lock().unwrap();
            cfg.active_screen_w = sw;
            cfg.settings.custom_grid_columns = if cols <= 0 { 0 } else { cols.clamp(4, 12) };
            cfg.apply_grid_settings_and_reflow();
            let mut cache = cache_clone.borrow_mut();
            cache.workspace_models.clear();
            cache.workspace_widgets_models.clear();
            refresh_grid_model(&ui, &cfg, &mut cache);
        });
    }
    {
        let weak = ui.as_weak();
        let cfg_clone = config_arc.clone();
        let cache_clone = ui_cache.clone();
        ui.on_settings_set_icon_size(move |sz| {
            let Some(ui) = weak.upgrade() else { return };
            let (sw, _) = current_screen_and_columns(&ui);
            let mut cfg = cfg_clone.lock().unwrap();
            cfg.active_screen_w = sw;
            cfg.settings.icon_size = sz.clamp(56, 120);
            cfg.apply_grid_settings_and_reflow();
            let mut cache = cache_clone.borrow_mut();
            cache.workspace_models.clear();
            cache.workspace_widgets_models.clear();
            refresh_grid_model(&ui, &cfg, &mut cache);
        });
    }
    {
        let weak = ui.as_weak();
        let cfg_clone = config_arc.clone();
        let cache_clone = ui_cache.clone();
        ui.on_settings_set_grid_h_gap(move |hg| {
            let Some(ui) = weak.upgrade() else { return };
            let (sw, _) = current_screen_and_columns(&ui);
            let mut cfg = cfg_clone.lock().unwrap();
            cfg.active_screen_w = sw;
            cfg.settings.grid_h_gap = hg.clamp(20, 96);
            cfg.apply_grid_settings_and_reflow();
            let mut cache = cache_clone.borrow_mut();
            cache.workspace_models.clear();
            cache.workspace_widgets_models.clear();
            refresh_grid_model(&ui, &cfg, &mut cache);
        });
    }
    {
        let weak = ui.as_weak();
        let cfg_clone = config_arc.clone();
        let cache_clone = ui_cache.clone();
        ui.on_settings_set_grid_v_gap(move |vg| {
            let Some(ui) = weak.upgrade() else { return };
            let (sw, _) = current_screen_and_columns(&ui);
            let mut cfg = cfg_clone.lock().unwrap();
            cfg.active_screen_w = sw;
            cfg.settings.grid_v_gap = vg.clamp(16, 80);
            cfg.apply_grid_settings_and_reflow();
            let mut cache = cache_clone.borrow_mut();
            cache.workspace_models.clear();
            cache.workspace_widgets_models.clear();
            refresh_grid_model(&ui, &cfg, &mut cache);
        });
    }
    {
        let weak = ui.as_weak();
        let cfg_clone = config_arc.clone();
        let cache_clone = ui_cache.clone();
        ui.on_settings_toggle_notch_enabled(move || {
            let Some(ui) = weak.upgrade() else { return };
            let mut cfg = cfg_clone.lock().unwrap();
            cfg.notch.enabled = !cfg.notch.enabled;
            ai_monitor::set_notch_enabled(cfg.notch.enabled);
            notch_window::set_visible(cfg.notch.enabled);
            cfg.flush_save();
            let mut cache = cache_clone.borrow_mut();
            refresh_grid_model(&ui, &cfg, &mut cache);
        });
    }
    {
        let weak = ui.as_weak();
        let cfg_clone = config_arc.clone();
        let cache_clone = ui_cache.clone();
        ui.on_settings_toggle_notch_24h(move || {
            let Some(ui) = weak.upgrade() else { return };
            let mut cfg = cfg_clone.lock().unwrap();
            cfg.notch.use_24h = !cfg.notch.use_24h;
            cfg.flush_save();
            let mut cache = cache_clone.borrow_mut();
            refresh_grid_model(&ui, &cfg, &mut cache);
        });
    }
    {
        let weak = ui.as_weak();
        let cfg_clone = config_arc.clone();
        let cache_clone = ui_cache.clone();
        ui.on_settings_toggle_notch_weekday(move || {
            let Some(ui) = weak.upgrade() else { return };
            let mut cfg = cfg_clone.lock().unwrap();
            cfg.notch.show_weekday = !cfg.notch.show_weekday;
            cfg.flush_save();
            let mut cache = cache_clone.borrow_mut();
            refresh_grid_model(&ui, &cfg, &mut cache);
        });
    }
    {
        let weak = ui.as_weak();
        let cfg_clone = config_arc.clone();
        let cache_clone = ui_cache.clone();
        ui.on_settings_toggle_dock_enabled(move || {
            let Some(ui) = weak.upgrade() else { return };
            let mut cfg = cfg_clone.lock().unwrap();
            let next = !cfg.dock.enabled;
            cfg.set_dock_enabled(next);
            let mut cache = cache_clone.borrow_mut();
            refresh_grid_model(&ui, &cfg, &mut cache);
        });
    }
    {
        let weak = ui.as_weak();
        let cfg_clone = config_arc.clone();
        let cache_clone = ui_cache.clone();
        ui.on_settings_set_dock_position(move |pos_str| {
            let Some(ui) = weak.upgrade() else { return };
            if let Some(pos) = DockPosition::from_str(&pos_str) {
                let mut cfg = cfg_clone.lock().unwrap();
                cfg.set_dock_position(pos);
                let mut cache = cache_clone.borrow_mut();
                refresh_grid_model(&ui, &cfg, &mut cache);
            }
        });
    }
    {
        let weak = ui.as_weak();
        let cfg_clone = config_arc.clone();
        let cache_clone = ui_cache.clone();
        ui.on_settings_toggle_autostart(move || {
            let Some(ui) = weak.upgrade() else { return };
            let mut cfg = cfg_clone.lock().unwrap();
            cfg.settings.autostart_enabled = !cfg.settings.autostart_enabled;
            if cfg.settings.autostart_enabled {
                let _ = autostart::enable();
            } else {
                let _ = autostart::disable();
            }
            cfg.flush_save();
            let mut cache = cache_clone.borrow_mut();
            refresh_grid_model(&ui, &cfg, &mut cache);
        });
    }
    {
        let weak = ui.as_weak();
        let cfg_clone = config_arc.clone();
        let cache_clone = ui_cache.clone();
        ui.on_settings_reset_defaults(move || {
            let Some(ui) = weak.upgrade() else { return };
            let (sw, _) = current_screen_and_columns(&ui);
            let mut cfg = cfg_clone.lock().unwrap();
            cfg.active_screen_w = sw;
            cfg.settings = config::DesktopSettings::default();
            let _ = autostart::enable();
            cfg.apply_grid_settings_and_reflow();
            let mut cache = cache_clone.borrow_mut();
            cache.workspace_models.clear();
            cache.workspace_widgets_models.clear();
            refresh_grid_model(&ui, &cfg, &mut cache);
        });
    }

    // Lightweight 1-second Widget Lifecycle Timer:
    // - Flushes debounced Sticky Notes edits after 600ms of typing inactivity.
    // - Advances active workspace Image slideshows when enabled.
    // - Updates active workspace Clock widgets ONLY when displayed time/date string changes.
    // Taskbar tracking for the persistent dock: an auto-hide taskbar slides over
    // the launcher (its work area spans the whole monitor), so the overlap is
    // polled and pushed to the UI. Properties are only written when they change.
    let _taskbar_timer = {
        let timer = Timer::default();
        let weak = ui.as_weak();
        let mut last = [i32::MIN; 4];
        timer.start(TimerMode::Repeated, Duration::from_millis(100), move || {
            let Some(ui) = weak.upgrade() else { return };
            let overlap = desktop::taskbar_overlap();
            if overlap == last {
                return;
            }
            last = overlap;
            let scale = ui.window().scale_factor().max(0.5);
            let [top, right, bottom, left] = overlap.map(|v| v as f32 / scale);
            ui.set_taskbar_inset_top(top);
            ui.set_taskbar_inset_right(right);
            ui.set_taskbar_inset_bottom(bottom);
            ui.set_taskbar_inset_left(left);
        });
        timer
    };

    // Geometry self-heal. When the DPI scale changes but the physical window
    // rect stays the same (the subclass pins it to the work area), Windows
    // sends no WM_SIZE, and Slint's winit backend only updates the scale
    // factor without resizing the layout. The UI then renders at
    // `old_logical_size * new_scale`, e.g. 80% of the screen after a
    // 125% -> 100% change. A display-mode change shortly after logon
    // (autostart) can likewise leave the HWND at a stale size. Poll both and
    // resync Slint when they disagree.
    let _geometry_timer = {
        let timer = Timer::default();
        let weak = ui.as_weak();
        let cfg_clone = config_arc.clone();
        let cache_clone = ui_cache.clone();
        let mut last_synced: Option<(u32, u32, u32)> = None;
        timer.start(TimerMode::Repeated, Duration::from_millis(1000), move || {
            let Some(ui) = weak.upgrade() else { return };
            desktop::ensure_geometry();
            let Some((pw, ph, dpi_scale)) = desktop::window_metrics() else { return };
            if pw < 100 || ph < 100 {
                return;
            }
            let window = ui.window();
            if (window.scale_factor() - dpi_scale).abs() > 0.001 {
                log!("window: scale factor {} -> {dpi_scale} (resync)", window.scale_factor());
                window.dispatch_event(slint::platform::WindowEvent::ScaleFactorChanged { scale_factor: dpi_scale });
            }
            let scale = window.scale_factor().max(0.5);
            let key = (pw, ph, scale.to_bits());
            if last_synced == Some(key) {
                return;
            }
            let first = last_synced.is_none();
            last_synced = Some(key);
            if !first {
                log!("window: geometry resync to {pw}x{ph} @ {scale}");
            }
            window.dispatch_event(slint::platform::WindowEvent::Resized {
                size: slint::LogicalSize::new(pw as f32 / scale, ph as f32 / scale),
            });
            if !first {
                let mut cfg = cfg_clone.lock().unwrap();
                cfg.active_screen_w = pw as i32;
                cfg.active_columns = compute_grid_columns(pw as i32);
                let mut cache = cache_clone.borrow_mut();
                refresh_grid_model(&ui, &cfg, &mut cache);
            }
        });
        timer
    };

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

            // Memory telemetry: one line every 10 minutes, so growth can be
            // correlated with what was happening (games, idle, sessions).
            cache.mem_log_ticks = cache.mem_log_ticks.wrapping_add(1);
            if cache.mem_log_ticks == 5 || cache.mem_log_ticks % 60 == 0 {
                desktop::trim_working_set();
            }
            if cache.mem_log_ticks % 600 == 1 {
                log_memory_usage(cache.mem_log_ticks / 60);
            }

            // Nobody can see the desktop (fullscreen game / presentation,
            // locked session): skip the clock / sysmon / music / AI refreshes
            // so nothing re-renders behind it. The signatures differ once the
            // desktop is back, which refreshes everything in one go.
            let obscured = desktop::desktop_obscured();
            if obscured != cache.desktop_obscured {
                cache.desktop_obscured = obscured;
                log!("widgets: desktop {}", if obscured { "obscured, pausing refreshes" } else { "visible, resuming refreshes" });
                if obscured {
                    desktop::trim_working_set();
                }
            }
            if obscured {
                return;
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

            // 3. Check active workspace Music & System Monitor widgets
            let mut has_active_music = false;
            let mut has_active_sysmon = false;
            let mut sysmon_interval = 1i32;

            for w in &cfg.widgets {
                if !w.visible {
                    continue;
                }
                if w.widget_type == WidgetType::Music {
                    has_active_music = true;
                } else if w.widget_type == WidgetType::SystemMonitor {
                    has_active_sysmon = true;
                    sysmon_interval = sysmon_interval.min(w.system_monitor_config.refresh_interval_secs);
                }
            }

            if has_active_music {
                let track = music::get_current_media_track("");
                let track_sig = format!("{}:{}:{}:{}", track.title, track.artist, track.is_playing, track.session_count);
                if track_sig != cache.last_music_signature {
                    cache.last_music_signature = track_sig;
                    needs_ui_refresh = true;
                }
            }

            if has_active_sysmon {
                cache.sysmon_ticks = cache.sysmon_ticks.wrapping_add(1);
                if cache.sysmon_ticks % (sysmon_interval.max(1) as u64) == 0 {
                    needs_ui_refresh = true;
                }
            }

            // 4. Check active workspace AI Agent Monitor widgets
            let mut has_active_ai = false;
            let mut has_ai_settings_open = false;
            for w in &cfg.widgets {
                if !w.visible {
                    continue;
                }
                if w.widget_type == WidgetType::AiAgentMonitor {
                    has_active_ai = true;
                    if w.ai_monitor_config.show_settings {
                        has_ai_settings_open = true;
                    }
                }
            }

            if has_active_ai {
                let ai_dirty = ai_monitor::check_and_clear_dirty();
                let svc = ai_monitor::get_service();
                let guard = svc.lock().unwrap();
                let has_active_sess = guard.sessions.values().any(|s| s.status != ai_monitor::AgentStatus::Completed);
                drop(guard);
                // Usage meter text ("resets in", "updated ago") changes per minute.
                let usage_sig: Vec<(String, u64)> = ai_monitor::all_usage()
                    .into_iter()
                    .map(|u| (u.provider_id, u.updated_at))
                    .collect();
                let usage_minute = if usage_sig.is_empty() { 0 } else { now_minute() };
                let svc = ai_monitor::get_service();
                let guard = svc.lock().unwrap();
                let current_sig = format!(
                    "{}:{}:{}:{:?}:{}",
                    guard.sessions.len(),
                    guard.notified_requests.len(),
                    has_active_sess,
                    usage_sig,
                    usage_minute
                );
                drop(guard);

                // When settings are open, never let periodic session timer reset user's scroll position
                if !has_ai_settings_open && (ai_dirty || current_sig != cache.last_ai_signature || (has_active_sess && cache.sysmon_ticks % 5 == 0)) {
                    cache.last_ai_signature = current_sig;
                    needs_ui_refresh = true;
                }
            }

            // Only rebuild active workspace widget model when clock text changed, slideshow stepped,
            // or music/sysmon metrics changed, and never while the user is actively typing inside a Sticky Note,
            // dragging/resizing a widget, or viewing/scrolling AI Monitor settings!
            if needs_ui_refresh && !cache.dirty_autosave && !has_ai_settings_open && !ui.get_is_widget_dragging() && !ui.get_is_widget_resizing() {
                cache.last_user_activity = Some(Instant::now());
                refresh_widgets_model(&ui, &cfg, &mut cache);
            }
        });
        timer
    };

    // Initialize Orbit Dynamic Notch persistent top-center overlay
    let _notch_handles = match setup_dynamic_notch(config_arc.clone()) {
        Ok(h) => Some(h),
        Err(e) => {
            log!("notch: failed to initialize Dynamic Notch: {e}");
            None
        }
    };

    // Initialize Orbit Windows System Tray icon (with Show Notch, Restart, Exit)
    tray::start();

    ui.run()?;
    notch_quick::stop_alert_sound();
    tray::shutdown();
    log!("=== Orbit ui.run() finished ===");

    // Ensure any pending debounced edits are safely flushed on exit
    {
        let mut cfg = config_arc.lock().unwrap();
        cfg.flush_save();
    }

    // Stop AI monitor HTTP listener so a restarted instance can re-bind port 28842
    ai_monitor::shutdown_service();

    // Release single-instance mutex before spawning restarted instance
    unsafe {
        let _ = CloseHandle(single_instance_mutex);
    }

    if tray::is_restart_requested() {
        if let Ok(exe) = std::env::current_exe() {
            log!("tray: spawning restarted Orbit instance: {}", exe.display());
            let _ = std::process::Command::new(exe)
                .arg("--restarting")
                .spawn();
        }
    }
    Ok(())
}

/// Grid rectangle for an edge / corner resize: the edges opposite to the
/// dragged ones stay anchored. `col_span == -1` marks an invalid rectangle
/// (out of bounds or overlapping another widget); the UI then keeps the last
/// valid preview.
fn resolve_widget_resize(
    widgets: &[WidgetRecord],
    widget_id: &str,
    dir_x: i32,
    dir_y: i32,
    new_w: i32,
    new_h: i32,
    columns: i32,
) -> WidgetPlacementPreview {
    let invalid = WidgetPlacementPreview { grid_col: 0, grid_row: 0, col_span: -1, row_span: -1 };
    let cols = widgets::clamp_columns(columns);
    let Some(w) = widgets.iter().find(|w| w.id == widget_id) else { return invalid };
    let (cs, rs) = pixel_size_to_grid_span(w.widget_type, new_w, new_h, cols);
    let right = w.grid_col + w.col_span;
    let bottom = w.grid_row + w.row_span;
    // Shrink spans that would cross the grid's left / top / right edge.
    let cs = if dir_x < 0 { cs.min(right) } else { cs.min(cols - w.grid_col) };
    let rs = if dir_y < 0 { rs.min(bottom) } else { rs };
    let (cs, rs) = widgets::clamp_widget_span(w.widget_type, cs, rs, cols);
    let col = if dir_x < 0 { right - cs } else { w.grid_col };
    let row = if dir_y < 0 { bottom - rs } else { w.grid_row };
    if col < 0 || row < 0 || col + cs > cols || widget_cells_overlap_any(widgets, col, row, cs, rs, Some(widget_id)) {
        return invalid;
    }
    WidgetPlacementPreview { grid_col: col, grid_row: row, col_span: cs, row_span: rs }
}

fn now_minute() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() / 60)
        .unwrap_or(0)
}

/// SVG arc (100x100 viewbox, radius 44, clockwise from 12 o'clock) for a
/// circular progress ring at `pct` percent.
fn ring_arc(pct: i32) -> String {
    let pct = pct.clamp(0, 100) as f32;
    if pct <= 0.0 {
        return String::new();
    }
    if pct >= 99.95 {
        return "M 50 6 A 44 44 0 1 1 50 94 A 44 44 0 1 1 50 6".to_string();
    }
    let a = pct / 100.0 * std::f32::consts::TAU;
    let (x, y) = (50.0 + 44.0 * a.sin(), 50.0 - 44.0 * a.cos());
    let large = if pct > 50.0 { 1 } else { 0 };
    format!("M 50 6 A 44 44 0 {large} 1 {x:.2} {y:.2}")
}

/// Groups AI sessions per provider (stable provider order) and attaches each
/// provider's usage meter. A provider with usage data but no live session
/// still gets a group so its limits stay visible.
fn build_ai_groups(sessions: &[AiAgentSessionUi]) -> Vec<AiProviderGroupUi> {
    const ORDER: [(&str, &str); 6] = [
        ("claude_code", "Claude Code"),
        ("codex", "Codex"),
        ("agy", "Antigravity"),
        ("aider", "Aider"),
        ("hermes", "Hermes"),
        ("custom", "Other"),
    ];
    let all_usage = ai_monitor::all_usage();
    let mut ids: Vec<String> = ORDER.iter().map(|(id, _)| id.to_string()).collect();
    for s in sessions {
        if !ids.iter().any(|id| *id == s.provider_id.as_str()) {
            ids.push(s.provider_id.to_string());
        }
    }
    for u in &all_usage {
        if !u.provider_id.is_empty() && !ids.iter().any(|id| id == &u.provider_id) {
            ids.push(u.provider_id.clone());
        }
    }
    let mut groups = Vec::new();
    for id in ids {
        let members: Vec<AiAgentSessionUi> = sessions.iter().filter(|s| s.provider_id == id.as_str()).cloned().collect();
        let group_usage = all_usage
            .iter()
            .find(|u| u.provider_id == id)
            .map(AiUsageUi::from_snapshot);
        if members.is_empty() && group_usage.is_none() {
            continue;
        }
        let name = ORDER
            .iter()
            .find(|(oid, _)| *oid == id)
            .map(|(_, n)| n.to_string())
            .or_else(|| members.first().map(|m| m.provider_name.to_string()))
            .unwrap_or_else(|| id.clone());
        let u = group_usage.unwrap_or_default();
        groups.push(AiProviderGroupUi {
            provider_id: id.into(),
            provider_name: name.into(),
            sessions: ModelRc::from(Rc::new(VecModel::from(members))),
            has_usage: u.has_data,
            usage_plan_mode: u.plan_mode,
            usage_title: u.title.into(),
            usage_5h_pct: u.five_pct,
            usage_5h_arc: ring_arc(u.five_pct).into(),
            usage_5h_reset: u.five_reset.into(),
            usage_7d_pct: u.week_pct,
            usage_7d_arc: ring_arc(u.week_pct).into(),
            usage_7d_reset: u.week_reset.into(),
            usage_ctx_pct: u.ctx_pct,
            usage_ctx_arc: ring_arc(u.ctx_pct).into(),
            usage_cost: u.cost.into(),
            usage_detail: u.detail.into(),
            usage_updated: u.updated.into(),
        });
    }
    // Groups with someone waiting for input first.
    groups.sort_by_key(|g| !g.sessions.iter().any(|s| s.needs_attention));
    groups
}

#[derive(Default)]
struct AiUsageUi {
    has_data: bool,
    plan_mode: bool,
    title: String,
    five_pct: i32,
    five_reset: String,
    week_pct: i32,
    week_reset: String,
    ctx_pct: i32,
    cost: String,
    detail: String,
    updated: String,
}

impl AiUsageUi {
    fn from_snapshot(u: &ai_monitor::UsageSnapshot) -> Self {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let window = |w: &Option<ai_monitor::UsageWindow>| -> (i32, String) {
            match w {
                Some(w) => {
                    let pct = ai_monitor::window_percent(w, now).round() as i32;
                    let reset = match w.resets_at {
                        Some(r) if r > now => format!("Resets in {}", ai_monitor::format_duration_short(r - now)),
                        Some(_) => "Reset - waiting for next update".to_string(),
                        None => String::new(),
                    };
                    (pct, reset)
                }
                None => (0, "No data yet".to_string()),
            }
        };
        let plan_mode = u.has_plan_limits();
        let (five_pct, five_reset) = window(&u.five_hour);
        let (week_pct, week_reset) = window(&u.seven_day);
        let age = now.saturating_sub(u.updated_at);
        let updated = if age < 60 {
            "Updated just now".to_string()
        } else {
            format!("Updated {} ago", ai_monitor::format_duration_short(age))
        };
        let detail = [u.model_name.as_str(), u.project_name.as_str()]
            .iter()
            .filter(|s| !s.is_empty())
            .copied()
            .collect::<Vec<_>>()
            .join(" · ");
        Self {
            has_data: true,
            plan_mode,
            title: format!("{} · {}", u.provider_name, if plan_mode { "Subscription" } else { "API" }),
            five_pct,
            five_reset,
            week_pct,
            week_reset,
            ctx_pct: u.context_percent.unwrap_or(0.0).round() as i32,
            cost: u.session_cost_usd.map(|c| format!("Session ${c:.2}")).unwrap_or_default(),
            detail,
            updated,
        }
    }
}

/// Logs this process's commit charge and working set (Task Manager's
/// "Commit size" and "Working set") together with the uptime.
fn log_memory_usage(uptime_min: u64) {
    use windows::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX};
    use windows::Win32::System::Threading::GetCurrentProcess;
    let mut c = PROCESS_MEMORY_COUNTERS_EX::default();
    let ok = unsafe {
        GetProcessMemoryInfo(
            GetCurrentProcess(),
            &mut c as *mut PROCESS_MEMORY_COUNTERS_EX as *mut _,
            std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,
        )
    };
    if ok.is_ok() {
        let mb = |b: usize| b as f64 / (1024.0 * 1024.0);
        log!(
            "mem: uptime={uptime_min}min commit={:.1}MB working_set={:.1}MB peak_working_set={:.1}MB",
            mb(c.PrivateUsage),
            mb(c.WorkingSetSize),
            mb(c.PeakWorkingSetSize)
        );
    }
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
    let scale = ui.window().scale_factor().max(0.5);
    let win_w = ui.window().size().width as i32;
    let screen_w = if win_w >= 400 {
        (win_w as f32 / scale).round() as i32
    } else {
        let area = desktop::target_rect();
        (((area.right - area.left).max(1280) as f32) / scale).round() as i32
    };
    let columns = compute_grid_columns(screen_w);
    (screen_w, columns)
}

static ACTIVE_BLUR_RADIUS: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(16);
static BLUR_WORKER_WAKE: std::sync::OnceLock<(Mutex<bool>, std::sync::Condvar)> =
    std::sync::OnceLock::new();

fn blur_worker_sync() -> &'static (Mutex<bool>, std::sync::Condvar) {
    BLUR_WORKER_WAKE.get_or_init(|| (Mutex::new(false), std::sync::Condvar::new()))
}

fn wake_backdrop_blur_worker() {
    let (lock, cvar) = blur_worker_sync();
    if let Ok(mut guard) = lock.lock() {
        *guard = true;
        cvar.notify_one();
    }
}

fn start_backdrop_blur_worker(weak: slint::Weak<LauncherWindow>) {
    std::thread::Builder::new()
        .name("orbit-backdrop-blur".into())
        .spawn(move || {
            let mut last_hash: u64 = 0;
            let mut last_radius: i32 = -1;

            loop {
                let radius = ACTIVE_BLUR_RADIUS.load(std::sync::atomic::Ordering::Relaxed);
                if radius > 0 && !desktop::desktop_obscured() {
                    if let Some((w, h, rgba)) = desktop::capture_blurred_desktop_backdrop(radius) {
                        use std::hash::{Hash, Hasher};
                        let mut hasher = std::collections::hash_map::DefaultHasher::new();
                        radius.hash(&mut hasher);
                        for chunk in rgba.chunks(64) {
                            chunk.hash(&mut hasher);
                        }
                        let cur_hash = hasher.finish() | 1;

                        if cur_hash != last_hash || radius != last_radius {
                            last_hash = cur_hash;
                            last_radius = radius;
                            let weak_c = weak.clone();
                            let _ = slint::invoke_from_event_loop(move || {
                                use slint::ComponentHandle;
                                let Some(ui) = weak_c.upgrade() else { return };
                                let img = Image::from_rgba8(
                                    SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(&rgba, w, h),
                                );
                                let theme = ui.global::<OrbitTheme>();
                                theme.set_backdrop_blur_image(img);
                                theme.set_has_backdrop_blur(true);
                            });
                        }
                    }
                } else if radius <= 0 && last_radius != 0 {
                    last_radius = 0;
                    last_hash = 0;
                    let weak_c = weak.clone();
                    let _ = slint::invoke_from_event_loop(move || {
                        use slint::ComponentHandle;
                        let Some(ui) = weak_c.upgrade() else { return };
                        ui.global::<OrbitTheme>().set_has_backdrop_blur(false);
                    });
                }

                let (lock, cvar) = blur_worker_sync();
                if let Ok(guard) = lock.lock() {
                    let (mut g, _) = cvar
                        .wait_timeout(guard, Duration::from_millis(320))
                        .unwrap_or_else(|e| e.into_inner());
                    *g = false;
                } else {
                    std::thread::sleep(Duration::from_millis(320));
                }
            }
        })
        .ok();
}

fn sync_orbit_theme(ui: &LauncherWindow, cfg: &LauncherConfig) {
    use slint::{Color, ComponentHandle};
    let s = &cfg.settings;
    let theme = ui.global::<OrbitTheme>();

    ACTIVE_BLUR_RADIUS.store(s.glass_blur_radius, std::sync::atomic::Ordering::Relaxed);

    let scale = ui.window().scale_factor().max(0.5);
    let win_sz = ui.window().size();
    let logical_w = if win_sz.width >= 400 {
        win_sz.width as f32 / scale
    } else {
        let area = desktop::target_rect();
        ((area.right - area.left).max(1280) as f32) / scale
    };
    let logical_h = if win_sz.height >= 300 {
        win_sz.height as f32 / scale
    } else {
        let area = desktop::target_rect();
        ((area.bottom - area.top).max(720) as f32) / scale
    };
    theme.set_screen_w(logical_w);
    theme.set_screen_h(logical_h);

    theme.set_theme_style(s.theme_style.as_str().into());
    theme.set_accent_color(s.accent_color.as_str().into());
    theme.set_glass_opacity(s.glass_opacity);
    theme.set_glass_blur_radius(s.glass_blur_radius);
    theme.set_apply_theme_to_widgets(s.apply_theme_to_widgets);
    theme.set_app_tile_style(s.app_tile_style.as_str().into());
    theme.set_app_tile_opacity(s.app_tile_opacity);
    theme.set_app_tile_blur(s.app_tile_blur);
    theme.set_global_font_family(s.global_font_family.as_str().into());
    theme.set_app_label_size(s.app_label_size);
    theme.set_show_app_labels(s.show_app_labels);
    theme.set_custom_grid_columns(s.custom_grid_columns);
    theme.set_icon_size_px(s.icon_size);
    theme.set_grid_h_gap_px(s.grid_h_gap);
    theme.set_grid_v_gap_px(s.grid_v_gap);
    widgets::set_active_grid_metrics_for_screen(
        s.icon_size,
        s.grid_h_gap,
        s.grid_v_gap,
        s.custom_grid_columns,
        logical_w.round() as i32,
    );
    theme.set_eff_icon_size_px(widgets::active_icon_size());
    theme.set_eff_cell_w_px(widgets::active_cell_width());
    theme.set_eff_cell_h_px(widgets::active_cell_height());
    theme.set_eff_h_gap_px(widgets::active_h_gap());
    theme.set_eff_v_gap_px(widgets::active_v_gap());
    theme.set_notch_enabled(cfg.notch.enabled);
    theme.set_notch_use_24h(cfg.notch.use_24h);
    theme.set_notch_show_weekday(cfg.notch.show_weekday);
    theme.set_autostart_enabled(s.autostart_enabled);

    let (ar, ag, ab): (u8, u8, u8) = match s.accent_color.as_str() {
        "violet" => (168, 85, 247),
        "emerald" => (16, 185, 129),
        "rose" => (244, 63, 94),
        "amber" => (245, 158, 11),
        "crystal" => (248, 250, 252),
        "blue" => (59, 130, 246),
        _ => (56, 189, 248), // cyan
    };

    theme.set_accent(Color::from_argb_u8(255, ar, ag, ab));
    theme.set_accent_soft(Color::from_argb_u8(68, ar, ag, ab));
    theme.set_accent_border(Color::from_argb_u8(190, ar, ag, ab));

    let is_true_glass = matches!(s.theme_style.as_str(), "true_glass" | "tinted_glass");
    theme.set_is_true_glass(is_true_glass);

    let surf_alpha = ((s.glass_opacity.clamp(10, 95) as f32 / 100.0) * 255.0).round() as u8;
    let (sr, sg, sb, border_alpha, br, bg_c, bb) = match s.theme_style.as_str() {
        "true_glass" => (255, 255, 255, 110, 255, 255, 255),
        "tinted_glass" => (
            ((ar as u16 + 255) / 2) as u8,
            ((ag as u16 + 255) / 2) as u8,
            ((ab as u16 + 255) / 2) as u8,
            135,
            ar,
            ag,
            ab,
        ),
        "frosted_dark" => (16, 20, 30, 72, 255, 255, 255),
        _ => (12, 15, 24, 58, 255, 255, 255), // midnight_solid
    };

    let eff_surf_alpha = if s.theme_style == "midnight_solid" {
        surf_alpha.max(225)
    } else {
        surf_alpha
    };
    theme.set_surface_bg(Color::from_argb_u8(eff_surf_alpha, sr, sg, sb));
    theme.set_surface_border(Color::from_argb_u8(border_alpha, br, bg_c, bb));

    // Widget cards: slightly deeper contrast than navbar so text inside widgets stays super readable over bright wallpapers
    let (wr, wg, wb, w_alpha) = match s.theme_style.as_str() {
        "true_glass" => (18, 24, 36, surf_alpha.clamp(28, 170)),
        "tinted_glass" => (
            (ar / 3).saturating_add(12),
            (ag / 3).saturating_add(16),
            (ab / 3).saturating_add(24),
            surf_alpha.clamp(34, 180),
        ),
        "frosted_dark" => (16, 20, 30, surf_alpha.max(140)),
        _ => (14, 18, 27, surf_alpha.max(230)),
    };
    theme.set_widget_bg(Color::from_argb_u8(w_alpha, wr, wg, wb));
    theme.set_widget_border(Color::from_argb_u8(border_alpha, br, bg_c, bb));

    // Settings & Group Modals: readable translucent glass backdrop
    let modal_alpha = if is_true_glass {
        surf_alpha.clamp(115, 210)
    } else {
        surf_alpha.max(225)
    };
    theme.set_modal_bg(Color::from_argb_u8(modal_alpha, 14, 19, 30));

    // App & Group Tiles (independent styling)
    let app_true_glass = matches!(s.app_tile_style.as_str(), "true_glass" | "tinted_glass");
    theme.set_is_app_true_glass(app_true_glass);
    let app_alpha = ((s.app_tile_opacity.clamp(10, 95) as f32 / 100.0) * 255.0).round() as u8;
    let (tr, tg, tb, tba, tbr, tbg, tbb) = match s.app_tile_style.as_str() {
        "true_glass" => (255, 255, 255, 115, 255, 255, 255),
        "tinted_glass" => (ar, ag, ab, 145, ar, ag, ab),
        "frosted_dark" => (15, 20, 30, 80, 255, 255, 255),
        _ => (255, 255, 255, 80, 255, 255, 255),
    };
    theme.set_app_tile_bg(Color::from_argb_u8(app_alpha, tr, tg, tb));
    theme.set_app_tile_border(Color::from_argb_u8(tba, tbr, tbg, tbb));
}

fn refresh_grid_model(ui: &LauncherWindow, cfg: &LauncherConfig, cache: &mut UiModelCache) {
    sync_orbit_theme(ui, cfg);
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
    cache.prune_unreferenced_widget_images(cfg);
    cache.prune_unreferenced_icons(cfg);
    refresh_widgets_model(ui, cfg, cache);

    // 5. Persistent dock (workspace independent)
    refresh_dock_model(ui, cfg, cache);
}

/// Raised while a native context menu runs its modal loop. Windows delivers the
/// click that dismisses a menu with a stale cursor position and often without
/// its matching release, which Slint would treat as a press-and-hold on the
/// item that was right-clicked (it then turns into a drag). While the guard is
/// up the UI ignores presses; when it drops, any half-delivered press is
/// completed with a synthetic release at the real cursor position.
struct MenuGuard {
    weak: slint::Weak<LauncherWindow>,
}

impl MenuGuard {
    fn new(ui: &LauncherWindow) -> Self {
        ui.set_input_guard(true);
        Self { weak: ui.as_weak() }
    }
}

impl Drop for MenuGuard {
    fn drop(&mut self) {
        let weak = self.weak.clone();
        // Let the events queued during the menu loop drain first.
        Timer::single_shot(Duration::from_millis(150), move || {
            let Some(ui) = weak.upgrade() else { return };
            release_stale_pointer(&ui);
            ui.set_input_guard(false);
        });
    }
}

fn release_stale_pointer(ui: &LauncherWindow) {
    use slint::platform::{PointerEventButton, WindowEvent};
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON};
    if unsafe { GetAsyncKeyState(VK_LBUTTON.0 as i32) } < 0 {
        return; // the user is genuinely holding the button now
    }
    let Some((cx, cy)) = context_menu::cursor_pos() else { return };
    let win = ui.window().position();
    let scale = ui.window().scale_factor().max(0.5);
    let position = slint::LogicalPosition::new((cx - win.x) as f32 / scale, (cy - win.y) as f32 / scale);
    ui.window().dispatch_event(WindowEvent::PointerMoved { position });
    ui.window().dispatch_event(WindowEvent::PointerReleased { position, button: PointerEventButton::Left });
}

const CMD_PIN_TO_DOCK: u32 = context_menu::CUSTOM_CMD_BASE + 1;
const CMD_UNPIN_FROM_DOCK: u32 = context_menu::CUSTOM_CMD_BASE + 2;
const CMD_REMOVE_FROM_DOCK: u32 = context_menu::CUSTOM_CMD_BASE + 3;
const CMD_DOCK_SHOW: u32 = context_menu::CUSTOM_CMD_BASE + 0x10;
const CMD_DOCK_HIDE: u32 = context_menu::CUSTOM_CMD_BASE + 0x11;
const CMD_DOCK_POS_BASE: u32 = context_menu::CUSTOM_CMD_BASE + 0x20;
const DOCK_POSITIONS: [(DockPosition, &str); 4] = [
    (DockPosition::Top, "Top"),
    (DockPosition::Bottom, "Bottom"),
    (DockPosition::Left, "Left"),
    (DockPosition::Right, "Right"),
];

/// Flat dock settings items: visibility toggle + position radio group.
fn dock_settings_items(cfg: &LauncherConfig) -> Vec<MenuEntry> {
    let mut items = vec![
        if cfg.dock.enabled {
            MenuEntry::item(CMD_DOCK_HIDE, "Hide Dock")
        } else {
            MenuEntry::item(CMD_DOCK_SHOW, "Show Dock")
        },
        MenuEntry::Separator,
    ];
    for (i, (pos, label)) in DOCK_POSITIONS.iter().enumerate() {
        items.push(MenuEntry::check(
            CMD_DOCK_POS_BASE + i as u32,
            &format!("Position: {label}"),
            cfg.dock.position == *pos,
        ));
    }
    items
}

/// Dock settings wrapped in a "Dock" submenu, for prepending to shell menus.
fn dock_settings_entries(cfg: &LauncherConfig) -> Vec<MenuEntry> {
    vec![MenuEntry::Submenu { label: "Dock".into(), items: dock_settings_items(cfg) }]
}

fn apply_dock_settings_command(cfg: &mut LauncherConfig, cmd: u32) -> bool {
    match cmd {
        CMD_DOCK_SHOW => cfg.set_dock_enabled(true),
        CMD_DOCK_HIDE => cfg.set_dock_enabled(false),
        c if (CMD_DOCK_POS_BASE..CMD_DOCK_POS_BASE + DOCK_POSITIONS.len() as u32).contains(&c) => {
            let pos = DOCK_POSITIONS[(c - CMD_DOCK_POS_BASE) as usize].0;
            log!("dock: position -> {}", pos.as_str());
            cfg.set_dock_position(pos)
        }
        _ => false,
    }
}

const CMD_OPEN: u32 = context_menu::CUSTOM_CMD_BASE + 0x40;
const CMD_RUN_AS_ADMIN: u32 = context_menu::CUSTOM_CMD_BASE + 0x41;
const CMD_OPEN_LOCATION: u32 = context_menu::CUSTOM_CMD_BASE + 0x42;
const CMD_PROPERTIES: u32 = context_menu::CUSTOM_CMD_BASE + 0x43;
const CMD_REMOVE_FROM_HOME: u32 = context_menu::CUSTOM_CMD_BASE + 0x44;
const CMD_MORE_OPTIONS: u32 = context_menu::CUSTOM_CMD_BASE + 0x4F;
const CMD_DESK_ADD_APP: u32 = context_menu::CUSTOM_CMD_BASE + 0x50;
const CMD_DESK_NEW_GROUP: u32 = context_menu::CUSTOM_CMD_BASE + 0x51;
const CMD_DESK_ADD_WIDGET: u32 = context_menu::CUSTOM_CMD_BASE + 0x52;
const CMD_DESK_NEW_WORKSPACE: u32 = context_menu::CUSTOM_CMD_BASE + 0x53;
const CMD_DESK_EDIT: u32 = context_menu::CUSTOM_CMD_BASE + 0x54;
const CMD_DESK_DISPLAY: u32 = context_menu::CUSTOM_CMD_BASE + 0x55;
const CMD_DESK_PERSONALIZE: u32 = context_menu::CUSTOM_CMD_BASE + 0x56;

/// Leading section of the compact app menu.
fn app_action_entries(file_ok: bool) -> Vec<MenuEntry> {
    vec![
        MenuEntry::item(CMD_OPEN, "Open"),
        MenuEntry::Item { id: CMD_RUN_AS_ADMIN, label: "Run as administrator".into(), checked: false, enabled: file_ok },
        MenuEntry::Item { id: CMD_OPEN_LOCATION, label: "Open file location".into(), checked: false, enabled: file_ok },
        MenuEntry::Separator,
    ]
}

/// Trailing section of the compact app menu.
fn app_info_entries(file_ok: bool) -> Vec<MenuEntry> {
    vec![
        MenuEntry::Separator,
        MenuEntry::Item { id: CMD_PROPERTIES, label: "Properties".into(), checked: false, enabled: file_ok },
        MenuEntry::Separator,
        MenuEntry::item(CMD_MORE_OPTIONS, "Show more options"),
    ]
}

/// Shows the compact launcher menu instantly. "Show more options" (or holding
/// Shift) opens the full Windows shell menu, which is slow to build because
/// every installed shell extension is queried. Returns the chosen launcher command.
fn show_app_menu(hwnd: HWND, app: &AppRecord, compact: &[MenuEntry], shell_extra: &[MenuEntry]) -> Option<u32> {
    let pos = context_menu::cursor_pos();
    if context_menu::is_shift_down() {
        return show_record_shell_menu(hwnd, app, shell_extra, pos);
    }
    match context_menu::show_custom_menu(hwnd, compact, pos) {
        Ok(Some(CMD_MORE_OPTIONS)) => show_record_shell_menu(hwnd, app, shell_extra, pos),
        Ok(cmd) => cmd,
        Err(e) => {
            log!("context_menu: failed to show app menu: {e}");
            None
        }
    }
}

/// Handles the app actions shared by grid and dock menus. Returns true if handled.
fn run_app_action(hwnd: HWND, app: &AppRecord, cmd: u32) -> bool {
    let args = Some(app.arguments.as_str());
    let dir = Some(app.working_dir.as_str());
    let result = match cmd {
        CMD_OPEN => {
            apps::launch_record(app);
            Ok(())
        }
        CMD_RUN_AS_ADMIN => context_menu::shell_verb(hwnd, &app.target, "runas", args, dir),
        CMD_OPEN_LOCATION => {
            context_menu::open_file_location(&app.target);
            Ok(())
        }
        CMD_PROPERTIES => context_menu::shell_verb(hwnd, &app.target, "properties", None, None),
        _ => return false,
    };
    if let Err(e) = result {
        log!("context_menu: action {cmd:#x} failed for '{}': {e}", app.name);
    }
    true
}

/// Shows the full shell context menu of `app` with `extra` launcher items on
/// top, falling back to a launcher-only menu when the shell cannot resolve the
/// target (e.g. a missing file). Returns the chosen launcher command.
fn show_record_shell_menu(hwnd: HWND, app: &AppRecord, extra: &[MenuEntry], pos: Option<(i32, i32)>) -> Option<u32> {
    let target_path = std::path::PathBuf::from(&app.target);
    let args = if app.arguments.trim().is_empty() { None } else { Some(app.arguments.as_str()) };
    let working_dir = if app.working_dir.trim().is_empty() { None } else { Some(app.working_dir.as_str()) };
    match context_menu::show_file_context_menu(hwnd, &target_path, args, working_dir, pos, extra) {
        Ok(cmd) => cmd,
        Err(e) => {
            log!("context_menu: shell menu unavailable for '{}' ({e}); showing launcher menu", app.name);
            context_menu::show_custom_menu(hwnd, extra, pos).unwrap_or_else(|e| {
                log!("context_menu: failed to show launcher menu: {e}");
                None
            })
        }
    }
}

fn refresh_dock_model(ui: &LauncherWindow, cfg: &LauncherConfig, cache: &mut UiModelCache) {
    use std::hash::{Hash, Hasher};
    ui.set_dock_enabled(cfg.dock.enabled);
    ui.set_dock_position(cfg.dock.position.as_str().into());

    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    for a in &cfg.dock.apps {
        a.id.hash(&mut hasher);
        a.name.hash(&mut hasher);
        a.icon_file.hash(&mut hasher);
        a.full_bleed.hash(&mut hasher);
    }
    // Never 0, so a fresh cache always binds the model once.
    let fp = hasher.finish() | 1;
    if fp == cache.dock_fingerprint {
        return;
    }
    cache.dock_fingerprint = fp;
    let items: Vec<DockItemUi> = cfg
        .dock
        .apps
        .iter()
        .map(|a| DockItemUi {
            id: a.id.clone().into(),
            name: a.name.clone().into(),
            icon: cache.get_or_load_icon(&a.icon_file),
            full_bleed: a.full_bleed,
        })
        .collect();
    ui.set_dock_items(ModelRc::from(Rc::new(VecModel::from(items))));
}

/// Writes `new`'s rows into `old`'s `VecModel` (row by row when the length is
/// unchanged, only touching rows that differ) and returns `old`, so the
/// repeater bound to it keeps its element instances.
fn sync_vec_model<T: Clone + PartialEq + 'static>(old: &ModelRc<T>, new: &ModelRc<T>) -> ModelRc<T> {
    let Some(vm) = old.as_any().downcast_ref::<VecModel<T>>() else {
        return new.clone();
    };
    let n = new.row_count();
    if vm.row_count() != n {
        vm.set_vec(new.iter().collect::<Vec<T>>());
        return old.clone();
    }
    for i in 0..n {
        if let Some(row) = new.row_data(i) {
            if vm.row_data(i).as_ref() != Some(&row) {
                vm.set_row_data(i, row);
            }
        }
    }
    old.clone()
}

fn reuse_widget_nested_models(old: &WidgetItemUi, new: &mut WidgetItemUi) {
    new.sticky_tabs = sync_vec_model(&old.sticky_tabs, &new.sticky_tabs);
    new.sticky_checklist = sync_vec_model(&old.sticky_checklist, &new.sticky_checklist);

    // Lines carry their own span models: reuse those first so equal lines compare equal.
    let lines: Vec<WidgetStickyLineUi> = new
        .sticky_lines
        .iter()
        .enumerate()
        .map(|(i, mut line)| {
            if let Some(prev) = old.sticky_lines.row_data(i) {
                line.spans = sync_vec_model(&prev.spans, &line.spans);
            }
            line
        })
        .collect();
    new.sticky_lines = sync_vec_model(&old.sticky_lines, &ModelRc::from(Rc::new(VecModel::from(lines))));

    new.todo_tasks = sync_vec_model(&old.todo_tasks, &new.todo_tasks);
    new.ai_sessions = sync_vec_model(&old.ai_sessions, &new.ai_sessions);
    new.ai_providers = sync_vec_model(&old.ai_providers, &new.ai_providers);

    let groups: Vec<AiProviderGroupUi> = new
        .ai_groups
        .iter()
        .enumerate()
        .map(|(i, mut group)| {
            if let Some(prev) = old.ai_groups.row_data(i) {
                group.sessions = sync_vec_model(&prev.sessions, &group.sessions);
            }
            group
        })
        .collect();
    new.ai_groups = sync_vec_model(&old.ai_groups, &ModelRc::from(Rc::new(VecModel::from(groups))));
}

fn refresh_widgets_model(ui: &LauncherWindow, cfg: &LauncherConfig, cache: &mut UiModelCache) {
    let active_idx = cfg.active_workspace_index();
    let (screen_w, columns) = current_screen_and_columns(ui);

    if let Some(active_ws) = cfg.workspaces.get(active_idx) {
        let ws_switched = cache.current_active_ws_id != active_ws.id;
        let (active_widgets, is_new_model) =
            cache.get_or_update_workspace_widgets_model(active_ws, columns, screen_w);
        if ws_switched || is_new_model {
            ui.set_active_widgets(active_widgets);
            cache.current_active_ws_id = active_ws.id.clone();
        }
    } else {
        ui.set_active_widgets(ModelRc::default());
        cache.current_active_ws_id.clear();
    }

    if active_idx > 0 {
        if let Some(prev_ws) = cfg.workspaces.get(active_idx - 1) {
            let prev_switched = cache.current_prev_ws_id != prev_ws.id;
            let (prev_widgets, is_new_prev) =
                cache.get_or_update_workspace_widgets_model(prev_ws, columns, screen_w);
            if prev_switched || is_new_prev {
                ui.set_prev_workspace_widgets(prev_widgets);
                cache.current_prev_ws_id = prev_ws.id.clone();
            }
        }
    } else {
        ui.set_prev_workspace_widgets(ModelRc::default());
        cache.current_prev_ws_id.clear();
    }

    if active_idx + 1 < cfg.workspaces.len() {
        if let Some(next_ws) = cfg.workspaces.get(active_idx + 1) {
            let next_switched = cache.current_next_ws_id != next_ws.id;
            let (next_widgets, is_new_next) =
                cache.get_or_update_workspace_widgets_model(next_ws, columns, screen_w);
            if next_switched || is_new_next {
                ui.set_next_workspace_widgets(next_widgets);
                cache.current_next_ws_id = next_ws.id.clone();
            }
        }
    } else {
        ui.set_next_workspace_widgets(ModelRc::default());
        cache.current_next_ws_id.clear();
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


// ============================================================================
// Orbit Dynamic Notch Integration
// ============================================================================

struct NotchRuntimeHandles {
    _window: NotchWindow,
    _timer: Timer,
    _hit_timer: Timer,
}

#[derive(Default)]
struct NotchRenderCache {
    last_clock_sig: String,
    last_battery_check: Option<Instant>,
    last_alarms_sig: String,
    last_ai_sig: String,
    last_ai_prompt_sig: String,
    last_usage_sig: String,
    last_music_thumb_key: String,
    cached_music_thumb: Image,
    last_lyrics_sig: String,
    last_shot_id: u64,
    last_shot_history_seq: u64,
    cached_shot_count: usize,
    last_shot_status: String,
    last_shot_capturing: bool,
    last_ocr_busy: bool,
    last_ocr_status: String,
    last_weather_sig: String,
    last_logical_size: (i32, i32),
    last_pill_size: (i32, i32),
    last_written_pill: (f32, f32),
    hwnd_shrink_deadline: Option<(Instant, (i32, i32))>,
    last_vol_check: Option<Instant>,
    last_fullscreen_hidden: bool,
    last_sys_audio_check: Option<Instant>,
    last_sys_periph_check: Option<Instant>,
    last_sys_display_check: Option<Instant>,
    last_sys_seq: u64,
    last_sys_audio_sig: String,
    last_sys_apps_sig: String,
    last_sys_periph_sig: String,
    last_sys_display_sig: String,
    last_shelf_seq: u64,
    last_clipboard_seq: u64,
    last_clipboard_query: String,
    last_perf_sig: String,
    last_timers_sig: String,
    last_world_clock_sig: String,
}

fn format_mm_ss(secs: f64) -> String {
    let s = secs.max(0.0).floor() as u64;
    let m = s / 60;
    let r = s % 60;
    format!("{m}:{r:02}")
}

fn setup_dynamic_notch(
    config_arc: Arc<Mutex<LauncherConfig>>,
) -> Result<NotchRuntimeHandles, Box<dyn std::error::Error>> {
    let notch_ui = NotchWindow::new()?;
    let ctrl_rc = Rc::new(RefCell::new(notch::NotchController::default()));
    let rcache_rc = Rc::new(RefCell::new(NotchRenderCache::default()));

    let (init_w, init_h) = {
        let ctrl = ctrl_rc.borrow();
        (576, ctrl.compact_pill_height(false) + 6)
    };
    let (ix, iy, iw, ih) = notch_window::initial_physical_rect(init_w, init_h);
    notch_ui.window().set_position(slint::PhysicalPosition::new(ix, iy));
    notch_ui.window().set_size(slint::PhysicalSize::new(iw, ih));

    // Recover persisted timer & alarms on startup, start screenshot history/watchers,
    // and subscribe to system volume/mute events for the compact HUD pill.
    notch_hud::init();
    notch_clipboard::init();
    notch_screenshot::init_history_and_watchers();
    {
        let mut cfg = config_arc.lock().unwrap();
        let mut ctrl = ctrl_rc.borrow_mut();
        if ctrl.quick.recover_on_startup(&mut cfg.notch) {
            cfg.flush_save();
        }
    }

    // Attach native Win32 overlay attributes once winit creates the HWND
    {
        let weak = notch_ui.as_weak();
        let cfg_attach = config_arc.clone();
        slint::spawn_local(async move {
            let Some(win) = weak.upgrade() else { return };
            match win.window().winit_window().await {
                Ok(w) => match w.window_handle().map(|h| h.as_raw()) {
                    Ok(RawWindowHandle::Win32(h)) => {
                        let hwnd = HWND(h.hwnd.get() as *mut _);
                        notch_window::attach(hwnd, init_w, init_h);
                        let is_enabled = cfg_attach.lock().unwrap().notch.enabled;
                        if !is_enabled {
                            notch_window::set_visible(false);
                        }
                        // Trigger smooth slide-down + expand + fade entrance after first frame is transparent
                        let enter_weak = weak.clone();
                        Timer::single_shot(Duration::from_millis(60), move || {
                            if let Some(w) = enter_weak.upgrade() {
                                w.set_startup_entered(true);
                            }
                        });
                    }
                    other => log!("notch: unexpected handle {other:?}"),
                },
                Err(e) => log!("notch: no winit window: {e}"),
            }
        })?;
    }

    // Helper closure to trigger immediate UI sync after any user action
    let trigger_sync = {
        let weak = notch_ui.as_weak();
        let cfg_c = config_arc.clone();
        let ctrl_c = ctrl_rc.clone();
        let rc_c = rcache_rc.clone();
        move || {
            let Some(win) = weak.upgrade() else { return };
            let mut cfg = cfg_c.lock().unwrap();
            let mut ctrl = ctrl_c.borrow_mut();
            let mut rcache = rc_c.borrow_mut();
            sync_notch_ui(&win, &mut cfg, &mut ctrl, &mut rcache, true);
        }
    };

    // Hover & Click interaction callbacks
    {
        let ctrl_c = ctrl_rc.clone();
        let sync = trigger_sync.clone();
        notch_ui.on_hover_changed(move |hovered| {
            ctrl_c.borrow_mut().set_hovered(hovered);
            sync();
        });
    }
    {
        let ctrl_c = ctrl_rc.clone();
        let sync = trigger_sync.clone();
        notch_ui.on_pill_clicked(move || {
            ctrl_c.borrow_mut().toggle_pinned();
            sync();
        });
    }
    {
        let ctrl_c = ctrl_rc.clone();
        let sync = trigger_sync.clone();
        notch_ui.on_collapse_clicked(move || {
            crate::notch_window::set_keyboard_focus_enabled(false);
            ctrl_c.borrow_mut().collapse();
            sync();
        });
    }
    {
        let ctrl_c = ctrl_rc.clone();
        let sync = trigger_sync.clone();
        notch_ui.on_select_tab(move |tab| {
            let next_tab = notch::NotchTab::from_str(&tab);
            let keep_nav_focus = crate::notch_window::is_keyboard_nav_active();
            if next_tab != notch::NotchTab::Ai && !keep_nav_focus {
                crate::notch_window::set_keyboard_focus_enabled(false);
            }
            ctrl_c.borrow_mut().select_tab(next_tab);
            sync();
        });
    }
    {
        let ctrl_c = ctrl_rc.clone();
        let sync = trigger_sync.clone();
        notch_ui.on_swipe_tab(move |delta, from_scroll| {
            // Scroll gestures fire rapidly; only pay for a full sync when the
            // page actually advanced instead of on every wheel event.
            if ctrl_c.borrow_mut().step_tab(delta, from_scroll) {
                sync();
            }
        });
    }
    {
        let weak = notch_ui.as_weak();
        let ctrl_c = ctrl_rc.clone();
        let sync = trigger_sync.clone();
        notch_ui.on_swipe_vertical(move |dir| {
            let currently_expanded = weak.upgrade().map(|w| w.get_expanded()).unwrap_or(false);
            ctrl_c.borrow_mut().swipe_vertical(dir, currently_expanded);
            sync();
        });
    }
    {
        let ctrl_c = ctrl_rc.clone();
        let sync = trigger_sync.clone();
        notch_ui.on_reveal_notch(move || {
            ctrl_c.borrow_mut().reveal_from_hidden();
            sync();
        });
    }

    // Quick Info: Timer & Alarm callbacks
    {
        let cfg_c = config_arc.clone();
        let ctrl_c = ctrl_rc.clone();
        let sync = trigger_sync.clone();
        notch_ui.on_timer_start(move |secs| {
            {
                let mut cfg = cfg_c.lock().unwrap();
                ctrl_c
                    .borrow_mut()
                    .quick
                    .start_timer(&mut cfg.notch, secs.max(1) as u64, String::new());
                cfg.flush_save();
            }
            sync();
        });
    }
    {
        let cfg_c = config_arc.clone();
        let ctrl_c = ctrl_rc.clone();
        let sync = trigger_sync.clone();
        notch_ui.on_timer_pause_resume(move || {
            {
                let mut cfg = cfg_c.lock().unwrap();
                let id = cfg
                    .notch
                    .timers
                    .iter()
                    .find(|t| t.running)
                    .or_else(|| cfg.notch.timers.first())
                    .map(|t| t.id.clone());
                if let Some(id) = id {
                    ctrl_c.borrow_mut().quick.toggle_timer(&mut cfg.notch, &id);
                    cfg.flush_save();
                }
            }
            sync();
        });
    }
    {
        let cfg_c = config_arc.clone();
        let ctrl_c = ctrl_rc.clone();
        let sync = trigger_sync.clone();
        notch_ui.on_timer_pause_resume_id(move |id| {
            {
                let mut cfg = cfg_c.lock().unwrap();
                ctrl_c.borrow_mut().quick.toggle_timer(&mut cfg.notch, id.as_str());
                cfg.flush_save();
            }
            sync();
        });
    }
    {
        let cfg_c = config_arc.clone();
        let ctrl_c = ctrl_rc.clone();
        let sync = trigger_sync.clone();
        notch_ui.on_timer_reset_id(move |id| {
            {
                let mut cfg = cfg_c.lock().unwrap();
                ctrl_c.borrow_mut().quick.reset_timer(&mut cfg.notch, id.as_str());
                cfg.flush_save();
            }
            sync();
        });
    }
    {
        let cfg_c = config_arc.clone();
        let ctrl_c = ctrl_rc.clone();
        let sync = trigger_sync.clone();
        notch_ui.on_timer_cancel_id(move |id| {
            {
                let mut cfg = cfg_c.lock().unwrap();
                ctrl_c.borrow_mut().quick.cancel_timer(&mut cfg.notch, id.as_str());
                cfg.flush_save();
            }
            sync();
        });
    }
    {
        let ctrl_c = ctrl_rc.clone();
        let sync = trigger_sync.clone();
        notch_ui.on_stopwatch_toggle(move || {
            ctrl_c.borrow_mut().quick.toggle_stopwatch();
            sync();
        });
    }
    {
        let ctrl_c = ctrl_rc.clone();
        let sync = trigger_sync.clone();
        notch_ui.on_stopwatch_reset(move || {
            ctrl_c.borrow_mut().quick.reset_stopwatch();
            sync();
        });
    }
    {
        let cfg_c = config_arc.clone();
        let ctrl_c = ctrl_rc.clone();
        let sync = trigger_sync.clone();
        notch_ui.on_alarm_add(move |hour, min, repeat_mode| {
            let repeat_days = match repeat_mode {
                1 => vec![0, 1, 2, 3, 4, 5, 6],
                2 => vec![1, 2, 3, 4, 5],
                _ => Vec::new(),
            };
            {
                let mut cfg = cfg_c.lock().unwrap();
                ctrl_c.borrow_mut().quick.add_alarm(
                    &mut cfg.notch,
                    hour.clamp(0, 23) as u8,
                    min.clamp(0, 59) as u8,
                    String::new(),
                    repeat_days,
                    None,
                );
                cfg.flush_save();
            }
            sync();
        });
    }
    {
        let cfg_c = config_arc.clone();
        let ctrl_c = ctrl_rc.clone();
        let sync = trigger_sync.clone();
        notch_ui.on_reminder_add(move |minutes| {
            {
                let mut cfg = cfg_c.lock().unwrap();
                ctrl_c.borrow_mut().quick.add_reminder(
                    &mut cfg.notch,
                    minutes.max(1) as u64,
                    String::new(),
                );
                cfg.flush_save();
            }
            sync();
        });
    }
    {
        let cfg_c = config_arc.clone();
        let ctrl_c = ctrl_rc.clone();
        let sync = trigger_sync.clone();
        notch_ui.on_alarm_toggle(move |id| {
            {
                let mut cfg = cfg_c.lock().unwrap();
                ctrl_c.borrow_mut().quick.toggle_alarm(&mut cfg.notch, &id);
                cfg.flush_save();
            }
            sync();
        });
    }
    {
        let cfg_c = config_arc.clone();
        let ctrl_c = ctrl_rc.clone();
        let sync = trigger_sync.clone();
        notch_ui.on_alarm_delete(move |id| {
            {
                let mut cfg = cfg_c.lock().unwrap();
                ctrl_c.borrow_mut().quick.delete_alarm(&mut cfg.notch, &id);
                cfg.flush_save();
            }
            sync();
        });
    }
    {
        let cfg_c = config_arc.clone();
        let ctrl_c = ctrl_rc.clone();
        let sync = trigger_sync.clone();
        notch_ui.on_ringing_stop(move || {
            {
                let mut cfg = cfg_c.lock().unwrap();
                ctrl_c.borrow_mut().quick.stop_ringing(&mut cfg.notch);
                cfg.flush_save();
            }
            sync();
        });
    }
    {
        let cfg_c = config_arc.clone();
        let ctrl_c = ctrl_rc.clone();
        let sync = trigger_sync.clone();
        notch_ui.on_ringing_snooze(move || {
            {
                let mut cfg = cfg_c.lock().unwrap();
                ctrl_c.borrow_mut().quick.snooze_ringing(&mut cfg.notch, 5);
                cfg.flush_save();
            }
            sync();
        });
    }

    // AI Monitor callbacks (reusing `ai_monitor`)
    {
        notch_ui.on_ai_open_session(move |session_id| {
            ai_monitor::open_session(&session_id);
        });
    }
    {
        let sync = trigger_sync.clone();
        notch_ui.on_ai_dismiss_session(move |session_id| {
            ai_monitor::dismiss_session(&session_id);
            sync();
        });
    }
    {
        let ctrl_c = ctrl_rc.clone();
        let sync = trigger_sync.clone();
        notch_ui.on_ai_acknowledge_attention(move || {
            notch_window::set_keyboard_focus_enabled(false);
            ctrl_c.borrow_mut().acknowledge_ai_attention();
            sync();
        });
    }
    {
        let sync = trigger_sync.clone();
        notch_ui.on_ai_respond_prompt(move |prompt_id, response_text| {
            notch_window::set_keyboard_focus_enabled(false);
            ai_monitor::respond_to_prompt(&prompt_id, &response_text);
            sync();
        });
    }
    {
        let sync = trigger_sync.clone();
        notch_ui.on_ai_dismiss_prompt(move |prompt_id| {
            notch_window::set_keyboard_focus_enabled(false);
            ai_monitor::dismiss_pending_prompt(&prompt_id);
            sync();
        });
    }
    {
        let sync = trigger_sync.clone();
        notch_ui.on_ai_clear_prompts(move || {
            notch_window::set_keyboard_focus_enabled(false);
            ai_monitor::clear_pending_prompts();
            sync();
        });
    }
    {
        let sync = trigger_sync.clone();
        notch_ui.on_ai_prompt_input_focus(move |focused| {
            if focused {
                notch_window::clear_keyboard_nav();
            }
            notch_window::set_keyboard_focus_enabled(focused);
            sync();
        });
    }
    {
        let weak = notch_ui.as_weak();
        let ctrl_c = ctrl_rc.clone();
        let sync = trigger_sync.clone();
        notch_ui.on_ai_toast_clicked(move || {
            let prompt_id = ctrl_c.borrow_mut().open_ai_toast();
            if let Some(ui) = weak.upgrade() {
                if let Some(pid) = prompt_id {
                    let items = ai_monitor::get_pending_prompts();
                    if let Some(pos) = items.iter().position(|p| p.id == pid) {
                        ui.set_ai_subtab(1);
                        ui.set_ai_prompt_active_index(pos as i32);
                    }
                }
            }
            sync();
        });
    }
    {
        let ctrl_c = ctrl_rc.clone();
        let sync = trigger_sync.clone();
        notch_ui.on_ai_toast_dismiss(move || {
            ctrl_c.borrow_mut().dismiss_ai_toast();
            sync();
        });
    }

    // Music & Lyrics callbacks (reusing `music`)
    {
        let cfg_c = config_arc.clone();
        notch_ui.on_music_play_pause(move || {
            let sel = cfg_c.lock().unwrap().notch.selected_media_session_id.clone();
            music::media_play_pause(&sel);
        });
    }
    {
        let cfg_c = config_arc.clone();
        notch_ui.on_music_next(move || {
            let sel = cfg_c.lock().unwrap().notch.selected_media_session_id.clone();
            music::media_skip_next(&sel);
        });
    }
    {
        let cfg_c = config_arc.clone();
        notch_ui.on_music_prev(move || {
            let sel = cfg_c.lock().unwrap().notch.selected_media_session_id.clone();
            music::media_skip_prev(&sel);
        });
    }
    {
        let cfg_c = config_arc.clone();
        let sync = trigger_sync.clone();
        notch_ui.on_music_cycle_session(move || {
            {
                let mut cfg = cfg_c.lock().unwrap();
                let next_id = music::cycle_media_session(&cfg.notch.selected_media_session_id, 1);
                cfg.notch.selected_media_session_id = next_id.clone();
                for ws in &mut cfg.workspaces {
                    for w in &mut ws.widgets {
                        if w.widget_type == WidgetType::Music {
                            w.music_config.selected_session_id = next_id.clone();
                        }
                    }
                }
                for w in &mut cfg.widgets {
                    if w.widget_type == WidgetType::Music {
                        w.music_config.selected_session_id = next_id.clone();
                    }
                }
                cfg.flush_save();
            }
            sync();
        });
    }
    {
        let cfg_c = config_arc.clone();
        notch_ui.on_music_seek_fraction(move |frac| {
            let sel = cfg_c.lock().unwrap().notch.selected_media_session_id.clone();
            let track = music::get_current_media_track(&sel);
            if track.duration_secs > 0.0 {
                let target = (frac.clamp(0.0, 1.0) as f64) * track.duration_secs;
                music::media_seek(&sel, target);
            }
        });
    }
    {
        let weak = notch_ui.as_weak();
        let ctrl_c = ctrl_rc.clone();
        let sync = trigger_sync.clone();
        notch_ui.on_music_toggle_lyrics(move || {
            {
                let mut ctrl = ctrl_c.borrow_mut();
                ctrl.show_lyrics = !ctrl.show_lyrics;
                ctrl.pinned_open = true;
            }
            if let Some(win) = weak.upgrade() {
                win.set_lyrics_auto_sync(true);
                win.set_lyrics_sync_bump(win.get_lyrics_sync_bump().wrapping_add(1));
            }
            sync();
        });
    }
    {
        let weak = notch_ui.as_weak();
        let cfg_c = config_arc.clone();
        notch_ui.on_music_volume_set(move |level| {
            let sel = cfg_c.lock().unwrap().notch.selected_media_session_id.clone();
            let track = music::get_current_media_track(&sel);
            music::set_app_volume(&track.raw_app_id, &track.source_app, level);
            if let Some(win) = weak.upgrade() {
                win.set_music_volume(level.clamp(0.0, 1.0));
                win.set_music_muted(level <= 0.001);
            }
        });
    }
    {
        let weak = notch_ui.as_weak();
        let cfg_c = config_arc.clone();
        notch_ui.on_music_volume_delta(move |delta| {
            let sel = cfg_c.lock().unwrap().notch.selected_media_session_id.clone();
            let track = music::get_current_media_track(&sel);
            let (vol, muted) = music::adjust_app_volume(&track.raw_app_id, &track.source_app, delta);
            if let Some(win) = weak.upgrade() {
                win.set_music_volume(vol);
                win.set_music_muted(muted);
            }
        });
    }
    {
        let weak = notch_ui.as_weak();
        let cfg_c = config_arc.clone();
        notch_ui.on_music_mute_toggle(move || {
            let sel = cfg_c.lock().unwrap().notch.selected_media_session_id.clone();
            let track = music::get_current_media_track(&sel);
            let muted = music::toggle_app_mute(&track.raw_app_id, &track.source_app);
            if let Some(win) = weak.upgrade() {
                win.set_music_muted(muted);
            }
        });
    }
    {
        let ctrl_c = ctrl_rc.clone();
        let sync = trigger_sync.clone();
        notch_ui.on_compact_vol_toggle(move || {
            {
                let mut ctrl = ctrl_c.borrow_mut();
                ctrl.compact_vol_open = !ctrl.compact_vol_open;
                if ctrl.compact_vol_open {
                    ctrl.compact_shot_menu_open = false;
                    ctrl.compact_ai_usage_open = false;
                }
            }
            sync();
        });
    }
    {
        let ctrl_c = ctrl_rc.clone();
        let sync = trigger_sync.clone();
        notch_ui.on_compact_vol_close(move || {
            let changed = {
                let mut ctrl = ctrl_c.borrow_mut();
                if ctrl.compact_vol_open {
                    ctrl.compact_vol_open = false;
                    true
                } else {
                    false
                }
            };
            if changed {
                sync();
            }
        });
    }
    {
        let ctrl_c = ctrl_rc.clone();
        let sync = trigger_sync.clone();
        notch_ui.on_compact_shot_menu_toggle(move || {
            {
                let mut ctrl = ctrl_c.borrow_mut();
                ctrl.compact_shot_menu_open = !ctrl.compact_shot_menu_open;
                if ctrl.compact_shot_menu_open {
                    ctrl.compact_vol_open = false;
                    ctrl.compact_ai_usage_open = false;
                }
            }
            sync();
        });
    }
    {
        let ctrl_c = ctrl_rc.clone();
        let sync = trigger_sync.clone();
        notch_ui.on_compact_ai_usage_toggle(move || {
            {
                let mut ctrl = ctrl_c.borrow_mut();
                ctrl.compact_ai_usage_open = !ctrl.compact_ai_usage_open;
                if ctrl.compact_ai_usage_open {
                    ctrl.compact_vol_open = false;
                    ctrl.compact_shot_menu_open = false;
                }
            }
            sync();
        });
    }
    {
        let ctrl_c = ctrl_rc.clone();
        let sync = trigger_sync.clone();
        notch_ui.on_compact_ai_usage_close(move || {
            let changed = {
                let mut ctrl = ctrl_c.borrow_mut();
                if ctrl.compact_ai_usage_open {
                    ctrl.compact_ai_usage_open = false;
                    true
                } else {
                    false
                }
            };
            if changed {
                sync();
            }
        });
    }

    // Pre-warm System snapshot (Peripherals, Audio, Displays) once on background thread (0ms UI impact)
    notch_system::request_refresh(true, true, true);

    // System callbacks (Multi-Device Audio, Per-App Mixer, Peripherals & Display)
    {
        let sync = trigger_sync.clone();
        notch_ui.on_sys_audio_set_volume(move |dev_id, level| {
            notch_system::set_audio_device_volume(dev_id.as_str(), level);
            notch_system::request_refresh(false, true, false);
            sync();
        });
    }
    {
        let sync = trigger_sync.clone();
        notch_ui.on_sys_audio_toggle_mute(move |dev_id| {
            notch_system::toggle_audio_device_mute(dev_id.as_str());
            notch_system::request_refresh(false, true, false);
            sync();
        });
    }
    {
        let sync = trigger_sync.clone();
        notch_ui.on_sys_audio_set_default(move |dev_id| {
            let _ = notch_system::set_default_audio_device(dev_id.as_str());
            notch_system::request_refresh(false, true, false);
            sync();
        });
    }
    {
        let sync = trigger_sync.clone();
        notch_ui.on_sys_app_set_volume(move |key, level| {
            notch_system::set_app_session_volume(key.as_str(), level);
            notch_system::request_refresh(false, true, false);
            sync();
        });
    }
    {
        let sync = trigger_sync.clone();
        notch_ui.on_sys_app_toggle_mute(move |key| {
            notch_system::toggle_app_session_mute(key.as_str());
            notch_system::request_refresh(false, true, false);
            sync();
        });
    }
    {
        let sync = trigger_sync.clone();
        notch_ui.on_sys_display_set_brightness(move |idx, pct| {
            // Optimistic 60fps UI update + debounced off-thread DDC/CI write (never drops monitors!)
            notch_system::queue_display_brightness(idx, pct);
            sync();
        });
    }
    {
        let weak = notch_ui.as_weak();
        notch_ui.on_sys_keep_awake_toggle(move || {
            let on = notch_system::toggle_keep_awake();
            if let Some(win) = weak.upgrade() {
                win.set_sys_keep_awake(on);
            }
        });
    }
    {
        notch_ui.on_sys_night_light_open(move || {
            notch_system::open_night_light_settings();
        });
    }
    {
        notch_ui.on_sys_refresh_now(move || {
            notch_system::request_refresh(true, true, true);
        });
    }

    // Screenshot & Library Activity callbacks
    {
        let cfg_c = config_arc.clone();
        let ctrl_c = ctrl_rc.clone();
        let sync = trigger_sync.clone();
        notch_ui.on_screenshot_capture(move |mode_str| {
            let mode = match mode_str.as_str() {
                "window" => notch_screenshot::CaptureMode::ActiveWindow,
                "region" => notch_screenshot::CaptureMode::Region,
                _ => notch_screenshot::CaptureMode::FullScreen,
            };
            let dir = cfg_c.lock().unwrap().notch.screenshot_dir.clone();
            ctrl_c.borrow_mut().collapse();
            notch_screenshot::trigger_capture(mode, dir);
            sync();
        });
    }
    {
        let cfg_c = config_arc.clone();
        let ctrl_c = ctrl_rc.clone();
        let sync = trigger_sync.clone();
        notch_ui.on_screenshot_capture_at_cursor(move || {
            let dir = cfg_c.lock().unwrap().notch.screenshot_dir.clone();
            ctrl_c.borrow_mut().collapse();
            notch_screenshot::trigger_capture_at_cursor(dir);
            sync();
        });
    }
    {
        let sync = trigger_sync.clone();
        notch_ui.on_library_item_copy(move |id| {
            let _ = notch_screenshot::copy_history_item_to_clipboard(id.as_str());
            sync();
        });
    }
    {
        notch_ui.on_trash_clicked(move || {
            notch_dnd::open_recycle_bin();
        });
    }
    // File Shelf callbacks (drag out, open, remove)
    {
        let weak = notch_ui.as_weak();
        let rc_c = rcache_rc.clone();
        let sync = trigger_sync.clone();
        notch_ui.on_shelf_item_drag(move |id| {
            if !notch_dnd::begin_shelf_file_drag(id.as_str()) {
                return;
            }
            let is_image = notch_shelf::get_path(id.as_str())
                .map(|p| notch_shelf::item_kind(&p) == "image")
                .unwrap_or(false);
            // Keep expanded height intact (zero cropping!) and symmetrically widen HWND
            // to reveal the top-left Trash button while OLE DoDragDrop runs.
            let cur_h = weak
                .upgrade()
                .map(|w| (w.get_pill_h().round() as i32).max(204))
                .unwrap_or(204);
            if let Some(win) = weak.upgrade() {
                win.set_drag_trash_visible(true);
                win.set_drag_over_trash(false);
                win.set_drag_over_ocr(false);
                win.set_image_drag_active(is_image);
            }
            {
                let mut rc = rc_c.borrow_mut();
                rc.hwnd_shrink_deadline = None;
                rc.last_logical_size = (480 + 96, cur_h);
                rc.last_pill_size = (480 + 96, cur_h);
            }
            notch_window::set_logical_bounds(480 + 96, cur_h);
            // Let Slint paint the OCR drop pill before OLE's modal drag loop
            // blocks the UI thread. OLE itself stays on the UI thread so native
            // drag/drop keeps working reliably.
            sync();
            let sync_after = sync.clone();
            Timer::single_shot(Duration::from_millis(60), move || {
                notch_dnd::run_prepared_drag();
                sync_after();
            });
        });
    }
    {
        notch_ui.on_shelf_item_open(move |id| {
            notch_shelf::open_item(id.as_str());
        });
    }
    {
        let sync = trigger_sync.clone();
        notch_ui.on_shelf_item_remove(move |id| {
            notch_shelf::remove(id.as_str());
            sync();
        });
    }
    // Clipboard history callbacks (search, paste, copy, remove, clear)
    {
        let sync = trigger_sync.clone();
        notch_ui.on_clipboard_query_changed(move |_q| {
            sync();
        });
    }
    {
        notch_ui.on_clipboard_item_paste(move |id| {
            let _ = notch_clipboard::paste_item(id.as_str());
        });
    }
    {
        notch_ui.on_clipboard_item_copy(move |id| {
            let _ = notch_clipboard::copy_item(id.as_str());
        });
    }
    {
        let sync = trigger_sync.clone();
        notch_ui.on_clipboard_item_remove(move |id| {
            notch_clipboard::remove(id.as_str());
            sync();
        });
    }
    {
        let sync = trigger_sync.clone();
        notch_ui.on_clipboard_clear(move || {
            notch_clipboard::clear();
            sync();
        });
    }
    {
        let weak = notch_ui.as_weak();
        let rc_c = rcache_rc.clone();
        let sync = trigger_sync.clone();
        notch_ui.on_library_item_drag(move |id| {
            let Some(path) = notch_screenshot::get_history_file_path(id.as_str()) else {
                return;
            };
            if !notch_dnd::begin_library_file_drag(path.clone(), id.to_string()) {
                return;
            }
            let is_image = notch_shelf::item_kind(&path) == "image";
            // Keep expanded height intact (zero cropping!) and symmetrically widen HWND
            // to reveal the top-left Trash button while OLE DoDragDrop runs.
            let cur_h = weak
                .upgrade()
                .map(|w| (w.get_pill_h().round() as i32).max(204))
                .unwrap_or(204);
            if let Some(win) = weak.upgrade() {
                win.set_drag_trash_visible(true);
                win.set_drag_over_trash(false);
                win.set_drag_over_ocr(false);
                win.set_image_drag_active(is_image);
            }
            {
                let mut rc = rc_c.borrow_mut();
                rc.hwnd_shrink_deadline = None;
                rc.last_logical_size = (480 + 96, cur_h);
                rc.last_pill_size = (480 + 96, cur_h);
            }
            notch_window::set_logical_bounds(480 + 96, cur_h);
            sync();
            let sync_after = sync.clone();
            Timer::single_shot(Duration::from_millis(60), move || {
                notch_dnd::run_prepared_drag();
                sync_after();
            });
        });
    }
    {
        let sync = trigger_sync.clone();
        notch_ui.on_screenshot_copy(move || {
            let _ = notch_screenshot::copy_latest_to_clipboard();
            sync();
        });
    }
    {
        notch_ui.on_screenshot_open(move || {
            notch_screenshot::open_latest_file();
        });
    }
    {
        notch_ui.on_screenshot_folder(move || {
            notch_screenshot::open_latest_folder();
        });
    }
    {
        let sync = trigger_sync.clone();
        notch_ui.on_screenshot_dismiss(move || {
            notch_screenshot::dismiss_latest();
            sync();
        });
    }
    // Initial sync and show
    trigger_sync();
    notch_ui.show()?;

    // Periodic coordinator tick (300ms for responsive hover grace, live timer & synced lyrics;
    // all heavy fields are signature-gated so idle ticks do zero UI writes).
    let timer = Timer::default();
    {
        let weak = notch_ui.as_weak();
        let cfg_c = config_arc.clone();
        let ctrl_c = ctrl_rc.clone();
        let rc_c = rcache_rc.clone();
        timer.start(TimerMode::Repeated, Duration::from_millis(150), move || {
            let Some(win) = weak.upgrade() else { return };
            let mut cfg = cfg_c.lock().unwrap();
            let mut ctrl = ctrl_c.borrow_mut();
            let mut rcache = rc_c.borrow_mut();
            sync_notch_ui(&win, &mut cfg, &mut ctrl, &mut rcache, false);
        });
    }

    // Ultra-lightweight 35ms cursor hit-test timer for instant WS_EX_TRANSPARENT click-through
    // on transparent notch wings (so Chrome bookmarks / YouTube search bar next to notch stay clickable).
    let hit_timer = Timer::default();
    hit_timer.start(TimerMode::Repeated, Duration::from_millis(35), || {
        notch_window::sync_click_through();
    });

    Ok(NotchRuntimeHandles {
        _window: notch_ui,
        _timer: timer,
        _hit_timer: hit_timer,
    })
}

fn sync_notch_ui(
    ui: &NotchWindow,
    cfg: &mut LauncherConfig,
    ctrl: &mut notch::NotchController,
    rcache: &mut NotchRenderCache,
    force: bool,
) {
    // Reconcile OS cursor position with active pill bounds (plus wings when hover/menu is active)
    // so transparent side wings never falsely trigger hover or cause HWND resize flicker.
    if ui.get_global_font_family().as_str() != cfg.settings.global_font_family.as_str() {
        ui.set_global_font_family(cfg.settings.global_font_family.as_str().into());
    }

    if crate::notch_window::take_hotkey_request() {
        if !cfg.notch.enabled {
            cfg.notch.enabled = true;
            ai_monitor::set_notch_enabled(true);
            cfg.flush_save();
        }
        ctrl.hidden = false;
        let current_tab = ctrl.active_tab;
        ctrl.select_tab(current_tab);
        crate::notch_window::begin_keyboard_nav();
    }

    if !force {
        if tray::take_show_notch_request() {
            if !cfg.notch.enabled {
                cfg.notch.enabled = true;
                ai_monitor::set_notch_enabled(true);
                cfg.flush_save();
            }
            ctrl.reveal_from_hidden();
        }
    }

    ai_monitor::set_notch_enabled(cfg.notch.enabled);

    if !cfg.notch.enabled {
        if !rcache.last_fullscreen_hidden {
            rcache.last_fullscreen_hidden = true;
            notch_window::set_visible(false);
        }
        return;
    }

    // Refresh the lightweight Home weather chip in the background (non-blocking).
    let weather = notch_weather::get_weather(true);
    let weather_sig = weather
        .as_ref()
        .map(|w| format!("{}|{}|{}", w.temp_c, w.code, w.description))
        .unwrap_or_default();
    if force || weather_sig != rcache.last_weather_sig {
        rcache.last_weather_sig = weather_sig;
        if let Some(w) = weather {
            let temp = w.temp_text();
            let text = if w.description.is_empty() || w.description == "Unknown" {
                temp
            } else {
                format!("{temp} {}", w.description)
            };
            ui.set_has_weather(true);
            ui.set_weather_text(text.into());
        } else {
            ui.set_has_weather(false);
            ui.set_weather_text("".into());
        }
    }

    if !force {
        let cur_pill_w = ui.get_pill_w().round().max(124.0) as i32;
        let cur_pill_h = ui.get_pill_h().round().max(12.0) as i32;
        let include_wings = ctrl.cursor_over_notch
            || ctrl.compact_shot_menu_open
            || notch_dnd::is_drag_trash_visible();
        let full_height = ctrl.compact_vol_open
            || ctrl.compact_shot_menu_open
            || ctrl.compact_ai_usage_open;
        let over_now = notch_window::is_cursor_over_active_notch(cur_pill_w, include_wings);
        ctrl.sync_cursor_presence(over_now);
        let next_wings = ctrl.cursor_over_notch
            || ctrl.compact_shot_menu_open
            || notch_dnd::is_drag_trash_visible();
        let next_compact_ai_badge = ctrl.cursor_over_notch
            && ui.get_compact_ai_active()
            && ctrl.quick.ringing.is_none();
        let next_full_height = full_height || next_compact_ai_badge;
        notch_window::set_interactive_region(cur_pill_w, cur_pill_h, next_wings, next_full_height);

        // Dismiss compact volume dropdown, compact AI usage popover & AI limits dropdown when user clicks outside the notch window
        let clicked_outside = !notch_window::is_cursor_inside_notch()
            && notch_window::is_any_mouse_button_down();
        if clicked_outside {
            if ctrl.compact_vol_open {
                ctrl.compact_vol_open = false;
            }
            if ctrl.compact_ai_usage_open {
                ctrl.compact_ai_usage_open = false;
            }
            if !ui.get_expanded_ai_usage_provider().is_empty() {
                ui.set_expanded_ai_usage_provider("".into());
            }
        }
    }

    // Handle Windows sleep/resume or system time change immediately
    if notch_window::take_system_clock_or_power_dirty() {
        rcache.last_clock_sig.clear();
        rcache.last_battery_check = None;
    }

    // 1. Read shared Music state
    let track = music::get_current_media_track(&cfg.notch.selected_media_session_id);

    // 2. Run central activity priority manager
    let (visual_mode, config_dirty) = ctrl.update(&mut cfg.notch, &track);
    if config_dirty {
        cfg.flush_save();
    }

    // 3. Respect fullscreen games / videos unless a critical alarm/timer is ringing
    let fs_active = notch_window::is_fullscreen_foreground();
    let should_hide_for_fs = fs_active
        && ctrl.quick.ringing.is_none()
        && !notch_screenshot::is_capturing()
        && !notch_window::is_keyboard_nav_active();
    if should_hide_for_fs != rcache.last_fullscreen_hidden {
        rcache.last_fullscreen_hidden = should_hide_for_fs;
        if !notch_screenshot::is_capturing() {
            notch_window::set_visible(!should_hide_for_fs);
        }
    }
    if should_hide_for_fs && !force {
        return;
    }

    let is_hidden = visual_mode == notch::NotchVisualMode::Hidden;
    let expanded = matches!(
        visual_mode,
        notch::NotchVisualMode::Expanded
            | notch::NotchVisualMode::Activity
            | notch::NotchVisualMode::Attention
    );
    let shot_latest = notch_screenshot::latest_result();
    let has_shot_history = rcache.cached_shot_count > 0;

    let drag_trash_visible = notch_dnd::is_drag_trash_visible();
    let drag_over_trash = notch_dnd::is_drag_over_trash();
    let drag_over_shelf = notch_dnd::is_drag_over_shelf();
    let image_drag_active = notch_dnd::is_image_drag_active();
    let drag_over_ocr = notch_dnd::is_drag_over_ocr();

    // 4. Smooth physical grow/shrink coordination between Slint pill and Win32 HWND:
    //    - When growing: expand transparent HWND immediately, then Slint smoothly grows `pill-w/h`.
    //    - When shrinking: Slint smoothly shrinks `pill-w/h` inside the current transparent HWND,
    //      and the HWND shrinks 240ms later once the shrink animation finishes.
    let compact_ai_badge_visible = ctrl.cursor_over_notch
        && ui.get_compact_ai_active()
        && ctrl.quick.ringing.is_none();
    let target_size = ctrl.desired_logical_size_with_media(
        visual_mode,
        has_shot_history,
        track.has_media,
        drag_trash_visible,
        compact_ai_badge_visible,
    );
    let pill_target = match visual_mode {
        notch::NotchVisualMode::Hidden => (124, 12),
        notch::NotchVisualMode::Compact => {
            (ctrl.compact_pill_width_with_context(track.has_media, ui.get_compact_ai_active()), ctrl.compact_pill_height(track.has_media))
        }
        notch::NotchVisualMode::Expanded
        | notch::NotchVisualMode::Activity
        | notch::NotchVisualMode::Attention => {
            (480, ctrl.expanded_pill_height(visual_mode, has_shot_history))
        }
    };
    if target_size != rcache.last_pill_size {
        rcache.last_pill_size = target_size;
        let cur_hwnd = rcache.last_logical_size;
        let growing = target_size.0 > cur_hwnd.0 || target_size.1 > cur_hwnd.1;
        if growing || cur_hwnd == (0, 0) {
            rcache.hwnd_shrink_deadline = None;
            rcache.last_logical_size = target_size;
            notch_window::set_logical_bounds(target_size.0, target_size.1);
        } else {
            // Debounced HWND shrink (450ms) prevents flickering when cursor/drag exits notch edges
            rcache.hwnd_shrink_deadline = Some((Instant::now() + Duration::from_millis(450), target_size));
        }
    }
    // Only (re)write the animated pill size when the *target* changes. Comparing
    // against the live animated value made the 150ms tick re-issue the same target
    // mid-animation, which visibly stuttered the expand/collapse easing.
    let pill_w_target = pill_target.0 as f32;
    let pill_h_target = pill_target.1 as f32;
    let pill_target_dirty = (rcache.last_written_pill.0 - pill_w_target).abs() > 0.5
        || (rcache.last_written_pill.1 - pill_h_target).abs() > 0.5;
    if force || pill_target_dirty {
        rcache.last_written_pill = (pill_w_target, pill_h_target);
        if (ui.get_pill_w() - pill_w_target).abs() > 0.5 {
            ui.set_pill_w(pill_w_target);
        }
        if (ui.get_pill_h() - pill_h_target).abs() > 0.5 {
            ui.set_pill_h(pill_h_target);
        }
    }
    let interactive_wings = ctrl.cursor_over_notch
        || ctrl.compact_shot_menu_open
        || drag_trash_visible;
    let interactive_full_h = ctrl.compact_vol_open
        || ctrl.compact_shot_menu_open
        || ctrl.compact_ai_usage_open
        || compact_ai_badge_visible;
    notch_window::set_interactive_region(
        pill_target.0,
        pill_target.1,
        interactive_wings,
        interactive_full_h,
    );
    let compact_mode = visual_mode == notch::NotchVisualMode::Compact;
    if ui.get_compact_vol_open() != (ctrl.compact_vol_open && compact_mode) {
        ui.set_compact_vol_open(ctrl.compact_vol_open && compact_mode);
    }
    let show_compact_ai_pop = ctrl.compact_ai_usage_open
        && compact_mode
        && ui.get_compact_ai_active()
        && ui.get_compact_ai_group().has_usage;
    if ui.get_compact_ai_usage_open() != show_compact_ai_pop {
        ui.set_compact_ai_usage_open(show_compact_ai_pop);
    }
    let show_hover_controls = ctrl.cursor_over_notch && !is_hidden;
    if ui.get_compact_hovered() != show_hover_controls {
        ui.set_compact_hovered(show_hover_controls);
    }
    if ui.get_compact_shot_menu_open() != (ctrl.compact_shot_menu_open && !is_hidden) {
        ui.set_compact_shot_menu_open(ctrl.compact_shot_menu_open && !is_hidden);
    }

    // Library File Shelf drag-over highlight
    if ui.get_drag_over_shelf() != drag_over_shelf {
        ui.set_drag_over_shelf(drag_over_shelf);
    }
    if ui.get_image_drag_active() != image_drag_active {
        ui.set_image_drag_active(image_drag_active);
    }
    if ui.get_drag_over_ocr() != drag_over_ocr {
        ui.set_drag_over_ocr(drag_over_ocr);
    }

    // Text clipboard history (Clipboard page, live search)
    let cb_query = ui.get_clipboard_query().to_string();
    let cb_seq = notch_clipboard::seq();
    if force || cb_seq != rcache.last_clipboard_seq || cb_query != rcache.last_clipboard_query {
        rcache.last_clipboard_seq = cb_seq;
        rcache.last_clipboard_query = cb_query.clone();
        let entries = notch_clipboard::search(&cb_query, 20);
        let ui_items: Vec<NotchClipboardItemUi> = entries
            .into_iter()
            .map(|e| NotchClipboardItemUi {
                id: e.id.into(),
                preview: notch_clipboard::make_preview(&e.text).into(),
                meta: notch_clipboard::make_meta(&e.text).into(),
            })
            .collect();
        ui.set_clipboard_items(ModelRc::from(Rc::new(VecModel::from(ui_items))));
        let total = notch_clipboard::count() as i32;
        if ui.get_clipboard_total() != total {
            ui.set_clipboard_total(total);
        }
    }
    let hud_active = ctrl.hud_active() && compact_mode;
    if ui.get_hud_active() != hud_active {
        ui.set_hud_active(hud_active);
    }
    if let Some(ref hud) = ctrl.hud {
        let kind_s = hud.kind.as_str();
        if ui.get_hud_kind().as_str() != kind_s {
            ui.set_hud_kind(kind_s.into());
        }
        if ui.get_hud_percent() != hud.percent {
            ui.set_hud_percent(hud.percent);
        }
        if ui.get_hud_muted() != hud.muted {
            ui.set_hud_muted(hud.muted);
        }
    }
    let toast_active = ctrl.track_toast_active() && track.has_media && compact_mode;
    if ui.get_track_toast_active() != toast_active {
        ui.set_track_toast_active(toast_active);
    }
    let ai_toast_active = ctrl.ai_toast_active() && compact_mode;
    if ui.get_ai_toast_active() != ai_toast_active {
        ui.set_ai_toast_active(ai_toast_active);
    }
    if let Some(ref toast) = ctrl.ai_toast {
        let kind_s = toast.notification.kind.as_str();
        if ui.get_ai_toast_kind().as_str() != kind_s {
            ui.set_ai_toast_kind(kind_s.into());
        }
        if ui.get_ai_toast_provider_id().as_str() != toast.notification.provider_id {
            ui.set_ai_toast_provider_id(toast.notification.provider_id.clone().into());
        }
        if ui.get_ai_toast_title().as_str() != toast.notification.title {
            ui.set_ai_toast_title(toast.notification.title.clone().into());
        }
        if ui.get_ai_toast_message().as_str() != toast.notification.message {
            ui.set_ai_toast_message(toast.notification.message.clone().into());
        }
    }
    let greeting_active = ctrl.greeting_active() && compact_mode;
    if ui.get_greeting_active() != greeting_active {
        ui.set_greeting_active(greeting_active);
    }
    let greeting_visible = ctrl.greeting_content_visible() && compact_mode;
    if ui.get_greeting_visible() != greeting_visible {
        ui.set_greeting_visible(greeting_visible);
    }
    let greeting_str = notch_quick::time_of_day_greeting();
    if ui.get_greeting_title().as_str() != greeting_str {
        ui.set_greeting_title(greeting_str.into());
    }
    if ui.get_drag_trash_visible() != drag_trash_visible {
        ui.set_drag_trash_visible(drag_trash_visible);
    }
    if ui.get_drag_over_trash() != drag_over_trash {
        ui.set_drag_over_trash(drag_over_trash);
    }
    if let Some((deadline, shrink_to)) = rcache.hwnd_shrink_deadline {
        if Instant::now() >= deadline {
            rcache.hwnd_shrink_deadline = None;
            if shrink_to != rcache.last_logical_size {
                rcache.last_logical_size = shrink_to;
                notch_window::set_logical_bounds(shrink_to.0, shrink_to.1);
            }
        }
    }

    if ui.get_hidden() != is_hidden {
        ui.set_hidden(is_hidden);
    }
    if ui.get_expanded() != expanded {
        ui.set_expanded(expanded);
        if expanded && ctrl.show_lyrics {
            ui.set_lyrics_sync_bump(ui.get_lyrics_sync_bump().wrapping_add(1));
        }
    }
    if ui.get_pinned_open() != ctrl.pinned_open {
        ui.set_pinned_open(ctrl.pinned_open);
    }
    let tab_str = ctrl.active_tab.as_str();
    if ui.get_active_tab().as_str() != tab_str {
        ui.set_active_tab(tab_str.into());
    }
    let tab_idx = ctrl.active_tab.to_index();
    if ui.get_active_tab_index() != tab_idx {
        ui.set_active_tab_index(tab_idx);
    }
    let attn_active = visual_mode == notch::NotchVisualMode::Attention;
    if ui.get_attention_active() != attn_active {
        ui.set_attention_active(attn_active);
    }
    let nav_active = crate::notch_window::is_keyboard_nav_active();
    if ui.get_keyboard_nav_enabled() != nav_active {
        ui.set_keyboard_nav_enabled(nav_active);
    }

    // 5. Clock & Date (reuses `widgets::format_clock_and_date`)
    let fmt = notch_quick::format_notch_clock(cfg.notch.use_24h, cfg.notch.show_weekday);
    let time_display = if fmt.period_text.is_empty() {
        fmt.time_text
    } else {
        format!("{} {}", fmt.time_text, fmt.period_text)
    };
    let date_display = if fmt.weekday_text.is_empty() {
        fmt.date_text
    } else {
        format!("{}, {}", fmt.weekday_text, fmt.date_text)
    };
    let clock_sig = format!("{time_display}|{date_display}");
    if force || clock_sig != rcache.last_clock_sig {
        rcache.last_clock_sig = clock_sig;
        ui.set_clock_time(time_display.into());
        ui.set_clock_date(date_display.into());
    }

    // 5b. World clock strip (refreshed once per minute, DST-aware). Only built
    // while the Home page is actually visible; zone lookups are cached per process.
    if expanded && ctrl.active_tab == notch::NotchTab::Home {
        let minute_bucket = notch_quick::now_epoch_secs() / 60;
        let world_sig = format!("{minute_bucket}|{}", cfg.notch.use_24h);
        if world_sig != rcache.last_world_clock_sig {
            rcache.last_world_clock_sig = world_sig;
            let ui_clocks: Vec<NotchWorldClockUi> = notch_quick::world_clock_times(cfg.notch.use_24h)
                .into_iter()
                .map(|w| NotchWorldClockUi {
                    label: w.label.into(),
                    time_text: w.time_text.into(),
                })
                .collect();
            if ui_clocks.len() == ui.get_world_clocks().row_count() {
                for (i, wc) in ui_clocks.into_iter().enumerate() {
                    ui.get_world_clocks().set_row_data(i, wc);
                }
            } else {
                ui.set_world_clocks(ModelRc::from(Rc::new(VecModel::from(ui_clocks))));
            }
        }
    }

    // 6. Battery status (polled every 15s, completely hidden on desktops without battery)
    let battery_due = rcache
        .last_battery_check
        .map(|t| t.elapsed() >= Duration::from_secs(15))
        .unwrap_or(true);
    if force || battery_due {
        rcache.last_battery_check = Some(Instant::now());
        if let Some(bat) = notch_quick::query_battery_status() {
            ui.set_has_battery(true);
            ui.set_battery_percent(bat.percent);
            ui.set_battery_charging(bat.is_charging);
            ui.set_battery_status_text(bat.status_text.into());
            ui.set_battery_remaining_text(bat.remaining_text.into());
        } else {
            ui.set_has_battery(false);
        }
    }

    // 7. Ringing Banner & Timer state
    if let Some(ref alert) = ctrl.quick.ringing {
        if !ui.get_ringing_active() {
            ui.set_ringing_active(true);
        }
        ui.set_ringing_is_timer(alert.is_timer);
        if ui.get_ringing_label().as_str() != alert.label {
            ui.set_ringing_label(alert.label.clone().into());
        }
        if ui.get_ringing_subtitle().as_str() != alert.subtitle {
            ui.set_ringing_subtitle(alert.subtitle.clone().into());
        }
    } else if ui.get_ringing_active() {
        ui.set_ringing_active(false);
    }

    // 7b. Multiple countdown timers + stopwatch. The list model is only rebuilt
    // while the Timer page is visible, and ticking timers update rows in place so
    // Slint never re-instantiates the whole list every second.
    if expanded && ctrl.active_tab == notch::NotchTab::Quick {
        let timers_sig: String = cfg
            .notch
            .timers
            .iter()
            .map(|t| {
                format!(
                    "{}:{}:{}:{}:{}:{};",
                    t.id,
                    t.label,
                    t.total_secs,
                    t.running,
                    t.finished,
                    notch_quick::timer_remaining_secs(t)
                )
            })
            .collect();
        if force || timers_sig != rcache.last_timers_sig {
            rcache.last_timers_sig = timers_sig;
            let ui_timers: Vec<NotchTimerUi> = cfg
                .notch
                .timers
                .iter()
                .map(|t| {
                    let rem = notch_quick::timer_remaining_secs(t);
                    let prog = if t.total_secs > 0 {
                        1.0 - (rem as f32 / t.total_secs as f32)
                    } else {
                        1.0
                    };
                    let label = if t.label.is_empty() {
                        format!("{} min timer", (t.total_secs / 60).max(1))
                    } else {
                        t.label.clone()
                    };
                    NotchTimerUi {
                        id: t.id.clone().into(),
                        label: label.into(),
                        remaining_text: if t.finished {
                            "Finished".to_string()
                        } else {
                            notch_quick::format_countdown(rem)
                        }
                        .into(),
                        running: t.running,
                        finished: t.finished,
                        paused: !t.running && !t.finished,
                        progress: prog.clamp(0.0, 1.0),
                    }
                })
                .collect();
            let old_timers = ui.get_timer_items();
            let same_rows = old_timers.row_count() == ui_timers.len()
                && ui_timers.iter().enumerate().all(|(i, t)| {
                    old_timers
                        .row_data(i)
                        .map(|old| old.id == t.id)
                        .unwrap_or(false)
                });
            if same_rows {
                for (i, t) in ui_timers.into_iter().enumerate() {
                    old_timers.set_row_data(i, t);
                }
            } else {
                ui.set_timer_items(ModelRc::from(Rc::new(VecModel::from(ui_timers))));
            }
        }
    }

    let any_running = notch_quick::any_timer_running(&cfg.notch);
    let any_finished = cfg.notch.timers.iter().any(|t| t.finished);
    let timer_exists = !cfg.notch.timers.is_empty();
    if ui.get_timer_exists() != timer_exists {
        ui.set_timer_exists(timer_exists);
    }
    if ui.get_timer_running() != any_running {
        ui.set_timer_running(any_running);
    }
    if ui.get_timer_finished() != any_finished {
        ui.set_timer_finished(any_finished);
    }
    let display_timer = cfg
        .notch
        .timers
        .iter()
        .filter(|t| t.running)
        .min_by_key(|t| notch_quick::timer_remaining_secs(t))
        .or_else(|| cfg.notch.timers.first());
    if let Some(t) = display_timer {
        let rem = notch_quick::timer_remaining_secs(t);
        let rem_text = if t.finished {
            "00:00".to_string()
        } else {
            notch_quick::format_countdown(rem)
        };
        if ui.get_timer_remaining_text().as_str() != rem_text {
            ui.set_timer_remaining_text(rem_text.into());
        }
        let prog = if t.total_secs > 0 {
            1.0 - (rem as f32 / t.total_secs as f32)
        } else {
            1.0
        };
        ui.set_timer_progress(prog.clamp(0.0, 1.0));
    }

    if expanded && ctrl.active_tab == notch::NotchTab::Quick {
        if ui.get_stopwatch_running() != ctrl.quick.stopwatch_running() {
            ui.set_stopwatch_running(ctrl.quick.stopwatch_running());
        }
        let sw_text = notch_quick::format_stopwatch(ctrl.quick.stopwatch_elapsed_ms());
        if ui.get_stopwatch_text().as_str() != sw_text {
            ui.set_stopwatch_text(sw_text.into());
        }
    }

    // 8. Alarms list (only rebuild VecModel when changed)
    let alarms_sig: String = cfg
        .notch
        .alarms
        .iter()
        .map(|a| {
            format!(
                "{}:{}:{}:{}:{:?}:{:?};",
                a.id, a.hour, a.minute, a.enabled, a.repeat_days, a.snooze_until_epoch
            )
        })
        .collect();
    if alarms_sig != rcache.last_alarms_sig {
        rcache.last_alarms_sig = alarms_sig;
        let ui_alarms: Vec<NotchAlarmUi> = cfg
            .notch
            .alarms
            .iter()
            .map(|a| NotchAlarmUi {
                id: a.id.clone().into(),
                time_text: notch_quick::format_alarm_time(a.hour, a.minute, cfg.notch.use_24h).into(),
                label: a.label.clone().into(),
                repeat_text: notch_quick::format_repeat_days(&a.repeat_days, a.target_date.as_deref()).into(),
                enabled: a.enabled,
                snoozed: a.snooze_until_epoch.is_some(),
            })
            .collect();
        ui.set_alarms(ModelRc::from(Rc::new(VecModel::from(ui_alarms))));
    }

    // 9. AI Agent Activity & Usage Monitor grouped per AI provider (reuses `ai_monitor`)
    let now_s = notch_quick::now_epoch_secs();
    let all_usage = ai_monitor::all_usage();
    let usage_sig = if all_usage.is_empty() {
        "none".to_string()
    } else {
        let minute_bucket = now_s / 60;
        let parts = all_usage
            .iter()
            .map(|u| {
                format!(
                    "{}:{}:{:?}:{:?}:{:?}:{:?}:{}",
                    u.provider_id, u.provider_name, u.five_hour, u.seven_day, u.context_percent, u.session_cost_usd, u.updated_at
                )
            })
            .collect::<Vec<_>>()
            .join("|");
        format!("{parts}@{minute_bucket}")
    };

    let (ai_sig, ai_sessions_raw, ai_active_cnt, ai_attn_cnt) = {
        let svc = ai_monitor::get_service();
        let guard = svc.lock().unwrap();
        let mut sess_list: Vec<&ai_monitor::AgentSession> = guard
            .sessions
            .values()
            .filter(|s| s.status != ai_monitor::AgentStatus::Completed)
            .collect();
        sess_list.sort_by(|a, b| {
            b.needs_attention
                .cmp(&a.needs_attention)
                .then_with(|| b.last_update.cmp(&a.last_update))
        });
        let mut sig = String::new();
        let mut attn = 0i32;
        let mut items: Vec<(String, String, NotchAiSessionUi)> = Vec::with_capacity(sess_list.len());
        for s in sess_list {
            if s.needs_attention {
                attn += 1;
            }
            sig.push_str(&format!(
                "{}:{}:{}:{}:{}:{};",
                s.id,
                s.provider_id,
                s.status.as_str(),
                s.activity,
                s.needs_attention,
                s.project_name
            ));
            items.push((
                s.provider_id.clone(),
                s.provider_name.clone(),
                NotchAiSessionUi {
                    session_id: s.id.clone().into(),
                    provider_id: s.provider_id.clone().into(),
                    provider_name: s.provider_name.clone().into(),
                    project_name: s.project_name.clone().into(),
                    status: s.status.as_str().into(),
                    activity: s.activity.clone().into(),
                    needs_attention: s.needs_attention,
                    can_open: s.pid.is_some() || !s.working_dir.is_empty() || s.provider_id == "gemini" || s.provider_id == "agy",
                },
            ));
        }
        let active_cnt = items.len() as i32;
        (sig, items, active_cnt, attn)
    };

    let combined_ai_sig = format!("{ai_sig}|{usage_sig}");
    // Signature-gated only: rebuilding the AI session/group models re-creates the
    // whole Slint element tree, so doing it on every mouse event caused visible
    // stutter. Any real change is already reflected in the signature.
    if combined_ai_sig != rcache.last_ai_sig {
        rcache.last_ai_sig = combined_ai_sig;
        rcache.last_usage_sig = usage_sig;
        ui.set_ai_active_count(ai_active_cnt);
        ui.set_ai_attention_count(ai_attn_cnt);

        const ORDER: [(&str, &str); 6] = [
            ("claude_code", "Claude Code"),
            ("codex", "Codex"),
            ("agy", "Antigravity"),
            ("aider", "Aider"),
            ("hermes", "Hermes"),
            ("custom", "Other"),
        ];
        let mut provider_ids: Vec<String> = ORDER.iter().map(|(id, _)| id.to_string()).collect();
        for (pid, _, _) in &ai_sessions_raw {
            if !provider_ids.iter().any(|x| x == pid) {
                provider_ids.push(pid.clone());
            }
        }
        for u in &all_usage {
            if !u.provider_id.is_empty() && !provider_ids.iter().any(|x| x == &u.provider_id) {
                provider_ids.push(u.provider_id.clone());
            }
        }

        let now_s = notch_quick::now_epoch_secs();
        let mut groups_ui = Vec::new();
        for pid in provider_ids {
            let members: Vec<NotchAiSessionUi> = ai_sessions_raw
                .iter()
                .filter(|(id, _, _)| id == &pid)
                .map(|(_, _, ui_s)| ui_s.clone())
                .collect();
            let group_usage = all_usage.iter().find(|u| u.provider_id == pid);
            if members.is_empty() && group_usage.is_none() {
                continue;
            }
            let pname = ORDER
                .iter()
                .find(|(oid, _)| *oid == pid)
                .map(|(_, n)| n.to_string())
                .or_else(|| {
                    ai_sessions_raw
                        .iter()
                        .find(|(id, _, _)| id == &pid)
                        .map(|(_, n, _)| n.clone())
                })
                .or_else(|| group_usage.map(|u| u.provider_name.clone()))
                .unwrap_or_else(|| pid.clone());

            let (
                has_usage,
                usage_text,
                usage_num,
                usage_detail,
                usage_window,
                usage_reset,
                usage_pct,
                has_pct,
                has_5h,
                usage_5h_pct,
                usage_5h_num,
                usage_5h_reset,
                has_7d,
                usage_7d_pct,
                usage_7d_num,
                usage_7d_reset,
            ) = if let Some(u) = group_usage {
                let mut parts = Vec::new();
                let mut details = Vec::new();
                let mut primary_pct = 0.0f32;
                let mut primary_num = String::new();
                let mut got_pct = false;
                let mut win_label = String::new();
                let mut reset_label = String::new();
                let mut has_5h = false;
                let mut pct_5h = 0.0f32;
                let mut num_5h = String::new();
                let mut rst_5h = String::new();
                let mut has_7d = false;
                let mut pct_7d = 0.0f32;
                let mut num_7d = String::new();
                let mut rst_7d = String::new();

                if let Some(ref w5) = u.five_hour {
                    let p = ai_monitor::window_percent(w5, now_s);
                    parts.push(format!("{:.0}%", p));
                    let reset_short = w5
                        .resets_at
                        .filter(|&r| r > now_s)
                        .map(|r| ai_monitor::format_duration_short(r - now_s))
                        .unwrap_or_default();
                    let reset_str = if reset_short.is_empty() {
                        String::new()
                    } else {
                        format!(" ({reset_short})")
                    };
                    details.push(format!("5h {:.0}%{}", p, reset_str));
                    primary_pct = p;
                    primary_num = format!("{:.0}", p);
                    got_pct = true;
                    win_label = "Session limit (5 hours)".to_string();
                    has_5h = true;
                    pct_5h = p;
                    num_5h = format!("{:.0}", p);
                    if !reset_short.is_empty() {
                        rst_5h = format!("Resets in {reset_short}");
                        reset_label = rst_5h.clone();
                    } else if matches!(w5.resets_at, Some(r) if r <= now_s) {
                        rst_5h = "Reset · waiting for update".to_string();
                        if reset_label.is_empty() {
                            reset_label = rst_5h.clone();
                        }
                    }
                }
                if let Some(ref w7) = u.seven_day {
                    let p = ai_monitor::window_percent(w7, now_s);
                    let reset_short = w7
                        .resets_at
                        .filter(|&r| r > now_s)
                        .map(|r| ai_monitor::format_duration_short(r - now_s))
                        .unwrap_or_default();
                    let reset_str = if reset_short.is_empty() {
                        String::new()
                    } else {
                        format!(" ({reset_short})")
                    };
                    details.push(format!("7d {:.0}%{}", p, reset_str));
                    has_7d = true;
                    pct_7d = p;
                    num_7d = format!("{:.0}", p);
                    if !reset_short.is_empty() {
                        rst_7d = format!("Resets in {reset_short}");
                    } else if matches!(w7.resets_at, Some(r) if r <= now_s) {
                        rst_7d = "Reset · waiting for update".to_string();
                    }
                    if !got_pct {
                        parts.push(format!("{:.0}%", p));
                        primary_pct = p;
                        primary_num = format!("{:.0}", p);
                        got_pct = true;
                        win_label = "Weekly limit (7 days)".to_string();
                        reset_label = rst_7d.clone();
                    }
                }
                if let Some(ctx) = u.context_percent {
                    details.push(format!("Ctx {:.0}%", ctx));
                    if !got_pct {
                        parts.push(format!("{:.0}%", ctx));
                        primary_pct = ctx;
                        primary_num = format!("{:.0}", ctx);
                        got_pct = true;
                        win_label = "Context".to_string();
                    }
                }
                if let Some(cost) = u.session_cost_usd {
                    if cost > 0.0 {
                        details.push(format!("${cost:.2}"));
                        if reset_label.is_empty() {
                            reset_label = format!("${cost:.2}");
                        }
                    }
                }
                if !u.model_name.is_empty() {
                    details.push(u.model_name.clone());
                }
                (
                    !details.is_empty(),
                    parts.join(" "),
                    primary_num,
                    details.join(" · "),
                    win_label,
                    reset_label,
                    primary_pct,
                    got_pct,
                    has_5h,
                    pct_5h,
                    num_5h,
                    rst_5h,
                    has_7d,
                    pct_7d,
                    num_7d,
                    rst_7d,
                )
            } else {
                (
                    false,
                    String::new(),
                    String::new(),
                    String::new(),
                    String::new(),
                    String::new(),
                    0.0,
                    false,
                    false,
                    0.0,
                    String::new(),
                    String::new(),
                    false,
                    0.0,
                    String::new(),
                    String::new(),
                )
            };

            groups_ui.push(NotchAiGroupUi {
                provider_id: pid.into(),
                provider_name: pname.into(),
                has_usage,
                usage_text: usage_text.into(),
                usage_num: usage_num.into(),
                usage_detail: usage_detail.into(),
                usage_window: usage_window.into(),
                usage_reset: usage_reset.into(),
                usage_pct,
                has_pct,
                has_5h,
                usage_5h_pct,
                usage_5h_num: usage_5h_num.into(),
                usage_5h_reset: usage_5h_reset.into(),
                has_7d,
                usage_7d_pct,
                usage_7d_num: usage_7d_num.into(),
                usage_7d_reset: usage_7d_reset.into(),
                sessions: ModelRc::from(Rc::new(VecModel::from(members))),
            });
        }

        let pairs_ui: Vec<NotchAiGroupPairUi> = groups_ui
            .chunks(2)
            .map(|chunk| NotchAiGroupPairUi {
                left: chunk[0].clone(),
                has_right: chunk.len() > 1,
                right: if chunk.len() > 1 {
                    chunk[1].clone()
                } else {
                    NotchAiGroupUi::default()
                },
            })
            .collect();

        let active_compact_pid = ai_sessions_raw.first().map(|(pid, _, _)| pid.clone());
        let flat_sessions: Vec<NotchAiSessionUi> =
            ai_sessions_raw.into_iter().map(|(_, _, s)| s).collect();
        // Refresh open usage popover properties live when usage values update
        let open_pid = ui.get_expanded_ai_usage_provider().to_string();
        if !open_pid.is_empty() {
            if let Some(g) = groups_ui.iter().find(|g| g.provider_id.as_str() == open_pid) {
                ui.set_popup_ai_pct(g.usage_pct);
                ui.set_popup_ai_text(g.usage_text.clone());
                ui.set_popup_ai_num(if g.usage_num.is_empty() { "0".into() } else { g.usage_num.clone() });
                ui.set_popup_ai_window(g.usage_window.clone());
                ui.set_popup_ai_reset(g.usage_reset.clone());
                ui.set_popup_ai_has_5h(g.has_5h);
                ui.set_popup_ai_5h_pct(g.usage_5h_pct);
                ui.set_popup_ai_5h_num(g.usage_5h_num.clone());
                ui.set_popup_ai_5h_reset(g.usage_5h_reset.clone());
                ui.set_popup_ai_has_7d(g.has_7d);
                ui.set_popup_ai_7d_pct(g.usage_7d_pct);
                ui.set_popup_ai_7d_num(g.usage_7d_num.clone());
                ui.set_popup_ai_7d_reset(g.usage_7d_reset.clone());
            } else {
                ui.set_expanded_ai_usage_provider("".into());
            }
        }

        ui.set_ai_sessions(ModelRc::from(Rc::new(VecModel::from(flat_sessions))));
        ui.set_ai_groups(ModelRc::from(Rc::new(VecModel::from(groups_ui.clone()))));
        ui.set_ai_group_pairs(ModelRc::from(Rc::new(VecModel::from(pairs_ui))));

        // Update compact notch active AI indicator + usage
        let active_compact_grp = active_compact_pid
            .as_deref()
            .and_then(|active_pid| {
                groups_ui.iter().find(|g| g.provider_id.as_str() == active_pid)
            })
            .cloned();
        if let Some(active_grp) = active_compact_grp {
            ui.set_compact_ai_active(true);
            ui.set_compact_ai_group(active_grp);
        } else {
            ui.set_compact_ai_active(false);
            ui.set_compact_ai_group(NotchAiGroupUi::default());
            if ctrl.compact_ai_usage_open {
                ctrl.compact_ai_usage_open = false;
                ui.set_compact_ai_usage_open(false);
            }
        }
        if compact_mode {
            let desired_w = ctrl.compact_pill_width_with_context(track.has_media, ui.get_compact_ai_active()) as f32;
            if (ui.get_pill_w() - desired_w).abs() > 0.5 {
                ui.set_pill_w(desired_w);
            }
        }
    }

    // 9b. Pending interactive AI prompts & questions (multi-tab reply UI in Notch AI page)
    let pending_prompts = ai_monitor::get_pending_prompts();
    let prompt_sig: String = pending_prompts
        .iter()
        .map(|p| format!("{}:{}:{:?}:{};", p.id, p.title, p.options, p.prompt_text.len()))
        .collect();
    if prompt_sig != rcache.last_ai_prompt_sig {
        let had_prompts = !rcache.last_ai_prompt_sig.is_empty();
        rcache.last_ai_prompt_sig = prompt_sig;
        let ui_prompts: Vec<NotchAiPromptUi> = pending_prompts
            .iter()
            .enumerate()
            .map(|(idx, p)| {
                let single_p = ai_monitor::sanitize_single_line(&p.prompt_text);
                let short_label: String = if single_p.chars().count() > 18 {
                    let prefix: String = single_p.chars().take(17).collect();
                    format!("{}…", prefix.trim_end())
                } else if single_p.is_empty() {
                    format!("Prompt {}", idx + 1)
                } else {
                    single_p
                };
                NotchAiPromptUi {
                    id: p.id.clone().into(),
                    session_id: p.session_id.clone().into(),
                    provider_id: p.provider_id.clone().into(),
                    provider_name: p.provider_name.clone().into(),
                    project_name: p.project_name.clone().into(),
                    kind: p.kind.clone().into(),
                    title: p.title.clone().into(),
                    prompt_text: p.prompt_text.clone().into(),
                    opt1: p.options.first().cloned().unwrap_or_default().into(),
                    opt2: p.options.get(1).cloned().unwrap_or_default().into(),
                    opt3: p.options.get(2).cloned().unwrap_or_default().into(),
                    is_test: p.is_test,
                    tab_label: short_label.into(),
                }
            })
            .collect();
        let len = ui_prompts.len() as i32;
        ui.set_ai_prompts(ModelRc::from(Rc::new(VecModel::from(ui_prompts))));
        if len == 0 {
            ui.set_ai_prompt_active_index(0);
            ui.set_ai_prompt_reply_draft("".into());
            notch_window::set_keyboard_focus_enabled(false);
            if ui.get_ai_subtab() == 1 {
                ui.set_ai_subtab(0);
            }
        } else {
            if !had_prompts {
                ui.set_ai_subtab(1);
            }
            let cur = ui.get_ai_prompt_active_index();
            if cur >= len || cur < 0 {
                ui.set_ai_prompt_active_index(0);
            }
        }
    }

    // 10. Music Activity, Volume & Lyrics (reuses `music` + `notch_lyrics`)
    let vol_due = rcache
        .last_vol_check
        .map(|t| t.elapsed() >= Duration::from_millis(1500))
        .unwrap_or(true);
    if vol_due && (track.has_media || expanded) {
        rcache.last_vol_check = Some(Instant::now());
        let (vol, muted) = music::get_app_volume(&track.raw_app_id, &track.source_app);
        ui.set_music_volume(vol);
        ui.set_music_muted(muted);
    }

    ui.set_music_has_media(track.has_media);
    ui.set_music_is_playing(track.is_playing);
    if ui.get_music_title().as_str() != track.title {
        ui.set_music_title(track.title.clone().into());
    }
    if ui.get_music_artist().as_str() != track.artist {
        ui.set_music_artist(track.artist.clone().into());
    }
    if ui.get_music_album().as_str() != track.album {
        ui.set_music_album(track.album.clone().into());
    }
    if ui.get_music_source().as_str() != track.source_app {
        ui.set_music_source(track.source_app.clone().into());
    }
    ui.set_music_session_count(track.session_count as i32);
    ui.set_music_can_seek(track.can_seek && track.duration_secs > 0.0);
    if ui.get_show_lyrics() != ctrl.show_lyrics {
        ui.set_show_lyrics(ctrl.show_lyrics);
    }

    let live_pos = track.live_position_secs();
    let music_prog = if track.duration_secs > 0.0 {
        (live_pos / track.duration_secs).clamp(0.0, 1.0) as f32
    } else {
        0.0
    };
    ui.set_music_progress(music_prog);
    let pos_str = format_mm_ss(live_pos);
    let dur_str = format_mm_ss(track.duration_secs);
    if ui.get_music_pos_text().as_str() != pos_str {
        ui.set_music_pos_text(pos_str.into());
    }
    if ui.get_music_dur_text().as_str() != dur_str {
        ui.set_music_dur_text(dur_str.into());
    }

    // Cached album artwork (never re-uploads when track unchanged)
    if track.has_media {
        if let Some(ref thumb) = track.thumbnail {
            let key = format!(
                "{}|{}|{}x{}",
                track.title, track.artist, thumb.width, thumb.height
            );
            if key != rcache.last_music_thumb_key {
                let img = Image::from_rgba8(SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(
                    &thumb.rgba,
                    thumb.width,
                    thumb.height,
                ));
                rcache.last_music_thumb_key = key;
                rcache.cached_music_thumb = img.clone();
                ui.set_music_thumb(img);
            }
            if !ui.get_music_has_thumb() {
                ui.set_music_has_thumb(true);
            }
        } else if ui.get_music_has_thumb() {
            rcache.last_music_thumb_key.clear();
            rcache.cached_music_thumb = Image::default();
            ui.set_music_has_thumb(false);
            ui.set_music_thumb(Image::default());
        }
    } else if ui.get_music_has_thumb() {
        rcache.last_music_thumb_key.clear();
        rcache.cached_music_thumb = Image::default();
        ui.set_music_has_thumb(false);
        ui.set_music_thumb(Image::default());
    }

    // Lyrics View & Minimized Mini-Lyric update (runs whenever Lyrics toggle is ON and media is active)
    let update_mini_lyric = |cur_text: &str, next_text: &str| {
        let combined = format!("{cur_text}\n{next_text}");
        if ui.get_mini_lyric_text().as_str() != combined {
            ui.set_mini_lyric_text(combined.into());
            let next_slot = !ui.get_mini_lyric_slot();
            if next_slot {
                ui.set_mini_lyric_b(cur_text.into());
                ui.set_mini_lyric_next_b(next_text.into());
            } else {
                ui.set_mini_lyric_a(cur_text.into());
                ui.set_mini_lyric_next_a(next_text.into());
            }
            ui.set_mini_lyric_slot(next_slot);
        }
    };
    if ctrl.show_lyrics && track.has_media {
        let lyr_state = notch_lyrics::get_or_fetch_lyrics(
            &track.title,
            &track.artist,
            &track.album,
            track.duration_secs,
            true,
        );
        match lyr_state {
            notch_lyrics::LyricsState::Synced(lines) => {
                // +0.55s lookahead compensates Windows GSMTC timeline lag so lines highlight on-beat
                let active_idx = notch_lyrics::active_lyric_index(&lines, live_pos + 0.55);
                let sig = format!(
                    "synced|{}|{}|{}|{}",
                    track.title,
                    track.artist,
                    lines.len(),
                    active_idx
                );
                if force || sig != rcache.last_lyrics_sig {
                    let newly_loaded = !rcache.last_lyrics_sig.starts_with(&format!("synced|{}|{}|", track.title, track.artist));
                    rcache.last_lyrics_sig = sig;
                    ui.set_lyrics_status("synced".into());
                    ui.set_lyrics_message("".into());
                    ui.set_lyrics_active_index(active_idx);

                    // Compute normalized vertical ratio (0.0..=1.0) accounting for wrapped multi-line
                    // lyrics so Slint auto-calibrates against the actual rendered `lyr-col.preferred-height`.
                    let mut cum_y = 0.0f32;
                    let mut total_y = 0.0f32;
                    let target_i = active_idx.max(0) as usize;
                    for (i, l) in lines.iter().enumerate() {
                        let chars = l.text.chars().count().max(1);
                        let wrapped_lines = ((chars + 47) / 48).max(1) as f32;
                        let line_h = wrapped_lines * 18.0 + 8.0;
                        if i < target_i {
                            cum_y += line_h;
                        } else if i == target_i {
                            cum_y += line_h * 0.5;
                        }
                        total_y += line_h;
                    }
                    let ratio = if total_y > 1.0 {
                        (cum_y / total_y).clamp(0.0, 1.0)
                    } else {
                        0.0
                    };
                    ui.set_lyrics_active_y(16.0 + cum_y);
                    ui.set_lyrics_active_ratio(ratio);

                    let (mini_cur, mini_next) = if active_idx < 0 {
                        // Instrumental intro before first vocal line
                        let next = lines.first().map(|l| l.text.as_str()).unwrap_or("");
                        ("....", next)
                    } else {
                        let idx = active_idx as usize;
                        let cur = lines
                            .get(idx)
                            .map(|l| l.text.as_str())
                            .filter(|s| !s.trim().is_empty())
                            .unwrap_or("....");
                        let next = lines
                            .get(idx + 1)
                            .map(|l| l.text.as_str())
                            .unwrap_or("");
                        (cur, next)
                    };
                    update_mini_lyric(mini_cur, mini_next);
                    // Only rebuild the Slint VecModel when the song's lyrics actually load/change!
                    // Active line highlighting uses `idx == root.lyrics-active-index` in Slint,
                    // preventing viewport-height resets that broke auto-scroll sync.
                    if force || newly_loaded {
                        let ui_lines: Vec<NotchLyricLineUi> = lines
                            .iter()
                            .map(|l| NotchLyricLineUi {
                                text: l.text.clone().into(),
                                is_active: false,
                            })
                            .collect();
                        ui.set_lyrics_lines(ModelRc::from(Rc::new(VecModel::from(ui_lines))));
                        ui.set_lyrics_sync_bump(ui.get_lyrics_sync_bump().wrapping_add(1));
                    }
                }
            }
            notch_lyrics::LyricsState::Plain(lines) => {
                let sig = format!("plain|{}|{}|{}", track.title, track.artist, lines.len());
                if force || sig != rcache.last_lyrics_sig {
                    rcache.last_lyrics_sig = sig;
                    ui.set_lyrics_status("plain".into());
                    ui.set_lyrics_message("".into());
                    let cur = lines.first().map(|l| l.text.as_str()).unwrap_or("....");
                    let next = lines.get(1).map(|l| l.text.as_str()).unwrap_or("");
                    update_mini_lyric(cur, next);
                    let ui_lines: Vec<NotchLyricLineUi> = lines
                        .iter()
                        .map(|l| NotchLyricLineUi {
                            text: l.text.clone().into(),
                            is_active: false,
                        })
                        .collect();
                    ui.set_lyrics_lines(ModelRc::from(Rc::new(VecModel::from(ui_lines))));
                }
            }
            notch_lyrics::LyricsState::Loading => {
                let sig = format!("loading|{}|{}", track.title, track.artist);
                if force || sig != rcache.last_lyrics_sig {
                    rcache.last_lyrics_sig = sig;
                    ui.set_lyrics_status("loading".into());
                    ui.set_lyrics_message("Searching lyrics...".into());
                    update_mini_lyric("Searching lyrics...", "");
                    ui.set_lyrics_lines(ModelRc::default());
                }
            }
            notch_lyrics::LyricsState::Unavailable(msg) => {
                let sig = format!("unavail|{}|{}|{}", track.title, track.artist, msg);
                if force || sig != rcache.last_lyrics_sig {
                    rcache.last_lyrics_sig = sig;
                    ui.set_lyrics_status("unavailable".into());
                    ui.set_lyrics_message(msg.clone().into());
                    update_mini_lyric(&msg, "");
                    ui.set_lyrics_lines(ModelRc::default());
                }
            }
            notch_lyrics::LyricsState::Idle => {}
        }
    } else if !ui.get_mini_lyric_text().is_empty() {
        update_mini_lyric("", "");
    }

    // 11. Library File Shelf & Screenshot Activity
    let ocr_dirty = notch_ocr::take_dirty();
    let (ocr_busy, ocr_status) = notch_ocr::ui_snapshot();
    if force
        || ocr_dirty
        || ocr_busy != rcache.last_ocr_busy
        || ocr_status != rcache.last_ocr_status
    {
        rcache.last_ocr_busy = ocr_busy;
        rcache.last_ocr_status = ocr_status.clone();
        if ui.get_ocr_busy() != ocr_busy {
            ui.set_ocr_busy(ocr_busy);
        }
        if ui.get_ocr_status().as_str() != ocr_status {
            ui.set_ocr_status(ocr_status.into());
        }
    }
    let shot_capturing = notch_screenshot::is_capturing();
    if shot_capturing != rcache.last_shot_capturing {
        rcache.last_shot_capturing = shot_capturing;
        ui.set_shot_capturing(shot_capturing);
    }
    let shot_dirty = notch_screenshot::take_dirty();
    let shelf_seq = notch_shelf::seq();
    if force || shot_dirty || shelf_seq != rcache.last_shelf_seq {
        rcache.last_shelf_seq = shelf_seq;
        let all_items = notch_shelf::items();
        let total = all_items.len();
        let cards = notch_shelf::cards(6);
        rcache.cached_shot_count = cards.len();
        if ui.get_shelf_has_items() != (total > 0) {
            ui.set_shelf_has_items(total > 0);
        }
        if ui.get_shelf_count() != total as i32 {
            ui.set_shelf_count(total as i32);
        }

        // Subtle staggered vertical offsets & slight left tilt for natural Polaroid-stack feel
        const Y_OFFSETS: [f32; 6] = [4.0, 10.0, 2.0, 9.0, 3.0, 10.0];
        const LEFT_ANGLES: [f32; 6] = [-5.5, -2.2, -7.0, -3.2, -6.2, -1.8];
        let ui_cards: Vec<NotchShotCardUi> = cards
            .into_iter()
            .enumerate()
            .map(|(i, c)| {
                let (has_thumb, thumb_img) = match c.thumb {
                    Some(ref t) => (
                        true,
                        Image::from_rgba8(SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(
                            &t.rgba,
                            t.width,
                            t.height,
                        )),
                    ),
                    None => (false, Image::default()),
                };
                NotchShotCardUi {
                    id: c.id.into(),
                    name: c.name.into(),
                    kind: c.kind.into(),
                    thumb: thumb_img,
                    has_thumb,
                    base_x: 10.0 + (i as f32) * 72.0,
                    y_offset: Y_OFFSETS[i % Y_OFFSETS.len()],
                    angle_deg: LEFT_ANGLES[i % LEFT_ANGLES.len()],
                }
            })
            .collect();
        ui.set_shot_history(ModelRc::from(Rc::new(VecModel::from(ui_cards))));

        // Re-check bounds if Library transitioned empty <-> populated
        let updated_size = ctrl.desired_logical_size_with_media(
            visual_mode,
            rcache.cached_shot_count > 0,
            track.has_media,
            drag_trash_visible,
            compact_ai_badge_visible,
        );
        if updated_size != rcache.last_logical_size {
            rcache.last_logical_size = updated_size;
            notch_window::set_logical_bounds(updated_size.0, updated_size.1);
        }

        if let Some(shot) = shot_latest {
            ui.set_shot_has_result(true);
            ui.set_shot_success(shot.success);
            if shot.status_message != rcache.last_shot_status {
                rcache.last_shot_status = shot.status_message.clone();
                ui.set_shot_status(shot.status_message.into());
            }
        } else if ui.get_shot_has_result() {
            rcache.last_shot_id = 0;
            rcache.last_shot_status.clear();
            ui.set_shot_has_result(false);
        }
    }

    // 12. System Page (and Home Peripherals footer): Peripherals, Multi-Device Audio + Mixer, & Display
    // All hardware I/O (SetupAPI, HID battery, DDC/CI I2C) runs on `orbit-sys-worker`
    // off-thread; UI thread only reads the cached snapshot in < 0.01ms (zero lag!).
    if expanded && ctrl.active_tab == notch::NotchTab::Home {
        let periph_due = rcache
            .last_sys_periph_check
            .map(|t| t.elapsed() >= Duration::from_secs(5))
            .unwrap_or(true);
        if periph_due {
            rcache.last_sys_periph_check = Some(Instant::now());
            notch_system::request_refresh(true, false, false);
        }
        let cur_seq = notch_system::snapshot_seq();
        if force || cur_seq != rcache.last_sys_seq || rcache.last_sys_periph_sig.is_empty() {
            let snap = notch_system::snapshot();
            let mut psig = String::new();
            for p in &snap.peripherals {
                psig.push_str(&format!(
                    "{}:{}:{}:{};",
                    p.kind, p.name, p.wireless, p.battery_percent
                ));
            }
            if force || psig != rcache.last_sys_periph_sig {
                rcache.last_sys_periph_sig = psig;
                let ui_periphs: Vec<NotchPeripheralUi> = snap
                    .peripherals
                    .into_iter()
                    .map(|p| NotchPeripheralUi {
                        id: p.id.into(),
                        name: p.name.into(),
                        kind: p.kind.into(),
                        wireless: p.wireless,
                        battery_percent: p.battery_percent,
                    })
                    .collect();
                ui.set_sys_peripherals(ModelRc::from(Rc::new(VecModel::from(ui_periphs))));
            }
        }
    }

    if expanded && ctrl.active_tab == notch::NotchTab::System {
        let audio_due = rcache
            .last_sys_audio_check
            .map(|t| t.elapsed() >= Duration::from_secs(2))
            .unwrap_or(true);
        let periph_due = rcache
            .last_sys_periph_check
            .map(|t| t.elapsed() >= Duration::from_secs(3))
            .unwrap_or(true);
        let display_due = rcache
            .last_sys_display_check
            .map(|t| t.elapsed() >= Duration::from_secs(15))
            .unwrap_or(true);

        if audio_due || periph_due || display_due {
            let now = Instant::now();
            if audio_due {
                rcache.last_sys_audio_check = Some(now);
            }
            if periph_due {
                rcache.last_sys_periph_check = Some(now);
            }
            if display_due {
                rcache.last_sys_display_check = Some(now);
            }
            notch_system::request_refresh(periph_due, audio_due, display_due);
        }

        let ka = notch_system::is_keep_awake();
        if ui.get_sys_keep_awake() != ka {
            ui.set_sys_keep_awake(ka);
        }

        // Live CPU / RAM / GPU / VRAM tiles from the native System Monitor
        let metrics = sysmon::get_system_metrics(1);
        let perf_sig = format!(
            "{:.1}|{:.1}|{:.2}/{:.2}|{:?}|{:?}/{:?}|{}",
            metrics.cpu_percent,
            metrics.ram_percent,
            metrics.ram_used_gb,
            metrics.ram_total_gb,
            metrics.gpu_percent,
            metrics.vram_used_gb,
            metrics.vram_total_gb,
            metrics.gpu_name
        );
        if force || perf_sig != rcache.last_perf_sig {
            rcache.last_perf_sig = perf_sig;
            let cpu_pct = metrics.cpu_percent.clamp(0.0, 100.0);
            let ram_pct = metrics.ram_percent.clamp(0.0, 100.0);
            let gpu_name_short: String = metrics.gpu_name.chars().take(22).collect();
            let gpu_tile = match metrics.gpu_percent {
                Some(p) => NotchPerfTileUi {
                    label: "GPU".into(),
                    value: format!("{}%", p.round() as i32).into(),
                    detail: if gpu_name_short.is_empty() {
                        "GPU load".into()
                    } else {
                        gpu_name_short.clone().into()
                    },
                    pct: p.clamp(0.0, 100.0),
                    has_pct: true,
                },
                None => NotchPerfTileUi {
                    label: "GPU".into(),
                    value: "--".into(),
                    detail: "Unavailable".into(),
                    pct: 0.0,
                    has_pct: false,
                },
            };
            let vram_tile = match (metrics.vram_used_gb, metrics.vram_total_gb) {
                (Some(used), Some(total)) if total > 0.0 => NotchPerfTileUi {
                    label: "VRAM".into(),
                    value: format!("{}%", ((used / total) * 100.0).round() as i32).into(),
                    detail: format!("{used:.1}/{total:.1} GB").into(),
                    pct: ((used / total) * 100.0).clamp(0.0, 100.0),
                    has_pct: true,
                },
                _ => NotchPerfTileUi {
                    label: "VRAM".into(),
                    value: "--".into(),
                    detail: "Unavailable".into(),
                    pct: 0.0,
                    has_pct: false,
                },
            };
            let tiles = vec![
                NotchPerfTileUi {
                    label: "CPU".into(),
                    value: format!("{}%", cpu_pct.round() as i32).into(),
                    detail: "Processor load".into(),
                    pct: cpu_pct,
                    has_pct: true,
                },
                NotchPerfTileUi {
                    label: "RAM".into(),
                    value: format!("{}%", ram_pct.round() as i32).into(),
                    detail: format!("{:.1}/{:.1} GB", metrics.ram_used_gb, metrics.ram_total_gb).into(),
                    pct: ram_pct,
                    has_pct: true,
                },
                gpu_tile,
                vram_tile,
            ];
            ui.set_sys_perf_tiles(ModelRc::from(Rc::new(VecModel::from(tiles))));
        }

        let cur_seq = notch_system::snapshot_seq();
        if force || cur_seq != rcache.last_sys_seq {
            rcache.last_sys_seq = cur_seq;
            let snap = notch_system::snapshot();

            let mut sig = String::new();
            for d in snap.audio_outputs.iter().chain(snap.audio_inputs.iter()) {
                sig.push_str(&format!(
                    "{}:{}:{}:{:.2}:{};",
                    d.id, d.is_input, d.is_default, d.volume, d.muted
                ));
            }
            if force || sig != rcache.last_sys_audio_sig {
                rcache.last_sys_audio_sig = sig;
                let map_dev = |d: notch_system::AudioDeviceInfo| NotchAudioDeviceUi {
                    id: d.id.into(),
                    name: d.name.into(),
                    is_input: d.is_input,
                    is_default: d.is_default,
                    volume: d.volume,
                    volume_pct: (d.volume * 100.0).round() as i32,
                    muted: d.muted,
                };
                let ui_out: Vec<NotchAudioDeviceUi> =
                    snap.audio_outputs.into_iter().map(map_dev).collect();
                let ui_in: Vec<NotchAudioDeviceUi> =
                    snap.audio_inputs.into_iter().map(map_dev).collect();
                ui.set_sys_audio_outputs(ModelRc::from(Rc::new(VecModel::from(ui_out))));
                ui.set_sys_audio_inputs(ModelRc::from(Rc::new(VecModel::from(ui_in))));
            }

            let mut apps_sig = String::new();
            for a in &snap.audio_apps {
                apps_sig.push_str(&format!(
                    "{}:{}:{:.2}:{};",
                    a.key, a.app_name, a.volume, a.muted
                ));
            }
            if force || apps_sig != rcache.last_sys_apps_sig {
                rcache.last_sys_apps_sig = apps_sig;
                let ui_apps: Vec<NotchAudioAppUi> = snap
                    .audio_apps
                    .into_iter()
                    .map(|a| NotchAudioAppUi {
                        key: a.key.into(),
                        app_name: a.app_name.into(),
                        device_short: a.device_short.into(),
                        volume: a.volume,
                        volume_pct: (a.volume * 100.0).round() as i32,
                        muted: a.muted,
                    })
                    .collect();
                ui.set_sys_audio_apps(ModelRc::from(Rc::new(VecModel::from(ui_apps))));
            }

            let mut psig = String::new();
            for p in &snap.peripherals {
                psig.push_str(&format!(
                    "{}:{}:{}:{};",
                    p.kind, p.name, p.wireless, p.battery_percent
                ));
            }
            if force || psig != rcache.last_sys_periph_sig {
                rcache.last_sys_periph_sig = psig;
                let ui_periphs: Vec<NotchPeripheralUi> = snap
                    .peripherals
                    .into_iter()
                    .map(|p| NotchPeripheralUi {
                        id: p.id.into(),
                        name: p.name.into(),
                        kind: p.kind.into(),
                        wireless: p.wireless,
                        battery_percent: p.battery_percent,
                    })
                    .collect();
                ui.set_sys_peripherals(ModelRc::from(Rc::new(VecModel::from(ui_periphs))));
            }

            let mut dsig = String::new();
            for m in &snap.displays {
                dsig.push_str(&format!("{}:{}:{};", m.index, m.name, m.brightness));
            }
            if force || dsig != rcache.last_sys_display_sig {
                rcache.last_sys_display_sig = dsig;
                let ui_disp: Vec<NotchDisplayUi> = snap
                    .displays
                    .into_iter()
                    .map(|m| NotchDisplayUi {
                        index: m.index,
                        name: m.name.into(),
                        brightness: m.brightness,
                    })
                    .collect();
                ui.set_sys_displays(ModelRc::from(Rc::new(VecModel::from(ui_disp))));
            }
        }
    }
}
