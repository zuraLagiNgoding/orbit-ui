# Graph Report - orbit  (2026-12-16)

## Corpus Check
- 31 files · ~117,033 words
- Verdict: corpus is large enough that graph structure adds value.
- Unclassified: 7 file(s) not represented in the graph (top: .slint 2, (none) 1, .manifest 1)

## Summary
- 2193 nodes · 4824 edges · 129 communities (83 shown, 46 thin omitted)
- Extraction: 96% EXTRACTED · 4% INFERRED · 0% AMBIGUOUS · INFERRED: 172 edges (avg confidence: 0.84)
- Token cost: 0 input · 0 output

## Graph Freshness
- Built from commit: `1369d7c2`
- Run `git rev-parse HEAD` and compare to check if the graph is stale.
- Run `graphify update .` after code changes (no API cost).

## Community Hubs (Navigation)
- Win32 Dialog Controls
- save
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
- generate_widget_entity_id
- compute_grid_columns
- Add-App Dialog UI
- inspect_uninstall_subkey
- Desktop WorkerW Host
- WidgetRecord
- ApplicationDeduplicator
- cache.rs
- notch_shelf.rs
- notch_hud.rs
- UiModelCache
- notch_clipboard.rs
- notch_system.rs
- clamp_widget_span
- ImageWidgetConfig
- Text Alignment Icons
- refresh_grid_model
- MenuEntry
- notch_window.rs
- capture_and_save
- log.rs
- run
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
- AtomicBool
- Clock Icon
- Drag Handle Icon
- Image Icon
- Repeat Icon
- Settings Icon
- Skip Back Icon
- Skip Forward Icon
- Orbit Crate
- notch_lyrics.rs
- config.rs
- sync_notch_ui
- process_statusline
- blur_worker_sync
- setup_dynamic_notch
- IconData
- FileDataObject_Impl
- tray_wnd_proc
- POINT
- ensure_worker_started
- LauncherConfig
- list_peripherals
- .Drop
- get_available_providers
- collect_hmonitors
- .load_fields_from_active_workspace
- ensure_com_sta
- record_history_entry
- notch.rs
- process_incoming_event_with_origin
- list_audio_app_sessions
- AgentStatus
- NotchVisualMode
- init_history_and_watchers
- WidgetType
- .as_str
- dragged_library
- Dxva2Fns
- GUID
- NotchTab
- NotchPriority
- TodoListWidgetConfig
- enumerate_flow
- DiscoveredApp
- build_ai_groups
- run
- GroupRecord
- AiNotificationKind
- on_clipboard_update
- pathbuf
- display_name
- CaptureMode

## God Nodes (most connected - your core abstractions)
1. `LauncherConfig` - 134 edges
2. `save()` - 82 edges
3. `NotchController` - 35 edges
4. `run()` - 33 edges
5. `WidgetRecord` - 31 edges
6. `AppRecord` - 25 edges
7. `IconData` - 24 edges
8. `NotchConfig` - 23 edges
9. `WidgetType` - 23 edges
10. `grid_cell_to_pixel_rect()` - 21 edges

## Surprising Connections (you probably didn't know these)
- `test_image_widget_transparent_png_alpha_preservation()` --calls--> `load_widget_image_data()`  [INFERRED]
  tests/management_test.rs → src/widgets.rs
- `test_refinement_20_music_and_sysmon_widgets()` --calls--> `registry_entry()`  [INFERRED]
  tests/management_test.rs → src/widgets.rs
- `test_refinement_20_clock_weekday_and_responsive_formatting()` --calls--> `format_clock_and_date()`  [INFERRED]
  tests/management_test.rs → src/widgets.rs
- `test_clock_and_date_widget_formats_and_accuracy()` --calls--> `format_system_time()`  [INFERRED]
  tests/management_test.rs → src/widgets.rs
- `test_free_grid_placement_items_and_rejections()` --calls--> `compute_grid_columns()`  [INFERRED]
  tests/management_test.rs → src/widgets.rs

## Import Cycles
- 3-file cycle: `src/apps.rs -> src/config.rs -> src/widgets.rs -> src/apps.rs`

