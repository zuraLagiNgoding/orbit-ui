# Graph Report - orbit  (2026-11-28)

## Corpus Check
- 28 files · ~106,730 words
- Verdict: corpus is large enough that graph structure adds value.
- Unclassified: 7 file(s) not represented in the graph (top: .slint 2, (none) 1, .manifest 1)

## Summary
- 2017 nodes · 4410 edges · 113 communities (76 shown, 37 thin omitted)
- Extraction: 96% EXTRACTED · 4% INFERRED · 0% AMBIGUOUS · INFERRED: 155 edges (avg confidence: 0.84)
- Token cost: 0 input · 0 output

## Graph Freshness
- Built from commit: `1369d7c2`
- Run `git rev-parse HEAD` and compare to check if the graph is stale.
- Run `graphify update .` after code changes (no API cost).

## Community Hubs (Navigation)
- Win32 Dialog Controls
- LauncherConfig
- ai_monitor.rs
- Window Chrome & DWM
- COM File Dialog & GDI
- Window Enumeration & Console
- Single-Instance & Pixel Buffers
- Management Test Suite
- Shell Context Menu Win32
- Shell Icon Extraction COM
- Media Session Playback
- System Monitor Metrics
- Registry & Autostart
- StickyLineItem
- compute_grid_columns
- Add-App Dialog UI
- inspect_uninstall_subkey
- Desktop WorkerW Host
- UI Model Cache
- IconData
- cache.rs
- DiscoverySource
- NotchConfig
- discover_applications_progressive
- WidgetRecord
- notch_system.rs
- clamp_widget_span
- ImageWidgetConfig
- Text Alignment Icons
- widget_cells_overlap_any
- show_file_context_menu
- notch_window.rs
- LauncherConfig
- log.rs
- get_service
- notch_screenshot.rs
- notch_quick.rs
- notch_dnd.rs
- Media Control Icons
- Folder Action Icons
- tray.rs
- Graphify Usage Rules
- NotchController
- AI Widget Icons
- Orbit App Logo
- Monitor & Alert Icons
- Todo Icons
- Chevron Icons
- Add Icons
- Edit & Notes Icons
- Delete & Close Icons
- Active Picker Handle
- Clock Icon
- Drag Handle Icon
- Image Icon
- Repeat Icon
- Settings Icon
- Skip Back Icon
- Skip Forward Icon
- Orbit Crate
- notch_lyrics.rs
- enumerate_flow
- config.rs
- .ensure_consistency
- notch_hwnd
- handle_http_connection
- process_statusline
- setup_dynamic_notch
- capture_and_save
- FileDataObject_Impl
- tray_wnd_proc
- trigger_capture
- ensure_worker_started
- .as_str
- list_peripherals
- .Drop
- get_available_providers
- collect_hmonitors
- on_clipboard_update
- ensure_com_sta
- record_history_entry
- BOOL
- start_maintenance_loop
- list_audio_app_sessions
- notch.rs
- process_incoming_event_with_origin
- init_history_and_watchers
- format_clock_and_date
- CaptureMode
- dragged_library
- Dxva2Fns
- GUID
- AtomicBool
- ApplicationDeduplicator
- DISCOVERY_CACHE
- TASKBAR_CREATED_MSG

## God Nodes (most connected - your core abstractions)
1. `LauncherConfig` - 134 edges
2. `save()` - 82 edges
3. `run()` - 55 edges
4. `WidgetRecord` - 31 edges
5. `NotchController` - 29 edges
6. `get_service()` - 26 edges
7. `AppRecord` - 25 edges
8. `IconData` - 24 edges
9. `WidgetType` - 23 edges
10. `NotchConfig` - 22 edges

## Surprising Connections (you probably didn't know these)
- `test_refinement_20_music_and_sysmon_widgets()` --calls--> `registry_entry()`  [INFERRED]
  tests/management_test.rs → src/widgets.rs
- `test_free_grid_placement_items_and_rejections()` --calls--> `compute_grid_columns()`  [INFERRED]
  tests/management_test.rs → src/widgets.rs
