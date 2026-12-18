# Graph Report - orbit  (2026-12-05)

## Corpus Check
- 28 files · ~109,634 words
- Verdict: corpus is large enough that graph structure adds value.
- Unclassified: 7 file(s) not represented in the graph (top: .slint 2, (none) 1, .manifest 1)

## Summary
- 2036 nodes · 4419 edges · 121 communities (78 shown, 43 thin omitted)
- Extraction: 96% EXTRACTED · 4% INFERRED · 0% AMBIGUOUS · INFERRED: 157 edges (avg confidence: 0.84)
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
- StickyLineItem
- compute_grid_columns
- Add-App Dialog UI
- inspect_uninstall_subkey
- Desktop WorkerW Host
- UiModelCache
- IconData
- cache.rs
- discover_applications_progressive
- TodoListWidgetConfig
- WorkspaceRecord
- WidgetRecord
- notch_system.rs
- WorkspaceRecord
- ImageWidgetConfig
- Text Alignment Icons
- refresh_grid_model
- show_file_context_menu
- notch_window.rs
- CaptureMode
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
- AtomicIsize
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
- sync_notch_ui
- process_statusline
- blur_worker_sync
- setup_dynamic_notch
- capture_and_save
- FileDataObject_Impl
- tray_wnd_proc
- region_wnd_proc
- ensure_worker_started
- LauncherConfig
- list_peripherals
- .Drop
- get_available_providers
- collect_hmonitors
- .load_fields_from_active_workspace
- ensure_com_sta
- record_history_entry
- BOOL
- process_incoming_event_with_origin
- list_audio_app_sessions
- AgentStatus
- mark_dirty
- init_history_and_watchers
- WidgetType
- .as_str
- dragged_library
- Dxva2Fns
- GUID
- AtomicBool
- WidgetRecord
- Mutex
- ApplicationDeduplicator
- DiscoverySource
- display_name
- HWND
- run
- Mutex

## God Nodes (most connected - your core abstractions)
1. `LauncherConfig` - 134 edges
2. `save()` - 82 edges
3. `run()` - 32 edges
4. `WidgetRecord` - 31 edges
5. `NotchController` - 30 edges
6. `AppRecord` - 25 edges
7. `IconData` - 24 edges
8. `WidgetType` - 23 edges
9. `get_service()` - 23 edges
10. `NotchConfig` - 22 edges

## Surprising Connections (you probably didn't know these)
- `test_mixed_layout_multi_cell_widgets_and_apps_reflow_no_overlap()` --calls--> `cells_overlap()`  [INFERRED]
  tests/management_test.rs → src/widgets.rs
- `test_free_grid_placement_items_and_rejections()` --calls--> `compute_grid_columns()`  [INFERRED]
  tests/management_test.rs → src/widgets.rs
- `test_group_folder_free_placement_and_internal_integrity()` --calls--> `compute_grid_columns()`  [INFERRED]
  tests/management_test.rs → src/widgets.rs
- `test_image_widget_exact_occupancy_all_dimensions()` --calls--> `compute_grid_columns()`  [INFERRED]
  tests/management_test.rs → src/widgets.rs
- `test_unified_grid_multi_cell_reflow_and_legacy_migration()` --calls--> `compute_grid_columns()`  [INFERRED]
  tests/management_test.rs → src/widgets.rs

## Import Cycles
- 3-file cycle: `src/apps.rs -> src/config.rs -> src/widgets.rs -> src/apps.rs`

## Hyperedges (group relationships)
- **App Folder Management Actions** — assets_icons_folder, assets_icons_folder_plus, assets_icons_folder_minus, assets_icons_folder_input [INFERRED 0.85]
- **Music Widget Media Controls** — assets_icons_music, assets_icons_play, assets_icons_pause, assets_icons_play_dark, assets_icons_pause_dark, assets_icons_skip_back, assets_icons_skip_forward, assets_icons_repeat [INFERRED 0.85]

