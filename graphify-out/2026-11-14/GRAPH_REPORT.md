# Graph Report - project-grid-desktop  (2026-11-13)

## Corpus Check
- 20 files · ~65,040 words
- Verdict: corpus is large enough that graph structure adds value.
- Unclassified: 6 file(s) not represented in the graph (top: (none) 1, .manifest 1, .rc 1)

## Summary
- 1218 nodes · 2566 edges · 70 communities (42 shown, 28 thin omitted)
- Extraction: 95% EXTRACTED · 5% INFERRED · 0% AMBIGUOUS · INFERRED: 125 edges (avg confidence: 0.84)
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
- Context Menu Dispatch
- Discovery Cache & Sources
- AI/Music Widget Config
- Unified Grid Solver
- WorkspaceRecord
- Text Alignment Icons
- MenuEntry
- Shell Item Enumeration
- Focus Protocol Handler
- compute_grid_columns
- log.rs
- Dock Position Enum
- TodoListWidgetConfig
- Media Control Icons
- Folder Action Icons
- Build Script Resources
- Graphify Usage Rules
- Popup Menu Builder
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

## God Nodes (most connected - your core abstractions)
1. `LauncherConfig` - 122 edges
2. `save()` - 80 edges
3. `run()` - 39 edges
4. `WidgetRecord` - 30 edges
5. `AppRecord` - 24 edges
6. `WidgetType` - 23 edges
7. `IconData` - 23 edges
8. `discover_applications_progressive()` - 19 edges
9. `compute_grid_columns()` - 19 edges
10. `UiModelCache` - 18 edges

## Surprising Connections (you probably didn't know these)
- `test_refinement_20_music_and_sysmon_widgets()` --calls--> `registry_entry()`  [INFERRED]
  tests/management_test.rs → src/widgets.rs
- `test_image_widget_modes_slideshow_and_safe_removal()` --calls--> `load_widget_image_data()`  [INFERRED]
  tests/management_test.rs → src/widgets.rs
- `test_free_grid_placement_items_and_rejections()` --calls--> `compute_grid_columns()`  [INFERRED]
  tests/management_test.rs → src/widgets.rs
- `test_group_folder_free_placement_and_internal_integrity()` --calls--> `compute_grid_columns()`  [INFERRED]
  tests/management_test.rs → src/widgets.rs
- `test_ai_agent_monitor_widget_and_service()` --calls--> `registry_entry()`  [INFERRED]
  tests/management_test.rs → src/widgets.rs

## Import Cycles
- 3-file cycle: `src/apps.rs -> src/config.rs -> src/widgets.rs -> src/apps.rs`

## Hyperedges (group relationships)
- **App Folder Management Actions** — assets_icons_folder, assets_icons_folder_plus, assets_icons_folder_minus, assets_icons_folder_input [INFERRED 0.85]
- **Music Widget Media Controls** — assets_icons_music, assets_icons_play, assets_icons_pause, assets_icons_play_dark, assets_icons_pause_dark, assets_icons_skip_back, assets_icons_skip_forward, assets_icons_repeat [INFERRED 0.85]

## Communities (70 total, 28 thin omitted)

### Community 0 - "Win32 Dialog Controls"
Cohesion: 0.01
Nodes (11): BN_CLICKED, EN_CHANGE, IDC_APP_LISTVIEW, IDC_BROWSE_FILE, IDC_FILTER_LABEL, IDC_SEARCH_EDIT, IDC_SOURCE_COMBO, IDC_SOURCE_LABEL (+3 more)

### Community 1 - "Config & App Records"
Cohesion: 0.06
Nodes (16): data_dir(), config_backup_path(), config_path(), DockConfig, generate_unique_id(), LauncherConfig, load(), normalize_grid_order() (+8 more)

### Community 2 - "AI Agent Monitor"
Cohesion: 0.05
Nodes (75): AgentSession, AgentStatus, Completed, Error, Idle, NeedsInput, Thinking, Unknown (+67 more)

### Community 3 - "Window Chrome & DWM"
Cohesion: 0.03
Nodes (3): DROP_HANDLER, MAIN_HWND, TASKBAR_CREATED

### Community 4 - "COM File Dialog & GDI"
Cohesion: 0.05
Nodes (23): default_clock_alignment(), default_clock_bg_mode(), default_clock_font_family(), default_clock_line_height(), default_clock_size(), default_clock_weight(), default_date_format(), default_date_size() (+15 more)

### Community 5 - "Window Enumeration & Console"
Cohesion: 0.04
Nodes (6): AF_INET, ancestor_chain(), CHAIN_STOP, creation_time(), MAX_CHAIN, process_table()

### Community 6 - "Single-Instance & Pixel Buffers"
Cohesion: 0.05
Nodes (29): AiUsageUi, apply_dock_settings_command(), CMD_DESK_ADD_APP, CMD_DESK_ADD_WIDGET, CMD_DESK_DISPLAY, CMD_DESK_EDIT, CMD_DESK_NEW_GROUP, CMD_DESK_NEW_WORKSPACE (+21 more)