- `test_group_folder_free_placement_and_internal_integrity()` --calls--> `compute_grid_columns()`  [INFERRED]
  tests/management_test.rs → src/widgets.rs
- `test_ai_agent_monitor_widget_and_service()` --calls--> `registry_entry()`  [INFERRED]
  tests/management_test.rs → src/widgets.rs
- `test_image_widget_exact_occupancy_all_dimensions()` --calls--> `compute_grid_columns()`  [INFERRED]
  tests/management_test.rs → src/widgets.rs

## Import Cycles
- 3-file cycle: `src/apps.rs -> src/config.rs -> src/widgets.rs -> src/apps.rs`

## Hyperedges (group relationships)
- **App Folder Management Actions** — assets_icons_folder, assets_icons_folder_plus, assets_icons_folder_minus, assets_icons_folder_input [INFERRED 0.85]
- **Music Widget Media Controls** — assets_icons_music, assets_icons_play, assets_icons_pause, assets_icons_play_dark, assets_icons_pause_dark, assets_icons_skip_back, assets_icons_skip_forward, assets_icons_repeat [INFERRED 0.85]

## Communities (113 total, 37 thin omitted)

### Community 0 - "Win32 Dialog Controls"
Cohesion: 0.01
Nodes (11): BN_CLICKED, EN_CHANGE, IDC_APP_LISTVIEW, IDC_BROWSE_FILE, IDC_FILTER_LABEL, IDC_SEARCH_EDIT, IDC_SOURCE_COMBO, IDC_SOURCE_LABEL (+3 more)

### Community 1 - "LauncherConfig"
Cohesion: 0.11
Nodes (4): save(), step_font_weight(), sync_note_legacy(), generate_widget_entity_id()

### Community 2 - "ai_monitor.rs"
Cohesion: 0.08
Nodes (33): agy_hook_command(), agy_hook_install_and_uninstall_roundtrip(), agy_hooks_path(), agy_statusline_command(), atomic_write_json(), check_and_clear_dirty(), CURL_BIN, days_from_civil() (+25 more)

### Community 3 - "Window Chrome & DWM"
Cohesion: 0.03
Nodes (10): BLUR_TEX_H, BLUR_TEX_W, capture_blurred_desktop_backdrop(), DROP_HANDLER, gaussian_blur_rgba(), MAIN_HWND, PW_RENDERFULLCONTENT, STATIC_WALLPAPER_CACHE (+2 more)

### Community 4 - "COM File Dialog & GDI"
Cohesion: 0.05
Nodes (40): ID_COUNTER, ACTIVE_CELL_HEIGHT, ACTIVE_CELL_WIDTH, ACTIVE_CUSTOM_COLUMNS, ACTIVE_H_GAP, ACTIVE_ICON_SIZE, ACTIVE_V_GAP, default_clock_alignment() (+32 more)

### Community 5 - "Window Enumeration & Console"
Cohesion: 0.04
Nodes (12): activate(), AF_INET, ancestor_chain(), CHAIN_STOP, console_window_of(), creation_time(), focus_process_chain(), is_user_window() (+4 more)

### Community 6 - "Single-Instance & Pixel Buffers"
Cohesion: 0.04
Nodes (44): MenuEntry, Item, Separator, Submenu, ACTIVE_BLUR_RADIUS, app_action_entries(), app_info_entries(), apply_dock_settings_command() (+36 more)

### Community 7 - "Management Test Suite"
Cohesion: 0.07
Nodes (12): ConfigBackupGuard, test_add_from_path(), test_clean_application_titles_never_use_comments(), test_config_crud(), test_free_grid_placement_items_and_rejections(), test_group_folder_free_placement_and_internal_integrity(), test_native_context_menus(), test_persistent_dock_pin_reorder_position_and_persistence() (+4 more)

### Community 8 - "Shell Context Menu Win32"
Cohesion: 0.05
Nodes (5): CMIC_MASK_PTINVOKE, CMIC_MASK_UNICODE, cursor_or(), cursor_pos(), CUSTOM_CMD_BASE