## Communities (121 total, 43 thin omitted)

### Community 0 - "Win32 Dialog Controls"
Cohesion: 0.01
Nodes (11): BN_CLICKED, EN_CHANGE, IDC_APP_LISTVIEW, IDC_BROWSE_FILE, IDC_FILTER_LABEL, IDC_SEARCH_EDIT, IDC_SOURCE_COMBO, IDC_SOURCE_LABEL (+3 more)

### Community 1 - "save"
Cohesion: 0.10
Nodes (4): save(), step_font_weight(), sync_note_legacy(), generate_widget_entity_id()

### Community 2 - "ai_monitor.rs"
Cohesion: 0.10
Nodes (25): chunked_body_decoding_and_test_store_isolation(), CURL_BIN, days_from_civil(), decode_chunked_body(), DEFAULT_AI_MONITOR_PORT, DIRTY_FLAG, extract_antigravity_transcript_usage(), find_subsequence() (+17 more)

### Community 3 - "Window Chrome & DWM"
Cohesion: 0.03
Nodes (10): BLUR_TEX_H, BLUR_TEX_W, capture_blurred_desktop_backdrop(), DROP_HANDLER, gaussian_blur_rgba(), MAIN_HWND, PW_RENDERFULLCONTENT, STATIC_WALLPAPER_CACHE (+2 more)

### Community 4 - "COM File Dialog & GDI"
Cohesion: 0.05
Nodes (39): LAST_AGY_STATUSLINE_QUOTA_AT, ID_COUNTER, ACTIVE_CELL_HEIGHT, ACTIVE_CELL_WIDTH, ACTIVE_CUSTOM_COLUMNS, ACTIVE_H_GAP, ACTIVE_ICON_SIZE, ACTIVE_V_GAP (+31 more)

### Community 5 - "Window Enumeration & Console"
Cohesion: 0.04
Nodes (12): activate(), AF_INET, ancestor_chain(), CHAIN_STOP, console_window_of(), creation_time(), focus_process_chain(), is_user_window() (+4 more)

### Community 6 - "Single-Instance & Pixel Buffers"
Cohesion: 0.05
Nodes (22): ACTIVE_BLUR_RADIUS, AiUsageUi, CMD_DESK_ADD_APP, CMD_DESK_ADD_WIDGET, CMD_DESK_DISPLAY, CMD_DESK_EDIT, CMD_DESK_NEW_GROUP, CMD_DESK_NEW_WORKSPACE (+14 more)

### Community 7 - "Management Test Suite"
Cohesion: 0.08
Nodes (9): ConfigBackupGuard, test_add_from_path(), test_clean_application_titles_never_use_comments(), test_config_crud(), test_native_context_menus(), test_persistent_dock_pin_reorder_position_and_persistence(), test_progressive_application_discovery_and_deduplication(), test_reorder_and_group_apps() (+1 more)

### Community 8 - "Shell Context Menu Win32"
Cohesion: 0.05
Nodes (7): CMIC_MASK_PTINVOKE, CMIC_MASK_UNICODE, cursor_or(), cursor_pos(), CUSTOM_CMD_BASE, normalize_file_path(), open_file_location()

### Community 9 - "Shell Icon Extraction COM"
Cohesion: 0.05
Nodes (8): ComGuard, ICON_PX, launch(), launch_blocking(), launch_record(), launch_record_blocking(), resolve_shortcut(), ShortcutInfo

### Community 10 - "Media Session Playback"
Cohesion: 0.09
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
Cohesion: 0.32
Nodes (16): active_cell_height(), active_cell_width(), active_h_gap(), active_v_gap(), clamp_widget_position(), clamp_widget_size(), compute_grid_columns(), compute_grid_left() (+8 more)

### Community 15 - "Add-App Dialog UI"
Cohesion: 0.21
Nodes (16): pick_application_file(), copy_text_to_clipboard(), EditHistoryState, filter_edit_subclass_proc(), handle_add_selected(), handle_browse_file(), insert_listview_row(), layout_picker_controls() (+8 more)