### Community 7 - "Management Test Suite"
Cohesion: 0.07
Nodes (19): ClockWidgetConfig, format_clock_and_date(), format_system_time(), FormattedClock, ConfigBackupGuard, test_add_from_path(), test_clean_application_titles_never_use_comments(), test_clock_and_date_widget_formats_and_accuracy() (+11 more)

### Community 8 - "Shell Context Menu Win32"
Cohesion: 0.05
Nodes (3): CMIC_MASK_PTINVOKE, CMIC_MASK_UNICODE, CUSTOM_CMD_BASE

### Community 9 - "Shell Icon Extraction COM"
Cohesion: 0.06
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
Cohesion: 0.12
Nodes (12): AppDragResolution, CONFIG_VERSION, ID_COUNTER, default_line_type(), default_note_color(), default_note_format_mode(), parse_line_format(), StickyChecklistItem (+4 more)

### Community 14 - "Widget Grid Geometry"
Cohesion: 0.18
Nodes (14): clamp_widget_span(), pixel_size_to_grid_span(), registry_entry(), WIDGET_REGISTRY, WidgetCatalogEntry, WidgetType, AiAgentMonitor, Clock (+6 more)

### Community 15 - "Add-App Dialog UI"
Cohesion: 0.21
Nodes (16): copy_text_to_clipboard(), EditHistoryState, filter_edit_subclass_proc(), handle_add_selected(), handle_browse_file(), icon_data_to_hicon_20(), insert_listview_row(), layout_picker_controls() (+8 more)

### Community 16 - "inspect_uninstall_subkey"
Cohesion: 0.33
Nodes (7): enumerate_uninstall_registry_view(), find_primary_exe_in_install_dir(), inspect_uninstall_subkey(), is_noise_executable(), parse_executable_from_display_icon(), read_reg_dword(), read_reg_sz()

### Community 17 - "Desktop WorkerW Host"
Cohesion: 0.16
Nodes (14): attach(), class_name(), desktop_host(), ensure_geometry(), find_workerw(), has_defview(), insert_after(), reposition() (+6 more)

### Community 18 - "UI Model Cache"
Cohesion: 0.19
Nodes (10): current_screen_and_columns(), load_icon_image_from_disk(), MenuGuard, refresh_dock_model(), refresh_grid_model(), refresh_group_modal(), refresh_widgets_model(), release_stale_pointer() (+2 more)

### Community 19 - "Icon Bitmap Processing"
Cohesion: 0.23
Nodes (12): extract_icon_sized(), hbitmap_to_rgba(), IconData, is_full_bleed(), trim_to_content(), decode_bmp_file(), decode_png_preserving_alpha(), decode_via_shell_image_factory() (+4 more)

### Community 20 - "cache.rs"
Cohesion: 0.18
Nodes (10): AppPayload, refresh_worker(), cache_dir(), CACHE_VERSION, Index, IndexEntry, load(), read_png() (+2 more)

### Community 21 - "discovered_app_to_record"
Cohesion: 0.17
Nodes (15): add_from_path(), ComGuard, extract_icon_from_path(), extract_icon_from_path_sized(), pick_application_file(), resolve_executable_display_name(), resolve_installed_display_name(), resolve_packaged_display_name() (+7 more)

### Community 22 - "Context Menu Dispatch"
Cohesion: 0.19
Nodes (10): cursor_or(), cursor_pos(), handle_menu_message(), normalize_file_path(), open_file_location(), set_active_menu(), shell_verb(), show_custom_menu() (+2 more)

### Community 23 - "Discovery Cache & Sources"
Cohesion: 0.10
Nodes (17): ApplicationDeduplicator, clear_discovery_cache(), collect_start_menu_shortcuts(), compute_identity_key(), discover_applications_progressive(), DiscoveredApp, discovery_cache(), DISCOVERY_CACHE (+9 more)

### Community 24 - "AI/Music Widget Config"
Cohesion: 0.15
Nodes (4): AiMonitorWidgetConfig, default_sysmon_refresh(), MusicWidgetConfig, SystemMonitorWidgetConfig

### Community 26 - "Unified Grid Solver"
Cohesion: 0.47
Nodes (8): advance_reading_pos(), detect_packed_widgets(), find_first_free_rect(), insert_widget_into_grid_order(), mark_rect_occupied(), rect_overlaps_occupied(), solve_unified_grid_layout(), UnifiedGridSolution

### Community 27 - "WorkspaceRecord"
Cohesion: 0.19
Nodes (5): GroupRecord, WorkspaceRecord, ring_arc(), workspace_layout_fingerprint(), workspace_widgets_structure_fingerprint()

### Community 28 - "Text Alignment Icons"
Cohesion: 0.22
Nodes (6): Align Center Icon (centered text lines, white stroke), Text Alignment Control (center), Align Left Icon (left-aligned text lines, white stroke 24x24), Text Alignment Control (left), Align Right Icon (right-justified text lines, white stroke, 24x24), Text Alignment Control (right)