## Hyperedges (group relationships)
- **App Folder Management Actions** — assets_icons_folder, assets_icons_folder_plus, assets_icons_folder_minus, assets_icons_folder_input [INFERRED 0.85]
- **Music Widget Media Controls** — assets_icons_music, assets_icons_play, assets_icons_pause, assets_icons_play_dark, assets_icons_pause_dark, assets_icons_skip_back, assets_icons_skip_forward, assets_icons_repeat [INFERRED 0.85]

## Communities (129 total, 46 thin omitted)

### Community 0 - "Win32 Dialog Controls"
Cohesion: 0.01
Nodes (11): BN_CLICKED, EN_CHANGE, IDC_APP_LISTVIEW, IDC_BROWSE_FILE, IDC_FILTER_LABEL, IDC_SEARCH_EDIT, IDC_SOURCE_COMBO, IDC_SOURCE_LABEL (+3 more)

### Community 2 - "ai_monitor.rs"
Cohesion: 0.09
Nodes (26): chunked_body_decoding_and_test_store_isolation(), claude_notification_classification(), claude_notification_needs_attention(), CURL_BIN, days_from_civil(), decode_chunked_body(), DEFAULT_AI_MONITOR_PORT, extract_antigravity_transcript_usage() (+18 more)

### Community 3 - "Window Chrome & DWM"
Cohesion: 0.03
Nodes (10): BLUR_TEX_H, BLUR_TEX_W, capture_blurred_desktop_backdrop(), DROP_HANDLER, gaussian_blur_rgba(), MAIN_HWND, PW_RENDERFULLCONTENT, STATIC_WALLPAPER_CACHE (+2 more)

### Community 4 - "COM File Dialog & GDI"
Cohesion: 0.05
Nodes (38): ACTIVE_CELL_HEIGHT, ACTIVE_CELL_WIDTH, ACTIVE_CUSTOM_COLUMNS, ACTIVE_H_GAP, ACTIVE_ICON_SIZE, ACTIVE_V_GAP, default_clock_alignment(), default_clock_bg_mode() (+30 more)

### Community 5 - "Window Enumeration & Console"
Cohesion: 0.04
Nodes (12): activate(), AF_INET, ancestor_chain(), CHAIN_STOP, console_window_of(), creation_time(), focus_process_chain(), is_user_window() (+4 more)

### Community 6 - "Single-Instance & Pixel Buffers"
Cohesion: 0.05
Nodes (23): ACTIVE_BLUR_RADIUS, AiUsageUi, CMD_DESK_ADD_APP, CMD_DESK_ADD_WIDGET, CMD_DESK_DISPLAY, CMD_DESK_EDIT, CMD_DESK_NEW_GROUP, CMD_DESK_NEW_WORKSPACE (+15 more)

### Community 7 - "Management Test Suite"
Cohesion: 0.07
Nodes (16): cells_overlap(), ConfigBackupGuard, test_add_from_path(), test_clean_application_titles_never_use_comments(), test_config_crud(), test_image_widget_exact_occupancy_all_dimensions(), test_image_widget_transparent_png_alpha_preservation(), test_mixed_layout_multi_cell_widgets_and_apps_reflow_no_overlap() (+8 more)

### Community 8 - "Shell Context Menu Win32"
Cohesion: 0.06
Nodes (13): CMIC_MASK_PTINVOKE, CMIC_MASK_UNICODE, cursor_or(), cursor_pos(), CUSTOM_CMD_BASE, handle_menu_message(), normalize_file_path(), open_file_location() (+5 more)

### Community 9 - "Shell Icon Extraction COM"
Cohesion: 0.05
Nodes (6): ComGuard, ICON_PX, launch(), launch_blocking(), resolve_shortcut(), ShortcutInfo

### Community 10 - "Media Session Playback"
Cohesion: 0.09
Nodes (34): adjust_app_volume(), adjust_system_volume(), clean_app_name(), CONTROLLER, cycle_media_session(), decode_thumbnail_bytes(), ensure_worker(), execute_session_cmd() (+26 more)