### Community 16 - "inspect_uninstall_subkey"
Cohesion: 0.23
Nodes (9): is_noise(), enumerate_uninstall_registry_view(), find_primary_exe_in_install_dir(), inspect_uninstall_subkey(), is_noise_executable(), is_noise_registry_name(), parse_executable_from_display_icon(), read_reg_dword() (+1 more)

### Community 17 - "Desktop WorkerW Host"
Cohesion: 0.15
Nodes (19): attach(), capture_live_wallpaper_320x180(), class_name(), collect_desktop_windows(), collect_wallpaper_children(), desktop_host(), ensure_geometry(), find_workerw() (+11 more)

### Community 18 - "UiModelCache"
Cohesion: 0.24
Nodes (4): load_icon_image_from_disk(), refresh_group_modal(), UiModelCache, widget_image_cache_key()

### Community 19 - "IconData"
Cohesion: 0.15
Nodes (20): extract_icon(), extract_icon_from_path(), extract_icon_from_path_sized(), extract_icon_sized(), hbitmap_to_rgba(), IconData, is_full_bleed(), trim_to_content() (+12 more)

### Community 20 - "cache.rs"
Cohesion: 0.13
Nodes (16): find_rc_exe(), main(), add_from_path(), AppPayload, refresh_worker(), cache_dir(), CACHE_VERSION, data_dir() (+8 more)

### Community 21 - "discover_applications_progressive"
Cohesion: 0.22
Nodes (13): resolve_executable_display_name(), resolve_installed_display_name(), resolve_packaged_display_name(), resolve_shortcut_display_name(), strip_file_extensions_and_shortcut_suffix(), clear_discovery_cache(), collect_start_menu_shortcuts(), discover_applications_progressive() (+5 more)

### Community 23 - "WorkspaceRecord"
Cohesion: 0.21
Nodes (5): build_ai_groups(), reuse_widget_nested_models(), ring_arc(), sync_vec_model(), workspace_widgets_structure_fingerprint()

### Community 24 - "WidgetRecord"
Cohesion: 0.15
Nodes (4): AiMonitorWidgetConfig, default_sysmon_refresh(), MusicWidgetConfig, SystemMonitorWidgetConfig

### Community 25 - "notch_system.rs"
Cohesion: 0.03
Nodes (7): KEEP_AWAKE_ENABLED, PhysicalMonitor, PKEY_DEVICE_FRIENDLY_NAME, WORKER_STARTED, XInputBatteryInfo, XInputGamepad, XInputState

### Community 26 - "WorkspaceRecord"
Cohesion: 0.41
Nodes (11): advance_reading_pos(), clamp_columns(), clamp_widget_span(), detect_packed_widgets(), find_first_free_rect(), insert_widget_into_grid_order(), is_valid_widget_grid_position(), mark_rect_occupied() (+3 more)

### Community 27 - "ImageWidgetConfig"
Cohesion: 0.29
Nodes (4): CoverTransform, default_image_display_mode(), default_slideshow_interval(), ImageWidgetConfig

### Community 28 - "Text Alignment Icons"
Cohesion: 0.22
Nodes (6): Align Center Icon (centered text lines, white stroke), Text Alignment Control (center), Align Left Icon (left-aligned text lines, white stroke 24x24), Text Alignment Control (left), Align Right Icon (right-justified text lines, white stroke, 24x24), Text Alignment Control (right)

### Community 29 - "refresh_grid_model"
Cohesion: 0.31
Nodes (7): current_screen_and_columns(), MenuGuard, refresh_dock_model(), refresh_grid_model(), refresh_widgets_model(), release_stale_pointer(), sync_orbit_theme()

### Community 30 - "show_file_context_menu"
Cohesion: 0.24
Nodes (9): build_popup(), handle_menu_message(), prepend_entries(), set_active_menu(), shell_verb(), show_custom_menu(), show_desktop_context_menu(), show_file_context_menu() (+1 more)