### Community 9 - "Shell Icon Extraction COM"
Cohesion: 0.05
Nodes (8): ComGuard, ICON_PX, launch(), launch_blocking(), launch_record(), launch_record_blocking(), resolve_shortcut(), ShortcutInfo

### Community 10 - "Media Session Playback"
Cohesion: 0.08
Nodes (34): adjust_app_volume(), adjust_system_volume(), clean_app_name(), CONTROLLER, cycle_media_session(), decode_thumbnail_bytes(), ensure_worker(), execute_session_cmd() (+26 more)

### Community 11 - "System Monitor Metrics"
Cohesion: 0.09
Nodes (11): filetime_to_u64(), get_sysmon_state(), get_system_metrics(), pwstr_ends_with(), query_dxgi_vram(), query_gpu_percent(), read_system_times_raw(), resolve_vram_adapter() (+3 more)

### Community 12 - "Registry & Autostart"
Cohesion: 0.07
Nodes (19): check(), CREATE_NO_WINDOW, disable(), disable_explorer_startup_delay(), enable(), LEGACY_VALUE_NAME, register_logon_scheduled_task(), RUN_KEY (+11 more)

### Community 13 - "StickyLineItem"
Cohesion: 0.20
Nodes (7): default_line_type(), default_note_color(), default_note_format_mode(), StickyChecklistItem, StickyLineItem, StickyNoteItem, TextSpan

### Community 14 - "compute_grid_columns"
Cohesion: 0.31
Nodes (18): sync_orbit_theme(), workspace_layout_fingerprint(), workspace_widgets_structure_fingerprint(), active_cell_height(), active_cell_width(), active_h_gap(), active_icon_size(), active_v_gap() (+10 more)

### Community 15 - "Add-App Dialog UI"
Cohesion: 0.18
Nodes (18): pick_application_file(), clear_discovery_cache(), copy_text_to_clipboard(), EditHistoryState, filter_edit_subclass_proc(), handle_add_selected(), handle_browse_file(), icon_data_to_hicon_20() (+10 more)

### Community 16 - "inspect_uninstall_subkey"
Cohesion: 0.29
Nodes (7): enumerate_uninstall_registry_view(), find_primary_exe_in_install_dir(), inspect_uninstall_subkey(), is_noise_executable(), parse_executable_from_display_icon(), read_reg_dword(), read_reg_sz()

### Community 17 - "Desktop WorkerW Host"
Cohesion: 0.16
Nodes (18): attach(), capture_live_wallpaper_320x180(), class_name(), collect_desktop_windows(), collect_wallpaper_children(), desktop_host(), ensure_geometry(), find_workerw() (+10 more)

### Community 18 - "UI Model Cache"
Cohesion: 0.13
Nodes (12): current_screen_and_columns(), load_icon_image_from_disk(), MenuGuard, NotchRenderCache, refresh_dock_model(), refresh_grid_model(), refresh_widgets_model(), release_stale_pointer() (+4 more)

### Community 19 - "IconData"
Cohesion: 0.15
Nodes (19): extract_icon(), extract_icon_from_path(), extract_icon_from_path_sized(), extract_icon_sized(), hbitmap_to_rgba(), IconData, is_full_bleed(), trim_to_content() (+11 more)

### Community 20 - "cache.rs"
Cohesion: 0.12
Nodes (16): find_rc_exe(), main(), add_from_path(), AppPayload, refresh_worker(), cache_dir(), CACHE_VERSION, data_dir() (+8 more)

### Community 21 - "DiscoverySource"
Cohesion: 0.33
Nodes (5): DiscoverySource, InstalledRegistry, PackagedApp, StartMenuCommon, StartMenuUser

### Community 22 - "NotchConfig"
Cohesion: 0.23
Nodes (6): NotchConfig, now_epoch_ms(), now_epoch_secs(), QuickInfoEngine, start_alert_sound(), stop_alert_sound()