### Community 29 - "MenuEntry"
Cohesion: 0.25
Nodes (8): MenuEntry, Item, Separator, Submenu, app_action_entries(), app_info_entries(), dock_settings_entries(), dock_settings_items()

### Community 30 - "Shell Item Enumeration"
Cohesion: 0.29
Nodes (6): display_name(), enumerate(), extract_icon(), is_noise(), is_noise_registry_name(), pick_image_files()

### Community 31 - "Focus Protocol Handler"
Cohesion: 0.48
Nodes (6): activate(), console_window_of(), focus_process_chain(), is_user_window(), window_title(), windows_of()

### Community 32 - "compute_grid_columns"
Cohesion: 0.21
Nodes (12): cells_overlap(), clamp_widget_position(), clamp_widget_size(), compute_grid_columns(), compute_grid_left(), grid_cell_to_pixel_rect(), grid_span_to_pixel_size(), pixel_pos_to_grid_cell() (+4 more)

### Community 33 - "log.rs"
Cohesion: 0.27
Nodes (4): init(), LOG, log!, write()

### Community 34 - "Dock Position Enum"
Cohesion: 0.29
Nodes (6): DockPosition, Bottom, Left, Right, Top, DOCK_POSITIONS

### Community 36 - "TodoListWidgetConfig"
Cohesion: 0.22
Nodes (3): default_image_display_mode(), default_slideshow_interval(), ImageWidgetConfig

### Community 38 - "Media Control Icons"
Cohesion: 0.40
Nodes (5): Music Icon (music widget), Pause Icon, Pause Icon (dark variant), Play Icon, Play Icon (dark variant)

### Community 39 - "Folder Action Icons"
Cohesion: 0.50
Nodes (4): Folder Icon, Folder Input Icon (move into folder), Folder Minus Icon (remove from folder), Folder Plus Icon (create folder)

### Community 42 - "Popup Menu Builder"
Cohesion: 0.83
Nodes (3): build_popup(), prepend_entries(), wide()

### Community 43 - "AI Widget Icons"
Cohesion: 0.67
Nodes (3): Bot Icon (AI monitor), Sparkles Icon (AI), Terminal Icon

### Community 44 - "Orbit App Logo"
Cohesion: 1.00
Nodes (3): Orbit App Logo, Connected Ring Nodes Motif, Diagonal Orbit Arcs Motif

### Community 62 - "AppRecord"
Cohesion: 0.36
Nodes (4): AppRecord, run_app_action(), show_app_menu(), show_record_shell_menu()

### Community 63 - "WidgetRecord"
Cohesion: 0.50
Nodes (7): compute_app_grid_positions(), find_initial_widget_grid_position(), find_initial_widget_position(), resolve_widget_grid_placement(), resolve_widget_placement(), widget_cells_overlap_any(), WidgetRecord

## Knowledge Gaps
- **58 isolated node(s):** `Working`, `Thinking`, `NeedsInput`, `Idle`, `Error` (+53 more)
  These have ≤1 connection - possible missing edges or undocumented components. (Counts symbols only; 525 node(s) total have ≤1 connection when file, concept and rationale nodes are included.)
- **28 thin communities (<3 nodes) omitted from report** — run `graphify query` to explore isolated nodes.

## Suggested Questions
_Questions this graph is uniquely positioned to answer:_

- **Why does `LauncherConfig` connect `Config & App Records` to `compute_grid_columns`, `Single-Instance & Pixel Buffers`, `Cache & Serialization`, `Widget Grid Geometry`, `UI Model Cache`, `WorkspaceRecord`, `MenuEntry`, `AppRecord`, `WidgetRecord`?**
  _High betweenness centrality (0.105) - this node is a cross-community bridge._
- **Are the 9 inferred relationships involving `run()` (e.g. with `.drop()` and `compute_grid_columns()`) actually correct?**
  _`run()` has 9 INFERRED edges - model-reasoned connections that need verification._
- **What connects `Working`, `Thinking`, `NeedsInput` to the rest of the system?**
  _58 weakly-connected nodes found - possible documentation gaps or missing edges._
- **Should `Win32 Dialog Controls` be split into smaller, more focused modules?**
  _Cohesion score 0.011049723756906077 - nodes in this community are weakly interconnected._
- **Why does `AppRecord` connect `AppRecord` to `Win32 Dialog Controls`, `Config & App Records`, `Single-Instance & Pixel Buffers`, `Shell Icon Extraction COM`, `Cache & Serialization`, `Add-App Dialog UI`, `discovered_app_to_record`, `WorkspaceRecord`?**
  _High betweenness centrality (0.092) - this node is a cross-community bridge._
- **Should `Config & App Records` be split into smaller, more focused modules?**
  _Cohesion score 0.0623342175066313 - nodes in this community are weakly interconnected._
- **Why does `log!` connect `log.rs` to `Win32 Dialog Controls`, `AI Agent Monitor`, `Window Chrome & DWM`, `COM File Dialog & GDI`, `Shell Icon Extraction COM`, `Cache & Serialization`, `cache.rs`?**
  _High betweenness centrality (0.059) - this node is a cross-community bridge._