### Community 31 - "notch_window.rs"
Cohesion: 0.03
Nodes (30): ACTIVE_FULL_HEIGHT, ACTIVE_INCLUDE_WINGS, ACTIVE_PILL_H, ACTIVE_PILL_W, ALLOW_KEYBOARD_FOCUS, apply_bounds(), apply_hrgn(), attach() (+22 more)

### Community 32 - "CaptureMode"
Cohesion: 0.50
Nodes (4): CaptureMode, ActiveWindow, FullScreen, Region

### Community 33 - "log.rs"
Cohesion: 0.31
Nodes (3): LOG, log!, write()

### Community 34 - "run"
Cohesion: 0.16
Nodes (19): agy_hook_classification_and_normalization(), AiNotchNotification, AiPendingPrompt, canonical_provider_id(), clear_pending_prompts(), dismiss_session(), get_pending_prompts(), get_service() (+11 more)

### Community 35 - "notch_screenshot.rs"
Cohesion: 0.04
Nodes (7): CF_DIB, MAX_HISTORY_ENTRIES, MAX_STACK_THUMBS, REGION_ACTIVE, SELF_CLIPBOARD_UNTIL_MS, STACK_THUMB_PX, WATCHERS_STARTED

### Community 36 - "notch_quick.rs"
Cohesion: 0.07
Nodes (23): NotchAlarmRecord, NotchConfig, NotchTimerRecord, BatteryStatus, format_alarm_time(), format_countdown(), format_notch_clock(), format_repeat_days() (+15 more)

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
Nodes (10): CMD_EXIT, CMD_RESTART, CMD_SHOW_NOTCH, RESTART_REQUESTED, SHOW_NOTCH_REQUESTED, TASKBAR_CREATED_MSG, TRAY_ICON_ID, TRAY_RETRY_TIMER_ID (+2 more)

### Community 42 - "NotchController"
Cohesion: 0.06
Nodes (22): ActiveAiToast, NotchController, NotchPriority, AiAttention, Alarm, Music, QuickInfo, Screenshot (+14 more)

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
Cohesion: 0.10
Nodes (27): AppDragResolution, config_backup_path(), config_path(), config_startup_backup_path(), CONFIG_VERSION, default_accent_color(), default_app_label_size(), default_app_tile_opacity() (+19 more)

### Community 65 - "sync_notch_ui"
Cohesion: 0.33
Nodes (4): format_mm_ss(), NotchRenderCache, NotchRuntimeHandles, sync_notch_ui()

### Community 69 - "process_statusline"
Cohesion: 0.16
Nodes (27): agy_cli_usage_json_parsing_and_snapshot_merge(), agy_model_family(), agy_official_statusline_payload_and_disabled_bucket(), agy_statusline_quota_and_multi_provider_usage(), all_usage(), antigravity_transcript_usage_extraction_and_update(), current_usage(), epoch_parsing_and_windows() (+19 more)

### Community 70 - "blur_worker_sync"
Cohesion: 0.50
Nodes (3): blur_worker_sync(), start_backdrop_blur_worker(), wake_backdrop_blur_worker()

### Community 71 - "setup_dynamic_notch"
Cohesion: 0.20
Nodes (11): copy_history_item_to_clipboard(), copy_latest_to_clipboard(), copy_png_file_to_clipboard(), dismiss_latest(), get_history_file_path(), history_seq(), is_capturing(), open_latest_file() (+3 more)

### Community 72 - "capture_and_save"
Cohesion: 0.16
Nodes (15): capture_and_save(), capture_rect_rgba(), default_screenshot_dir(), downscale_preview(), fast_pixel_hash(), find_active_window_rect(), latest_result(), make_error_result() (+7 more)

### Community 74 - "tray_wnd_proc"
Cohesion: 0.24
Nodes (9): icon_data_to_hicon_20(), add_tray_icon(), build_nid(), delete_tray_icon(), load_orbit_icon(), run_tray_thread(), show_context_menu(), shutdown() (+1 more)