### Community 23 - "discover_applications_progressive"
Cohesion: 0.19
Nodes (16): display_name(), enumerate(), is_noise(), resolve_executable_display_name(), resolve_installed_display_name(), resolve_packaged_display_name(), resolve_shortcut_display_name(), strip_file_extensions_and_shortcut_suffix() (+8 more)

### Community 24 - "WidgetRecord"
Cohesion: 0.07
Nodes (21): AiMonitorWidgetConfig, default_sysmon_refresh(), MusicWidgetConfig, parse_line_format(), registry_entry(), StickyNotesWidgetConfig, SystemMonitorWidgetConfig, TodoListWidgetConfig (+13 more)

### Community 25 - "notch_system.rs"
Cohesion: 0.03
Nodes (7): KEEP_AWAKE_ENABLED, PhysicalMonitor, PKEY_DEVICE_FRIENDLY_NAME, WORKER_STARTED, XInputBatteryInfo, XInputGamepad, XInputState

### Community 26 - "clamp_widget_span"
Cohesion: 0.42
Nodes (10): resolve_widget_resize(), advance_reading_pos(), clamp_columns(), clamp_widget_span(), detect_packed_widgets(), find_first_free_rect(), insert_widget_into_grid_order(), mark_rect_occupied() (+2 more)

### Community 27 - "ImageWidgetConfig"
Cohesion: 0.29
Nodes (4): CoverTransform, default_image_display_mode(), default_slideshow_interval(), ImageWidgetConfig

### Community 28 - "Text Alignment Icons"
Cohesion: 0.22
Nodes (6): Align Center Icon (centered text lines, white stroke), Text Alignment Control (center), Align Left Icon (left-aligned text lines, white stroke 24x24), Text Alignment Control (left), Align Right Icon (right-justified text lines, white stroke, 24x24), Text Alignment Control (right)

### Community 29 - "widget_cells_overlap_any"
Cohesion: 0.39
Nodes (8): cells_overlap(), compute_app_grid_positions(), find_initial_widget_grid_position(), widget_cells_overlap_any(), test_image_widget_exact_occupancy_all_dimensions(), test_mixed_layout_multi_cell_widgets_and_apps_reflow_no_overlap(), test_unified_grid_multi_cell_reflow_and_legacy_migration(), test_widget_system_foundation_and_persistence()

### Community 30 - "show_file_context_menu"
Cohesion: 0.18
Nodes (12): register_focus_protocol(), build_popup(), handle_menu_message(), normalize_file_path(), open_file_location(), prepend_entries(), set_active_menu(), shell_verb() (+4 more)

### Community 31 - "notch_window.rs"
Cohesion: 0.03
Nodes (14): ACTIVE_FULL_HEIGHT, ACTIVE_INCLUDE_WINGS, ACTIVE_PILL_H, ACTIVE_PILL_W, is_cursor_over_active_notch(), is_cursor_over_active_notch_rect(), LOGICAL_H, LOGICAL_W (+6 more)

### Community 32 - "LauncherConfig"
Cohesion: 0.11
Nodes (5): AppRecord, DockConfig, generate_unique_id(), LauncherConfig, normalize_layout()

### Community 33 - "log.rs"
Cohesion: 0.31
Nodes (3): LOG, log!, write()

### Community 34 - "get_service"
Cohesion: 0.16
Nodes (22): agy_hook_classification_and_normalization(), canonical_provider_id(), clear_qa_items(), dismiss_qa_item(), dismiss_session(), get_qa_items(), get_service(), inject_test_attention_session() (+14 more)

### Community 35 - "notch_screenshot.rs"
Cohesion: 0.04
Nodes (7): CF_DIB, MAX_HISTORY_ENTRIES, MAX_STACK_THUMBS, REGION_ACTIVE, SELF_CLIPBOARD_UNTIL_MS, STACK_THUMB_PX, WATCHERS_STARTED

### Community 36 - "notch_quick.rs"
Cohesion: 0.10
Nodes (8): BatteryStatus, format_alarm_time(), format_countdown(), format_repeat_days(), query_battery_status(), RingingAlert, SOUND_ACTIVE, test_dynamic_notch_timer_and_alarm_engine()