### Community 11 - "System Monitor Metrics"
Cohesion: 0.09
Nodes (11): filetime_to_u64(), get_sysmon_state(), get_system_metrics(), pwstr_ends_with(), query_dxgi_vram(), query_gpu_percent(), read_system_times_raw(), resolve_vram_adapter() (+3 more)

### Community 12 - "Registry & Autostart"
Cohesion: 0.07
Nodes (19): check(), CREATE_NO_WINDOW, disable(), disable_explorer_startup_delay(), enable(), LEGACY_VALUE_NAME, register_logon_scheduled_task(), RUN_KEY (+11 more)

### Community 13 - "generate_widget_entity_id"
Cohesion: 0.15
Nodes (4): sync_note_legacy(), default_line_type(), generate_widget_entity_id(), now_unix_secs()

### Community 14 - "compute_grid_columns"
Cohesion: 0.30
Nodes (16): active_cell_height(), active_cell_width(), active_h_gap(), active_v_gap(), clamp_widget_position(), clamp_widget_size(), compute_grid_columns(), compute_grid_left() (+8 more)

### Community 15 - "Add-App Dialog UI"
Cohesion: 0.21
Nodes (16): pick_application_file(), copy_text_to_clipboard(), EditHistoryState, filter_edit_subclass_proc(), handle_add_selected(), handle_browse_file(), insert_listview_row(), layout_picker_controls() (+8 more)

### Community 16 - "inspect_uninstall_subkey"
Cohesion: 0.22
Nodes (11): is_noise(), collect_start_menu_shortcuts(), discover_applications_progressive(), enumerate_uninstall_registry_view(), find_primary_exe_in_install_dir(), inspect_uninstall_subkey(), is_noise_executable(), is_noise_registry_name() (+3 more)

### Community 17 - "Desktop WorkerW Host"
Cohesion: 0.15
Nodes (19): attach(), capture_live_wallpaper_320x180(), class_name(), collect_desktop_windows(), collect_wallpaper_children(), desktop_host(), ensure_geometry(), find_workerw() (+11 more)

### Community 18 - "WidgetRecord"
Cohesion: 0.14
Nodes (10): resolve_widget_resize(), AiMonitorWidgetConfig, compute_app_grid_positions(), find_initial_widget_grid_position(), MusicWidgetConfig, resolve_widget_grid_placement(), StickyNotesWidgetConfig, SystemMonitorWidgetConfig (+2 more)

### Community 19 - "ApplicationDeduplicator"
Cohesion: 0.47
Nodes (3): ApplicationDeduplicator, compute_identity_key(), normalize_path_key()

### Community 20 - "cache.rs"
Cohesion: 0.13
Nodes (20): add_from_path(), AppPayload, refresh_worker(), resolve_executable_display_name(), resolve_installed_display_name(), resolve_packaged_display_name(), resolve_shortcut_display_name(), strip_file_extensions_and_shortcut_suffix() (+12 more)

### Community 21 - "notch_shelf.rs"
Cohesion: 0.20
Nodes (16): add_paths(), bump_seq(), display_name(), get_path(), has_items(), item_kind(), items(), MAX_SHELF_ITEMS (+8 more)

### Community 22 - "notch_hud.rs"
Cohesion: 0.07
Nodes (16): current_default_render_id(), ensure_com_sta(), hud_shared(), HUD_SHARED, HUD_STARTED, HudShared, prime_volume(), publish_volume() (+8 more)

### Community 23 - "UiModelCache"
Cohesion: 0.15
Nodes (7): WorkspaceRecord, reuse_widget_nested_models(), sync_vec_model(), UiModelCache, workspace_layout_fingerprint(), workspace_widgets_structure_fingerprint(), widget_image_cache_key()

### Community 24 - "notch_clipboard.rs"
Cohesion: 0.05
Nodes (37): bump_seq(), CF_UNICODETEXT, clear(), clipboard_preview_and_meta_formatting(), clipboard_store_ingests_dedupes_caps_and_searches(), ClipboardEntry, ClipboardStore, copy_item() (+29 more)

### Community 25 - "notch_system.rs"
Cohesion: 0.03
Nodes (7): KEEP_AWAKE_ENABLED, PhysicalMonitor, PKEY_DEVICE_FRIENDLY_NAME, WORKER_STARTED, XInputBatteryInfo, XInputGamepad, XInputState

