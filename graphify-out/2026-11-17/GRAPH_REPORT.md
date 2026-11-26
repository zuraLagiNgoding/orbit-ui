# Graph Report - project-grid-desktop  (2026-11-14)

## Corpus Check
- 20 files · ~66,636 words
- Verdict: corpus is large enough that graph structure adds value.
- Unclassified: 6 file(s) not represented in the graph (top: (none) 1, .manifest 1, .rc 1)

## Summary
- 1236 nodes · 2602 edges · 71 communities (42 shown, 29 thin omitted)
- Extraction: 95% EXTRACTED · 5% INFERRED · 0% AMBIGUOUS · INFERRED: 127 edges (avg confidence: 0.84)
- Token cost: 0 input · 0 output

## Graph Freshness
- Built from commit: `b35b83c5`
- Run `git rev-parse HEAD` and compare to check if the graph is stale.
- Run `graphify update .` after code changes (no API cost).

## Community Hubs (Navigation)
- Win32 Dialog Controls
- Config & App Records
- AI Agent Monitor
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
- Cache & Serialization
- Widget Grid Geometry
- Add-App Dialog UI
- inspect_uninstall_subkey
- Desktop WorkerW Host
- UI Model Cache
- Icon Bitmap Processing
- cache.rs
- discovered_app_to_record
- run
- ApplicationDeduplicator
- AI/Music Widget Config
- Unified Grid Solver
- .build_widget_item_ui
- Text Alignment Icons
- MenuEntry
- .normalize
- Focus Protocol Handler
- grid_cell_to_pixel_rect
- log.rs
- DiscoverySource
- TodoListWidgetConfig
- Media Control Icons
- Folder Action Icons
- Build Script Resources
- Graphify Usage Rules
- format_clock_and_date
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
- AppRecord
- WidgetRecord
- TodoListWidgetConfig
- ComGuard

## God Nodes (most connected - your core abstractions)
1. `LauncherConfig` - 124 edges
2. `save()` - 82 edges
3. `run()` - 47 edges
4. `WidgetRecord` - 31 edges
5. `AppRecord` - 24 edges
6. `WidgetType` - 23 edges
7. `IconData` - 23 edges
8. `compute_grid_columns()` - 19 edges
9. `discover_applications_progressive()` - 19 edges
10. `UiModelCache` - 18 edges

## Surprising Connections (you probably didn't know these)
- `test_refinement_20_music_and_sysmon_widgets()` --calls--> `registry_entry()`  [INFERRED]
  tests/management_test.rs → src/widgets.rs
- `test_image_widget_modes_slideshow_and_safe_removal()` --calls--> `load_widget_image_data()`  [INFERRED]
  tests/management_test.rs → src/widgets.rs
- `test_ai_agent_monitor_widget_and_service()` --calls--> `registry_entry()`  [INFERRED]
  tests/management_test.rs → src/widgets.rs
- `test_free_grid_placement_items_and_rejections()` --calls--> `compute_grid_columns()`  [INFERRED]
  tests/management_test.rs → src/widgets.rs
- `test_group_folder_free_placement_and_internal_integrity()` --calls--> `compute_grid_columns()`  [INFERRED]
  tests/management_test.rs → src/widgets.rs

## Import Cycles
- 3-file cycle: `src/apps.rs -> src/config.rs -> src/widgets.rs -> src/apps.rs`

## Hyperedges (group relationships)
- **App Folder Management Actions** — assets_icons_folder, assets_icons_folder_plus, assets_icons_folder_minus, assets_icons_folder_input [INFERRED 0.85]
- **Music Widget Media Controls** — assets_icons_music, assets_icons_play, assets_icons_pause, assets_icons_play_dark, assets_icons_pause_dark, assets_icons_skip_back, assets_icons_skip_forward, assets_icons_repeat [INFERRED 0.85]

## Communities (71 total, 29 thin omitted)

### Community 0 - "Win32 Dialog Controls"
Cohesion: 0.01
Nodes (11): BN_CLICKED, EN_CHANGE, IDC_APP_LISTVIEW, IDC_BROWSE_FILE, IDC_FILTER_LABEL, IDC_SEARCH_EDIT, IDC_SOURCE_COMBO, IDC_SOURCE_LABEL (+3 more)