### Community 37 - "notch_dnd.rs"
Cohesion: 0.04
Nodes (4): FileDataObject, is_drag_trash_visible(), is_system_item_drag_active(), SimpleDropSource

### Community 38 - "Media Control Icons"
Cohesion: 0.40
Nodes (5): Music Icon (music widget), Pause Icon, Pause Icon (dark variant), Play Icon, Play Icon (dark variant)

### Community 39 - "Folder Action Icons"
Cohesion: 0.50
Nodes (4): Folder Icon, Folder Input Icon (move into folder), Folder Minus Icon (remove from folder), Folder Plus Icon (create folder)

### Community 40 - "tray.rs"
Cohesion: 0.04
Nodes (9): CMD_EXIT, CMD_RESTART, CMD_SHOW_NOTCH, RESTART_REQUESTED, SHOW_NOTCH_REQUESTED, TRAY_ICON_ID, TRAY_RETRY_TIMER_ID, WM_TRAY_SHUTDOWN (+1 more)

### Community 42 - "NotchController"
Cohesion: 0.07
Nodes (21): NotchController, NotchPriority, AiAttention, Alarm, Music, QuickInfo, Screenshot, SystemAlert (+13 more)

### Community 43 - "AI Widget Icons"
Cohesion: 0.67
Nodes (3): Bot Icon (AI monitor), Sparkles Icon (AI), Terminal Icon

### Community 44 - "Orbit App Logo"
Cohesion: 1.00
Nodes (3): Orbit App Logo, Connected Ring Nodes Motif, Diagonal Orbit Arcs Motif

### Community 61 - "notch_lyrics.rs"
Cohesion: 0.08
Nodes (20): active_lyric_index(), cache(), fetch_lrclib(), get_or_fetch_lyrics(), LyricLine, LYRICS_CACHE, LyricsCache, LyricsState (+12 more)

### Community 62 - "enumerate_flow"
Cohesion: 0.33
Nodes (4): AudioDeviceInfo, enumerate_flow(), list_audio_devices(), read_device_friendly_name()

### Community 63 - "config.rs"
Cohesion: 0.09
Nodes (29): AppDragResolution, config_backup_path(), config_path(), config_startup_backup_path(), CONFIG_VERSION, default_accent_color(), default_app_label_size(), default_app_tile_opacity() (+21 more)

### Community 64 - ".ensure_consistency"
Cohesion: 0.17
Nodes (3): normalize_grid_order(), WorkspaceRecord, resolve_widget_grid_placement()

### Community 65 - "notch_hwnd"
Cohesion: 0.12
Nodes (18): window_metrics(), register_notch_drop_target(), trigger_capture_at_cursor(), apply_bounds(), apply_hrgn(), attach(), compute_target_region(), initial_physical_rect() (+10 more)

### Community 66 - "handle_http_connection"
Cohesion: 0.40
Nodes (5): decode_chunked_body(), find_subsequence(), handle_http_connection(), init_service(), start_listener_loop()

### Community 69 - "process_statusline"
Cohesion: 0.17
Nodes (19): agy_official_statusline_payload_and_disabled_bucket(), agy_statusline_quota_and_multi_provider_usage(), all_usage(), chunked_body_decoding_and_test_store_isolation(), current_usage(), epoch_parsing_and_windows(), format_duration_short(), parse_agy_quota_windows() (+11 more)

### Community 71 - "setup_dynamic_notch"
Cohesion: 0.20
Nodes (11): copy_history_item_to_clipboard(), copy_latest_to_clipboard(), copy_png_file_to_clipboard(), dismiss_latest(), get_history_file_path(), history_seq(), is_capturing(), open_latest_file() (+3 more)

### Community 72 - "capture_and_save"
Cohesion: 0.24
Nodes (12): capture_and_save(), capture_rect_rgba(), decode_square_thumbnail_from_file(), default_screenshot_dir(), downscale_preview(), latest_result(), make_error_result(), ScreenshotPreview (+4 more)