### Community 26 - "clamp_widget_span"
Cohesion: 0.41
Nodes (11): advance_reading_pos(), clamp_columns(), clamp_widget_span(), detect_packed_widgets(), find_first_free_rect(), insert_widget_into_grid_order(), is_valid_widget_grid_position(), mark_rect_occupied() (+3 more)

### Community 27 - "ImageWidgetConfig"
Cohesion: 0.29
Nodes (4): CoverTransform, default_image_display_mode(), default_slideshow_interval(), ImageWidgetConfig

### Community 28 - "Text Alignment Icons"
Cohesion: 0.22
Nodes (6): Align Center Icon (centered text lines, white stroke), Text Alignment Control (center), Align Left Icon (left-aligned text lines, white stroke 24x24), Text Alignment Control (left), Align Right Icon (right-justified text lines, white stroke, 24x24), Text Alignment Control (right)

### Community 29 - "refresh_grid_model"
Cohesion: 0.33
Nodes (7): current_screen_and_columns(), MenuGuard, refresh_dock_model(), refresh_grid_model(), refresh_widgets_model(), release_stale_pointer(), sync_orbit_theme()

### Community 30 - "MenuEntry"
Cohesion: 0.31
Nodes (7): build_popup(), MenuEntry, Item, Separator, Submenu, prepend_entries(), wide()

### Community 31 - "notch_window.rs"
Cohesion: 0.03
Nodes (18): DIRTY_FLAG, LISTENER_STOPPED, NOTCH_ENABLED, SHUTDOWN_FLAG, SOUND_ACTIVE, ACTIVE_FULL_HEIGHT, ACTIVE_INCLUDE_WINGS, ACTIVE_PILL_H (+10 more)

### Community 32 - "capture_and_save"
Cohesion: 0.23
Nodes (13): capture_and_save(), capture_rect_rgba(), decode_square_thumbnail_from_file(), default_screenshot_dir(), downscale_preview(), make_error_result(), ScreenshotPreview, ScreenshotResult (+5 more)

### Community 33 - "log.rs"
Cohesion: 0.31
Nodes (3): LOG, log!, write()

### Community 34 - "run"
Cohesion: 0.15
Nodes (22): agy_hook_classification_and_normalization(), AiPendingPrompt, canonical_provider_id(), clear_pending_prompts(), dismiss_pending_prompt(), dismiss_session(), get_pending_prompts(), get_service() (+14 more)

### Community 35 - "notch_screenshot.rs"
Cohesion: 0.04
Nodes (7): CF_DIB, MAX_HISTORY_ENTRIES, MAX_STACK_THUMBS, REGION_ACTIVE, SELF_CLIPBOARD_UNTIL_MS, STACK_THUMB_PX, WATCHERS_STARTED

### Community 36 - "notch_quick.rs"
Cohesion: 0.06
Nodes (44): NotchAlarmRecord, NotchConfig, NotchTimerRecord, sync_notch_ui(), add_days_local_date(), any_timer_running(), BatteryStatus, days_in_month() (+36 more)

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
Nodes (12): ACTIVE_PICKER_HWND, CMD_EXIT, CMD_RESTART, CMD_SHOW_NOTCH, RESTART_REQUESTED, SHOW_NOTCH_REQUESTED, TASKBAR_CREATED_MSG, TRAY_HWND (+4 more)

### Community 43 - "AI Widget Icons"
Cohesion: 0.67
Nodes (3): Bot Icon (AI monitor), Sparkles Icon (AI), Terminal Icon

### Community 44 - "Orbit App Logo"
Cohesion: 1.00
Nodes (3): Orbit App Logo, Connected Ring Nodes Motif, Diagonal Orbit Arcs Motif

### Community 51 - "AtomicBool"
Cohesion: 0.25
Nodes (7): DRAG_HAS_FILES, DRAG_OVER_SHELF, DRAG_OVER_TRASH, EXTERNAL_DRAG_OVER_NOTCH, LIBRARY_DRAG_ACTIVE, SHELF_DRAG_ACTIVE, SYSTEM_DRAG_LATCHED