### Community 1 - "Config & App Records"
Cohesion: 0.06
Nodes (16): DockConfig, DockPosition, Bottom, Left, Right, Top, generate_unique_id(), LauncherConfig (+8 more)

### Community 2 - "AI Agent Monitor"
Cohesion: 0.05
Nodes (74): AgentSession, AgentStatus, Completed, Error, Idle, NeedsInput, Thinking, Unknown (+66 more)

### Community 3 - "Window Chrome & DWM"
Cohesion: 0.03
Nodes (3): DROP_HANDLER, MAIN_HWND, TASKBAR_CREATED

### Community 4 - "COM File Dialog & GDI"
Cohesion: 0.05
Nodes (26): default_clock_alignment(), default_clock_bg_mode(), default_clock_font_family(), default_clock_line_height(), default_clock_size(), default_clock_weight(), default_date_format(), default_date_size() (+18 more)

### Community 5 - "Window Enumeration & Console"
Cohesion: 0.04
Nodes (6): AF_INET, ancestor_chain(), CHAIN_STOP, creation_time(), MAX_CHAIN, process_table()

### Community 6 - "Single-Instance & Pixel Buffers"
Cohesion: 0.05
Nodes (25): CMD_DESK_ADD_APP, CMD_DESK_ADD_WIDGET, CMD_DESK_DISPLAY, CMD_DESK_EDIT, CMD_DESK_NEW_GROUP, CMD_DESK_NEW_WORKSPACE, CMD_DESK_PERSONALIZE, CMD_DOCK_HIDE (+17 more)

### Community 7 - "Management Test Suite"
Cohesion: 0.07
Nodes (21): cells_overlap(), clamp_widget_size(), compute_grid_columns(), grid_span_to_pixel_size(), ConfigBackupGuard, test_add_from_path(), test_clean_application_titles_never_use_comments(), test_config_crud() (+13 more)

### Community 8 - "Shell Context Menu Win32"
Cohesion: 0.05
Nodes (16): build_popup(), CMIC_MASK_PTINVOKE, CMIC_MASK_UNICODE, cursor_or(), cursor_pos(), CUSTOM_CMD_BASE, handle_menu_message(), normalize_file_path() (+8 more)

### Community 9 - "Shell Icon Extraction COM"
Cohesion: 0.05
Nodes (5): ICON_PX, launch(), launch_blocking(), launch_record(), launch_record_blocking()

### Community 10 - "Media Session Playback"
Cohesion: 0.11
Nodes (21): clean_app_name(), CONTROLLER, cycle_media_session(), decode_thumbnail_bytes(), ensure_worker(), execute_session_cmd(), get_controller(), get_current_media_track() (+13 more)

### Community 11 - "System Monitor Metrics"
Cohesion: 0.09
Nodes (10): filetime_to_u64(), get_sysmon_state(), get_system_metrics(), query_dxgi_vram(), query_gpu_percent(), read_system_times_raw(), resolve_vram_adapter(), SYSMON_STATE (+2 more)

### Community 12 - "Registry & Autostart"
Cohesion: 0.09
Nodes (13): check(), disable(), enable(), LEGACY_VALUE_NAME, RUN_KEY, VALUE_NAME, clean_font_name(), cycle_font_family() (+5 more)

### Community 13 - "Cache & Serialization"
Cohesion: 0.17
Nodes (12): AppDragResolution, config_backup_path(), config_path(), CONFIG_VERSION, ID_COUNTER, load(), salvage_launcher_config(), now_unix_secs() (+4 more)

### Community 14 - "Widget Grid Geometry"
Cohesion: 0.13
Nodes (11): WIDGET_REGISTRY, WidgetCatalogEntry, WidgetType, AiAgentMonitor, Clock, Image, Music, StickyNotes (+3 more)

### Community 15 - "Add-App Dialog UI"
Cohesion: 0.21
Nodes (16): copy_text_to_clipboard(), EditHistoryState, filter_edit_subclass_proc(), handle_add_selected(), handle_browse_file(), icon_data_to_hicon_20(), insert_listview_row(), layout_picker_controls() (+8 more)