### Community 76 - "ensure_worker_started"
Cohesion: 0.18
Nodes (15): DisplayMonitorInfo, ensure_worker_started(), list_display_monitors(), load_dxva2(), queue_display_brightness(), request_refresh(), set_display_brightness(), snapshot() (+7 more)

### Community 77 - "LauncherConfig"
Cohesion: 0.12
Nodes (4): AppRecord, DockConfig, generate_unique_id(), LauncherConfig

### Community 78 - "list_peripherals"
Cohesion: 0.24
Nodes (10): classify_peripheral(), DEVPKEY_BLUETOOTH_BATTERY, is_generic_name(), list_peripherals(), looks_wireless_name(), PeripheralInfo, read_devprop_byte(), read_devprop_guid() (+2 more)

### Community 79 - ".Drop"
Cohesion: 0.31
Nodes (3): extract_hdrop_paths(), is_point_in_trash_zone(), NotchDropTarget_Impl

### Community 80 - "get_available_providers"
Cohesion: 0.15
Nodes (25): agy_hook_command(), agy_hook_install_and_uninstall_roundtrip(), agy_hooks_path(), agy_settings_path(), agy_statusline_command(), agy_statusline_value_at(), atomic_write_json(), claude_statusline_value() (+17 more)

### Community 82 - ".load_fields_from_active_workspace"
Cohesion: 0.18
Nodes (3): normalize_grid_order(), WorkspaceRecord, workspace_layout_fingerprint()

### Community 83 - "ensure_com_sta"
Cohesion: 0.24
Nodes (9): ensure_com_sta(), query_compx_vxe_battery(), set_app_session_volume(), set_audio_device_volume(), set_default_audio_device(), toggle_app_session_mute(), toggle_audio_device_mute(), with_app_session_volume() (+1 more)

### Community 84 - "record_history_entry"
Cohesion: 0.18
Nodes (13): candidate_windows_screenshot_dirs(), cleanup_old_clipboard_cache(), clipboard_cache_dir(), ingest_newest_external_screenshot(), now_epoch_ms(), now_epoch_secs(), on_clipboard_update(), PathBuf (+5 more)

### Community 85 - "BOOL"
Cohesion: 0.25
Nodes (3): build_hdrop_hglobal(), move_paths_to_recycle_bin(), SimpleDropSource_Impl

### Community 86 - "process_incoming_event_with_origin"
Cohesion: 0.17
Nodes (23): AgentSession, AiMonitorService, apply_scanned_antigravity_locked(), focus_uri(), focus_window_by_title_keyword(), home_dir(), is_notch_enabled(), open_session() (+15 more)

### Community 87 - "list_audio_app_sessions"
Cohesion: 0.22
Nodes (6): AudioAppSessionInfo, IPolicyConfigVtbl, list_audio_app_sessions(), process_display_name(), RawComObject, shorten_device_name()

### Community 88 - "AgentStatus"
Cohesion: 0.20
Nodes (8): AgentStatus, Completed, Error, Idle, NeedsInput, Thinking, Unknown, Working

### Community 89 - "mark_dirty"
Cohesion: 0.14
Nodes (17): AiNotificationKind, Activity, Attention, Completed, Error, claude_notification_classification(), claude_notification_needs_attention(), claude_settings_path() (+9 more)

### Community 90 - "init_history_and_watchers"
Cohesion: 0.21
Nodes (14): decode_square_thumbnail_from_file(), history_cards(), history_file_path(), init_history_and_watchers(), is_test_persistence_disabled(), load_history_entries(), remove_history_item(), save_history_entries() (+6 more)

### Community 91 - "WidgetType"
Cohesion: 0.10
Nodes (15): parse_line_format(), registry_entry(), StickyNotesWidgetConfig, WIDGET_REGISTRY, WidgetCatalogEntry, WidgetType, AiAgentMonitor, Clock (+7 more)