### Community 74 - "tray_wnd_proc"
Cohesion: 0.27
Nodes (8): add_tray_icon(), build_nid(), delete_tray_icon(), load_orbit_icon(), run_tray_thread(), show_context_menu(), shutdown(), tray_wnd_proc()

### Community 75 - "trigger_capture"
Cohesion: 0.16
Nodes (7): find_active_window_rect(), REGION_DRAG, region_drag(), region_wnd_proc(), RegionDrag, run_region_selector(), STATE

### Community 76 - "ensure_worker_started"
Cohesion: 0.18
Nodes (15): DisplayMonitorInfo, ensure_worker_started(), list_display_monitors(), load_dxva2(), queue_display_brightness(), request_refresh(), set_display_brightness(), snapshot() (+7 more)

### Community 77 - ".as_str"
Cohesion: 0.14
Nodes (7): DockPosition, Bottom, Left, Right, Top, DOCK_POSITIONS, now_unix_secs()

### Community 78 - "list_peripherals"
Cohesion: 0.24
Nodes (10): classify_peripheral(), DEVPKEY_BLUETOOTH_BATTERY, is_generic_name(), list_peripherals(), looks_wireless_name(), PeripheralInfo, read_devprop_byte(), read_devprop_guid() (+2 more)

### Community 79 - ".Drop"
Cohesion: 0.25
Nodes (4): extract_hdrop_paths(), is_point_in_trash_zone(), NotchDropTarget, NotchDropTarget_Impl

### Community 80 - "get_available_providers"
Cohesion: 0.16
Nodes (23): agy_settings_path(), agy_statusline_value_at(), claude_settings_path(), claude_statusline_value(), codex_hooks_path(), ensure_agy_statusline_if_available(), extract_claude_latest_qa(), extract_claude_message_text() (+15 more)

### Community 82 - "on_clipboard_update"
Cohesion: 0.40
Nodes (6): cleanup_old_clipboard_cache(), clipboard_cache_dir(), fast_pixel_hash(), on_clipboard_update(), read_clipboard_dib_rgba(), save_png()

### Community 83 - "ensure_com_sta"
Cohesion: 0.24
Nodes (9): ensure_com_sta(), query_compx_vxe_battery(), set_app_session_volume(), set_audio_device_volume(), set_default_audio_device(), toggle_app_session_mute(), toggle_audio_device_mute(), with_app_session_volume() (+1 more)

### Community 84 - "record_history_entry"
Cohesion: 0.27
Nodes (8): candidate_windows_screenshot_dirs(), ingest_newest_external_screenshot(), now_epoch_ms(), now_epoch_secs(), PathBuf, PathEqIgnoreCase, record_history_entry(), spawn_external_screenshots_watcher()

### Community 85 - "BOOL"
Cohesion: 0.25
Nodes (3): build_hdrop_hglobal(), move_paths_to_recycle_bin(), SimpleDropSource_Impl

### Community 86 - "start_maintenance_loop"
Cohesion: 0.21
Nodes (16): AgentSession, AiMonitorService, AiQaItem, clean_user_request_text(), extract_antigravity_latest_qa(), home_dir(), now_epoch_secs(), push_notch_notification_locked() (+8 more)

### Community 87 - "list_audio_app_sessions"
Cohesion: 0.22
Nodes (6): AudioAppSessionInfo, IPolicyConfigVtbl, list_audio_app_sessions(), process_display_name(), RawComObject, shorten_device_name()

### Community 88 - "notch.rs"
Cohesion: 0.10
Nodes (16): AgentStatus, Completed, Error, Idle, NeedsInput, Thinking, Unknown, Working (+8 more)

### Community 89 - "process_incoming_event_with_origin"
Cohesion: 0.33
Nodes (7): claude_notification_classification(), claude_notification_needs_attention(), focus_uri(), is_notch_enabled(), process_incoming_event_with_origin(), show_windows_notification(), show_windows_notification_with_launch()

### Community 90 - "init_history_and_watchers"
Cohesion: 0.27
Nodes (10): history_cards(), history_file_path(), init_history_and_watchers(), is_test_persistence_disabled(), load_history_entries(), remove_history_item(), save_history_entries(), ScreenshotHistoryEntry (+2 more)