### Community 16 - "inspect_uninstall_subkey"
Cohesion: 0.21
Nodes (10): enumerate(), is_noise(), enumerate_uninstall_registry_view(), find_primary_exe_in_install_dir(), inspect_uninstall_subkey(), is_noise_executable(), is_noise_registry_name(), parse_executable_from_display_icon() (+2 more)

### Community 17 - "Desktop WorkerW Host"
Cohesion: 0.17
Nodes (14): attach(), class_name(), desktop_host(), ensure_geometry(), find_workerw(), has_defview(), insert_after(), reposition() (+6 more)

### Community 18 - "UI Model Cache"
Cohesion: 0.22
Nodes (5): load_icon_image_from_disk(), refresh_group_modal(), UiModelCache, workspace_layout_fingerprint(), widget_image_cache_key()

### Community 19 - "Icon Bitmap Processing"
Cohesion: 0.15
Nodes (16): display_name(), extract_icon(), extract_icon_sized(), hbitmap_to_rgba(), IconData, is_full_bleed(), trim_to_content(), decode_bmp_file() (+8 more)

### Community 20 - "cache.rs"
Cohesion: 0.17
Nodes (13): AppPayload, refresh_worker(), cache_dir(), CACHE_VERSION, data_dir(), icon_file_name(), Index, IndexEntry (+5 more)

### Community 21 - "discovered_app_to_record"
Cohesion: 0.13
Nodes (21): add_from_path(), extract_icon_from_path(), extract_icon_from_path_sized(), pick_application_file(), resolve_executable_display_name(), resolve_installed_display_name(), resolve_packaged_display_name(), resolve_shortcut() (+13 more)

### Community 22 - "run"
Cohesion: 0.24
Nodes (12): check_and_clear_dirty(), handle_focus_uri(), apply_dock_settings_command(), current_screen_and_columns(), main(), MenuGuard, now_minute(), refresh_dock_model() (+4 more)

### Community 23 - "ApplicationDeduplicator"
Cohesion: 0.47
Nodes (3): ApplicationDeduplicator, compute_identity_key(), normalize_path_key()

### Community 24 - "AI/Music Widget Config"
Cohesion: 0.15
Nodes (4): AiMonitorWidgetConfig, default_sysmon_refresh(), MusicWidgetConfig, SystemMonitorWidgetConfig

### Community 26 - "Unified Grid Solver"
Cohesion: 0.47
Nodes (9): advance_reading_pos(), clamp_widget_span(), detect_packed_widgets(), find_first_free_rect(), insert_widget_into_grid_order(), mark_rect_occupied(), rect_overlaps_occupied(), solve_unified_grid_layout() (+1 more)

### Community 27 - ".build_widget_item_ui"
Cohesion: 0.21
Nodes (5): current_usage(), build_ai_groups(), reuse_widget_nested_models(), ring_arc(), sync_vec_model()

### Community 28 - "Text Alignment Icons"
Cohesion: 0.22
Nodes (6): Align Center Icon (centered text lines, white stroke), Text Alignment Control (center), Align Left Icon (left-aligned text lines, white stroke 24x24), Text Alignment Control (left), Align Right Icon (right-justified text lines, white stroke, 24x24), Text Alignment Control (right)

### Community 29 - "MenuEntry"
Cohesion: 0.25
Nodes (8): MenuEntry, Item, Separator, Submenu, app_action_entries(), app_info_entries(), dock_settings_entries(), dock_settings_items()

### Community 30 - ".normalize"
Cohesion: 0.29
Nodes (3): default_line_type(), parse_line_format(), StickyNotesWidgetConfig

### Community 31 - "Focus Protocol Handler"
Cohesion: 0.48
Nodes (6): activate(), console_window_of(), focus_process_chain(), is_user_window(), window_title(), windows_of()

### Community 32 - "grid_cell_to_pixel_rect"
Cohesion: 0.46
Nodes (5): clamp_widget_position(), compute_grid_left(), grid_cell_to_pixel_rect(), pixel_pos_to_grid_cell(), registry_entry()

### Community 33 - "log.rs"
Cohesion: 0.31
Nodes (3): init(), LOG, write()

### Community 34 - "DiscoverySource"
Cohesion: 0.33
Nodes (5): DiscoverySource, InstalledRegistry, PackagedApp, StartMenuCommon, StartMenuUser