### Community 61 - "notch_lyrics.rs"
Cohesion: 0.08
Nodes (20): active_lyric_index(), cache(), fetch_lrclib(), get_or_fetch_lyrics(), LyricLine, LYRICS_CACHE, LyricsCache, LyricsState (+12 more)

### Community 63 - "config.rs"
Cohesion: 0.08
Nodes (31): AppDragResolution, config_backup_path(), config_path(), config_startup_backup_path(), CONFIG_VERSION, default_accent_color(), default_app_label_size(), default_app_tile_opacity() (+23 more)

### Community 65 - "sync_notch_ui"
Cohesion: 0.11
Nodes (18): on_clipboard_update(), apply_bounds(), apply_hrgn(), attach(), compute_target_region(), initial_physical_rect(), is_cursor_inside_notch(), is_cursor_over_active_notch() (+10 more)

### Community 69 - "process_statusline"
Cohesion: 0.18
Nodes (23): agy_cli_usage_json_parsing_and_snapshot_merge(), agy_model_family(), agy_official_statusline_payload_and_disabled_bucket(), agy_statusline_quota_and_multi_provider_usage(), all_usage(), antigravity_transcript_usage_extraction_and_update(), current_usage(), epoch_parsing_and_windows() (+15 more)

### Community 70 - "blur_worker_sync"
Cohesion: 0.33
Nodes (4): blur_worker_sync(), BLUR_WORKER_WAKE, start_backdrop_blur_worker(), wake_backdrop_blur_worker()

### Community 71 - "setup_dynamic_notch"
Cohesion: 0.18
Nodes (12): copy_history_item_to_clipboard(), copy_latest_to_clipboard(), copy_png_file_to_clipboard(), dismiss_latest(), get_history_file_path(), history_seq(), is_capturing(), latest_result() (+4 more)

### Community 72 - "IconData"
Cohesion: 0.16
Nodes (19): extract_icon(), extract_icon_from_path(), extract_icon_from_path_sized(), extract_icon_sized(), hbitmap_to_rgba(), IconData, is_full_bleed(), trim_to_content() (+11 more)

### Community 73 - "FileDataObject_Impl"
Cohesion: 0.12
Nodes (4): build_hdrop_hglobal(), FileDataObject_Impl, move_paths_to_recycle_bin(), SimpleDropSource_Impl

### Community 74 - "tray_wnd_proc"
Cohesion: 0.24
Nodes (9): icon_data_to_hicon_20(), add_tray_icon(), build_nid(), delete_tray_icon(), load_orbit_icon(), run_tray_thread(), show_context_menu(), shutdown() (+1 more)

### Community 75 - "POINT"
Cohesion: 0.16
Nodes (7): find_active_window_rect(), REGION_DRAG, region_drag(), region_wnd_proc(), RegionDrag, run_region_selector(), STATE

### Community 76 - "ensure_worker_started"
Cohesion: 0.21
Nodes (13): DisplayMonitorInfo, ensure_worker_started(), list_display_monitors(), queue_display_brightness(), request_refresh(), snapshot(), snapshot_seq(), SYS_CACHE (+5 more)

### Community 77 - "LauncherConfig"
Cohesion: 0.15
Nodes (4): launch_record(), launch_record_blocking(), AppRecord, LauncherConfig

### Community 78 - "list_peripherals"
Cohesion: 0.24
Nodes (10): classify_peripheral(), DEVPKEY_BLUETOOTH_BATTERY, is_generic_name(), list_peripherals(), looks_wireless_name(), PeripheralInfo, read_devprop_byte(), read_devprop_guid() (+2 more)

### Community 79 - ".Drop"
Cohesion: 0.19
Nodes (11): drop_geometry(), DropGeometry, extract_hdrop_paths(), is_point_in_shelf_zone(), is_point_in_trash_zone(), NotchDropTarget, NotchDropTarget_Impl, object_has_hdrop() (+3 more)

### Community 80 - "get_available_providers"
Cohesion: 0.13
Nodes (29): agy_hook_command(), agy_hook_install_and_uninstall_roundtrip(), agy_hooks_path(), agy_settings_path(), agy_statusline_command(), agy_statusline_value_at(), atomic_write_json(), claude_settings_path() (+21 more)