### Community 92 - ".as_str"
Cohesion: 0.14
Nodes (7): DockPosition, Bottom, Left, Right, Top, DOCK_POSITIONS, now_unix_secs()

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

### Community 97 - "WidgetRecord"
Cohesion: 0.27
Nodes (11): resolve_widget_resize(), cells_overlap(), compute_app_grid_positions(), find_initial_widget_grid_position(), resolve_widget_grid_placement(), widget_cells_overlap_any(), WidgetRecord, test_image_widget_exact_occupancy_all_dimensions() (+3 more)

### Community 99 - "Mutex"
Cohesion: 0.47
Nodes (4): SERVICE, TEST_USAGE_LOCK, USAGE, BLUR_WORKER_WAKE

### Community 101 - "ApplicationDeduplicator"
Cohesion: 0.47
Nodes (3): ApplicationDeduplicator, compute_identity_key(), normalize_path_key()

### Community 104 - "DiscoverySource"
Cohesion: 0.33
Nodes (5): DiscoverySource, InstalledRegistry, PackagedApp, StartMenuCommon, StartMenuUser

### Community 105 - "display_name"
Cohesion: 0.50
Nodes (3): display_name(), enumerate(), pick_image_files()

### Community 107 - "run"
Cohesion: 0.16
Nodes (17): MenuEntry, Item, Separator, Submenu, app_action_entries(), app_info_entries(), apply_dock_settings_command(), dock_settings_entries() (+9 more)

## Knowledge Gaps
- **84 isolated node(s):** `QuickInfo`, `Music`, `Screenshot`, `SystemAlert`, `AiAttention` (+79 more)
  These have ≤1 connection - possible missing edges or undocumented components. (Counts symbols only; 734 node(s) total have ≤1 connection when file, concept and rationale nodes are included.)
- **43 thin communities (<3 nodes) omitted from report** — run `graphify query` to explore isolated nodes.

## Suggested Questions
_Questions this graph is uniquely positioned to answer:_

- **Why does `LauncherConfig` connect `LauncherConfig` to `save`, `WidgetRecord`, `sync_notch_ui`, `notch_quick.rs`, `Single-Instance & Pixel Buffers`, `run`, `compute_grid_columns`, `.load_fields_from_active_workspace`, `UiModelCache`, `.as_str`, `refresh_grid_model`, `config.rs`?**
  _High betweenness centrality (0.077) - this node is a cross-community bridge._
- **Are the 9 inferred relationships involving `run()` (e.g. with `.drop()` and `compute_grid_columns()`) actually correct?**
  _`run()` has 9 INFERRED edges - model-reasoned connections that need verification._
- **What connects `QuickInfo`, `Music`, `Screenshot` to the rest of the system?**
  _84 weakly-connected nodes found - possible documentation gaps or missing edges._
- **Should `Win32 Dialog Controls` be split into smaller, more focused modules?**
  _Cohesion score 0.013986013986013986 - nodes in this community are weakly interconnected._
- **Why does `log!` connect `log.rs` to `Win32 Dialog Controls`, `ai_monitor.rs`, `Window Chrome & DWM`, `notch_screenshot.rs`, `notch_dnd.rs`, `COM File Dialog & GDI`, `tray.rs`, `Shell Icon Extraction COM`, `cache.rs`, `notch_window.rs`, `config.rs`?**
  _High betweenness centrality (0.059) - this node is a cross-community bridge._
- **Should `save` be split into smaller, more focused modules?**
  _Cohesion score 0.09882232462877624 - nodes in this community are weakly interconnected._
- **Why does `AppRecord` connect `LauncherConfig` to `Win32 Dialog Controls`, `Single-Instance & Pixel Buffers`, `Shell Icon Extraction COM`, `run`, `Add-App Dialog UI`, `.load_fields_from_active_workspace`, `cache.rs`, `discover_applications_progressive`, `config.rs`?**
  _High betweenness centrality (0.028) - this node is a cross-community bridge._