### Community 36 - "TodoListWidgetConfig"
Cohesion: 0.29
Nodes (4): CoverTransform, default_image_display_mode(), default_slideshow_interval(), ImageWidgetConfig

### Community 38 - "Media Control Icons"
Cohesion: 0.40
Nodes (5): Music Icon (music widget), Pause Icon, Pause Icon (dark variant), Play Icon, Play Icon (dark variant)

### Community 39 - "Folder Action Icons"
Cohesion: 0.50
Nodes (4): Folder Icon, Folder Input Icon (move into folder), Folder Minus Icon (remove from folder), Folder Plus Icon (create folder)

### Community 42 - "format_clock_and_date"
Cohesion: 0.47
Nodes (6): ClockWidgetConfig, format_clock_and_date(), format_system_time(), FormattedClock, test_clock_and_date_widget_formats_and_accuracy(), test_refinement_20_clock_weekday_and_responsive_formatting()

### Community 43 - "AI Widget Icons"
Cohesion: 0.67
Nodes (3): Bot Icon (AI monitor), Sparkles Icon (AI), Terminal Icon

### Community 44 - "Orbit App Logo"
Cohesion: 1.00
Nodes (3): Orbit App Logo, Connected Ring Nodes Motif, Diagonal Orbit Arcs Motif

### Community 62 - "AppRecord"
Cohesion: 0.18
Nodes (7): AppRecord, GroupRecord, WorkspaceRecord, run_app_action(), show_app_menu(), show_record_shell_menu(), workspace_widgets_structure_fingerprint()

### Community 63 - "WidgetRecord"
Cohesion: 0.33
Nodes (9): resolve_widget_resize(), compute_app_grid_positions(), find_initial_widget_grid_position(), find_initial_widget_position(), pixel_size_to_grid_span(), resolve_widget_grid_placement(), resolve_widget_placement(), widget_cells_overlap_any() (+1 more)

## Knowledge Gaps
- **58 isolated node(s):** `Working`, `Thinking`, `NeedsInput`, `Idle`, `Error` (+53 more)
  These have ≤1 connection - possible missing edges or undocumented components. (Counts symbols only; 530 node(s) total have ≤1 connection when file, concept and rationale nodes are included.)
- **29 thin communities (<3 nodes) omitted from report** — run `graphify query` to explore isolated nodes.

## Suggested Questions
_Questions this graph is uniquely positioned to answer:_

- **Why does `LauncherConfig` connect `Config & App Records` to `Single-Instance & Pixel Buffers`, `Cache & Serialization`, `UI Model Cache`, `run`, `MenuEntry`, `AppRecord`, `WidgetRecord`?**
  _High betweenness centrality (0.139) - this node is a cross-community bridge._
- **Are the 8 inferred relationships involving `run()` (e.g. with `.drop()` and `compute_grid_left()`) actually correct?**
  _`run()` has 8 INFERRED edges - model-reasoned connections that need verification._
- **What connects `Working`, `Thinking`, `NeedsInput` to the rest of the system?**
  _58 weakly-connected nodes found - possible documentation gaps or missing edges._
- **Should `Win32 Dialog Controls` be split into smaller, more focused modules?**
  _Cohesion score 0.011111111111111112 - nodes in this community are weakly interconnected._
- **Why does `AppRecord` connect `AppRecord` to `Win32 Dialog Controls`, `Config & App Records`, `Single-Instance & Pixel Buffers`, `Shell Icon Extraction COM`, `Cache & Serialization`, `Add-App Dialog UI`, `discovered_app_to_record`?**
  _High betweenness centrality (0.088) - this node is a cross-community bridge._
- **Should `Config & App Records` be split into smaller, more focused modules?**
  _Cohesion score 0.058528654653840946 - nodes in this community are weakly interconnected._
- **Why does `log!` connect `cache.rs` to `Win32 Dialog Controls`, `log.rs`, `AI Agent Monitor`, `Window Chrome & DWM`, `COM File Dialog & GDI`, `Shell Icon Extraction COM`, `Cache & Serialization`?**
  _High betweenness centrality (0.041) - this node is a cross-community bridge._