### Community 82 - ".load_fields_from_active_workspace"
Cohesion: 0.13
Nodes (3): generate_unique_id(), normalize_grid_order(), normalize_layout()

### Community 83 - "ensure_com_sta"
Cohesion: 0.24
Nodes (9): ensure_com_sta(), query_compx_vxe_battery(), set_app_session_volume(), set_audio_device_volume(), set_default_audio_device(), toggle_app_session_mute(), toggle_audio_device_mute(), with_app_session_volume() (+1 more)

### Community 84 - "record_history_entry"
Cohesion: 0.27
Nodes (8): candidate_windows_screenshot_dirs(), ingest_newest_external_screenshot(), now_epoch_ms(), now_epoch_secs(), PathBuf, PathEqIgnoreCase, record_history_entry(), spawn_external_screenshots_watcher()

### Community 85 - "notch.rs"
Cohesion: 0.19
Nodes (11): ActiveAiToast, ActiveHud, brightness_hud_is_muted_independent(), hud_ev(), hud_event_opens_compact_banner_and_expires(), HudEvent, HudKind, Brightness (+3 more)

### Community 86 - "process_incoming_event_with_origin"
Cohesion: 0.17
Nodes (24): AgentSession, AiMonitorService, apply_scanned_antigravity_locked(), focus_uri(), focus_window_by_title_keyword(), home_dir(), is_notch_enabled(), now_epoch_secs() (+16 more)

### Community 87 - "list_audio_app_sessions"
Cohesion: 0.22
Nodes (6): AudioAppSessionInfo, IPolicyConfigVtbl, list_audio_app_sessions(), process_display_name(), RawComObject, shorten_device_name()

### Community 88 - "AgentStatus"
Cohesion: 0.20
Nodes (8): AgentStatus, Completed, Error, Idle, NeedsInput, Thinking, Unknown, Working

### Community 89 - "NotchVisualMode"
Cohesion: 0.24
Nodes (6): NotchVisualMode, Activity, Attention, Compact, Expanded, Hidden

### Community 90 - "init_history_and_watchers"
Cohesion: 0.27
Nodes (10): history_cards(), history_file_path(), init_history_and_watchers(), is_test_persistence_disabled(), load_history_entries(), remove_history_item(), save_history_entries(), ScreenshotHistoryEntry (+2 more)

### Community 91 - "WidgetType"
Cohesion: 0.14
Nodes (14): default_sysmon_refresh(), registry_entry(), WIDGET_REGISTRY, WidgetCatalogEntry, WidgetType, AiAgentMonitor, Clock, Image (+6 more)

### Community 92 - ".as_str"
Cohesion: 0.29
Nodes (6): DockPosition, Bottom, Left, Right, Top, DOCK_POSITIONS

### Community 93 - "dragged_library"
Cohesion: 0.28
Nodes (7): dragged_library(), DRAGGED_LIBRARY, dragged_shelf_id(), DRAGGED_SHELF_ID, DraggedLibraryItem, start_library_file_drag(), start_shelf_file_drag()

### Community 94 - "Dxva2Fns"
Cohesion: 0.22
Nodes (9): publish_brightness(), Dxva2Fns, FnDestroyPhys, FnGetBright, FnGetNumPhys, FnGetPhys, FnSetBright, load_dxva2() (+1 more)

### Community 95 - "GUID"
Cohesion: 0.40
Nodes (4): known_folder_path(), CLSID_POLICY_CONFIG_CLIENT, GUID_DEVINTERFACE_HID, IID_IPOLICY_CONFIG

### Community 97 - "NotchTab"
Cohesion: 0.15
Nodes (8): NotchTab, Ai, Clipboard, Home, Music, Quick, Screenshot, System

### Community 101 - "NotchPriority"
Cohesion: 0.20
Nodes (7): NotchPriority, AiAttention, Alarm, Music, QuickInfo, Screenshot, SystemAlert

### Community 103 - "TodoListWidgetConfig"
Cohesion: 0.17
Nodes (3): parse_line_format(), TodoListWidgetConfig, TodoTaskItem