### Community 91 - "format_clock_and_date"
Cohesion: 0.43
Nodes (7): format_notch_clock(), ClockWidgetConfig, format_clock_and_date(), format_system_time(), FormattedClock, test_clock_and_date_widget_formats_and_accuracy(), test_refinement_20_clock_weekday_and_responsive_formatting()

### Community 92 - "CaptureMode"
Cohesion: 0.50
Nodes (4): CaptureMode, ActiveWindow, FullScreen, Region

### Community 93 - "dragged_library"
Cohesion: 0.40
Nodes (4): dragged_library(), DRAGGED_LIBRARY, DraggedLibraryItem, start_library_file_drag()

### Community 94 - "Dxva2Fns"
Cohesion: 0.33
Nodes (6): Dxva2Fns, FnDestroyPhys, FnGetBright, FnGetNumPhys, FnGetPhys, FnSetBright

### Community 95 - "GUID"
Cohesion: 0.40
Nodes (4): known_folder_path(), CLSID_POLICY_CONFIG_CLIENT, GUID_DEVINTERFACE_HID, IID_IPOLICY_CONFIG

### Community 96 - "AtomicBool"
Cohesion: 0.40
Nodes (4): DRAG_OVER_TRASH, EXTERNAL_DRAG_OVER_NOTCH, LIBRARY_DRAG_ACTIVE, SYSTEM_DRAG_LATCHED

### Community 99 - "ApplicationDeduplicator"
Cohesion: 0.47
Nodes (3): ApplicationDeduplicator, compute_identity_key(), normalize_path_key()

## Knowledge Gaps
- **85 isolated node(s):** `Working`, `Thinking`, `NeedsInput`, `Idle`, `Error` (+80 more)
  These have ≤1 connection - possible missing edges or undocumented components. (Counts symbols only; 726 node(s) total have ≤1 connection when file, concept and rationale nodes are included.)
- **37 thin communities (<3 nodes) omitted from report** — run `graphify query` to explore isolated nodes.

## Suggested Questions
_Questions this graph is uniquely positioned to answer:_

- **Why does `LauncherConfig` connect `LauncherConfig` to `.ensure_consistency`, `LauncherConfig`, `get_service`, `Single-Instance & Pixel Buffers`, `.as_str`, `compute_grid_columns`, `UI Model Cache`, `NotchConfig`, `WidgetRecord`, `config.rs`?**
  _High betweenness centrality (0.073) - this node is a cross-community bridge._
- **Are the 8 inferred relationships involving `run()` (e.g. with `.drop()` and `compute_grid_left()`) actually correct?**
  _`run()` has 8 INFERRED edges - model-reasoned connections that need verification._
- **What connects `Working`, `Thinking`, `NeedsInput` to the rest of the system?**
  _85 weakly-connected nodes found - possible documentation gaps or missing edges._
- **Should `Win32 Dialog Controls` be split into smaller, more focused modules?**
  _Cohesion score 0.013986013986013986 - nodes in this community are weakly interconnected._
- **Why does `log!` connect `log.rs` to `Win32 Dialog Controls`, `ai_monitor.rs`, `Window Chrome & DWM`, `notch_screenshot.rs`, `notch_dnd.rs`, `COM File Dialog & GDI`, `tray.rs`, `Shell Icon Extraction COM`, `cache.rs`, `notch_window.rs`, `config.rs`?**
  _High betweenness centrality (0.051) - this node is a cross-community bridge._
- **Should `LauncherConfig` be split into smaller, more focused modules?**
  _Cohesion score 0.10695499707773232 - nodes in this community are weakly interconnected._
- **Why does `AppRecord` connect `LauncherConfig` to `.ensure_consistency`, `Win32 Dialog Controls`, `Single-Instance & Pixel Buffers`, `Shell Icon Extraction COM`, `Add-App Dialog UI`, `cache.rs`, `discover_applications_progressive`, `config.rs`?**
  _High betweenness centrality (0.032) - this node is a cross-community bridge._