### Community 104 - "enumerate_flow"
Cohesion: 0.33
Nodes (4): AudioDeviceInfo, enumerate_flow(), list_audio_devices(), read_device_friendly_name()

### Community 105 - "DiscoveredApp"
Cohesion: 0.17
Nodes (10): clear_discovery_cache(), DiscoveredApp, discovery_cache(), DISCOVERY_CACHE, DiscoverySource, InstalledRegistry, PackagedApp, StartMenuCommon (+2 more)

### Community 107 - "run"
Cohesion: 0.15
Nodes (14): app_action_entries(), app_info_entries(), apply_dock_settings_command(), dock_settings_entries(), dock_settings_items(), log_memory_usage(), main(), NotchRuntimeHandles (+6 more)

### Community 110 - "GroupRecord"
Cohesion: 0.33
Nodes (4): GroupRecord, load_icon_image_from_disk(), NotchRenderCache, refresh_group_modal()

### Community 123 - "AiNotificationKind"
Cohesion: 0.29
Nodes (7): AiNotchNotification, AiNotificationKind, Activity, Attention, Completed, Error, take_pending_notifications()

### Community 124 - "on_clipboard_update"
Cohesion: 0.40
Nodes (6): cleanup_old_clipboard_cache(), clipboard_cache_dir(), fast_pixel_hash(), on_clipboard_update(), read_clipboard_dib_rgba(), save_png()

### Community 126 - "display_name"
Cohesion: 0.50
Nodes (3): display_name(), enumerate(), pick_image_files()

### Community 127 - "CaptureMode"
Cohesion: 0.50
Nodes (4): CaptureMode, ActiveWindow, FullScreen, Region

## Knowledge Gaps
- **87 isolated node(s):** `QuickInfo`, `Music`, `Screenshot`, `SystemAlert`, `AiAttention` (+82 more)
  These have ≤1 connection - possible missing edges or undocumented components. (Counts symbols only; 745 node(s) total have ≤1 connection when file, concept and rationale nodes are included.)
- **46 thin communities (<3 nodes) omitted from report** — run `graphify query` to explore isolated nodes.

## Suggested Questions
_Questions this graph is uniquely positioned to answer:_

- **Why does `LauncherConfig` connect `LauncherConfig` to `save`, `notch_quick.rs`, `process_statusline`, `Single-Instance & Pixel Buffers`, `run`, `generate_widget_entity_id`, `GroupRecord`, `compute_grid_columns`, `.load_fields_from_active_workspace`, `WidgetRecord`, `UiModelCache`, `refresh_grid_model`, `config.rs`?**
  _High betweenness centrality (0.075) - this node is a cross-community bridge._
- **Are the 9 inferred relationships involving `run()` (e.g. with `.drop()` and `compute_grid_columns()`) actually correct?**
  _`run()` has 9 INFERRED edges - model-reasoned connections that need verification._
- **What connects `QuickInfo`, `Music`, `Screenshot` to the rest of the system?**
  _87 weakly-connected nodes found - possible documentation gaps or missing edges._
- **Should `Win32 Dialog Controls` be split into smaller, more focused modules?**
  _Cohesion score 0.014084507042253521 - nodes in this community are weakly interconnected._
- **Why does `log!` connect `log.rs` to `Win32 Dialog Controls`, `ai_monitor.rs`, `Window Chrome & DWM`, `notch_screenshot.rs`, `notch_dnd.rs`, `COM File Dialog & GDI`, `tray.rs`, `Shell Icon Extraction COM`, `cache.rs`, `notch_window.rs`, `config.rs`?**
  _High betweenness centrality (0.059) - this node is a cross-community bridge._
- **Should `save` be split into smaller, more focused modules?**
  _Cohesion score 0.11530398322851153 - nodes in this community are weakly interconnected._
- **Why does `AppRecord` connect `LauncherConfig` to `Win32 Dialog Controls`, `process_statusline`, `Single-Instance & Pixel Buffers`, `Shell Icon Extraction COM`, `run`, `Add-App Dialog UI`, `.load_fields_from_active_workspace`, `cache.rs`, `UiModelCache`, `config.rs`?**
  _High betweenness centrality (0.030) - this node is a cross-community bridge._