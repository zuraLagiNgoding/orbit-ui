# Graph Report - project-grid-desktop  (2026-11-10)

## Corpus Check
- 55 files · ~57,452 words
- Verdict: corpus is large enough that graph structure adds value.
- Unclassified: 6 file(s) not represented in the graph (top: (none) 1, .manifest 1, .rc 1)

## Summary
- 1038 nodes · 2228 edges · 60 communities (29 shown, 31 thin omitted)
- Extraction: 95% EXTRACTED · 5% INFERRED · 0% AMBIGUOUS · INFERRED: 107 edges (avg confidence: 0.84)
- Token cost: 93,504 input · 0 output

## Community Hubs (Navigation)
- Win32 Dialog & GDI Controls
- Launcher Config Core
- App Discovery & Icon Extraction
- AI Agent Monitor
- Main Window & Grid Model
- COM Icon Rendering
- Native Shell Context Menu
- Music Media Session
- File/Image Picker Dialogs
- System Resource Monitor
- Autostart Registry
- Management Test Suite
- App Picker Dialog UI
- Clock Widget Config
- Desktop WorkerW Attach
- Widget Provider Configs
- Workspace Grid Ordering
- Widget Type Enum
- Uninstall Registry Scan
- Grid Geometry & Placement Tests
- Sticky Note Content Model
- Logging
- Grid Cell Math
- Widget Placement Resolution
- Shell Item Enumeration
- Config Versioning & IDs
- Todo List Widget
- Media Playback Icons
- Build Script (Resources)
- Sticky Notes Config
- Folder Action Icons
- Graphify Usage Rules
- Global Caches & Locks
- AI Monitor Icons
- Orbit Logo
- Image Widget Defaults
- System Monitor Icons
- Todo Icons
- Chevron Icons
- Add Widget Icons
- Edit & Notes Icons
- Delete/Close Icons
- Active Picker Handle
- Taskbar Created Message
- Main Window Handle
- HICON Conversion
- Drop Handler
- Align Center Icon
- Align Left Icon
- Align Right Icon
- Clock Icon
- Drag Handle Icon
- Image Icon
- Repeat Icon
- Settings Icon
- Skip Back Icon
- Skip Forward Icon
- Orbit Crate

## God Nodes (most connected - your core abstractions)
1. `LauncherConfig` - 109 edges
2. `save()` - 81 edges
3. `run()` - 46 edges
4. `WidgetRecord` - 30 edges
5. `IconData` - 23 edges
6. `WidgetType` - 23 edges
7. `discover_applications_progressive()` - 19 edges
8. `compute_grid_columns()` - 19 edges
9. `AppRecord` - 18 edges
10. `UiModelCache` - 17 edges

## Surprising Connections (you probably didn't know these)
- `test_refinement_20_music_and_sysmon_widgets()` --calls--> `registry_entry()`  [INFERRED]
  tests/management_test.rs → src/widgets.rs
- `test_ai_agent_monitor_widget_and_service()` --calls--> `registry_entry()`  [INFERRED]
  tests/management_test.rs → src/widgets.rs
- `test_free_grid_placement_items_and_rejections()` --calls--> `compute_grid_columns()`  [INFERRED]
  tests/management_test.rs → src/widgets.rs
- `test_group_folder_free_placement_and_internal_integrity()` --calls--> `compute_grid_columns()`  [INFERRED]
  tests/management_test.rs → src/widgets.rs
- `test_mixed_layout_multi_cell_widgets_and_apps_reflow_no_overlap()` --calls--> `cells_overlap()`  [INFERRED]
  tests/management_test.rs → src/widgets.rs

## Import Cycles
- 3-file cycle: `src/apps.rs -> src/config.rs -> src/widgets.rs -> src/apps.rs`

## Hyperedges (group relationships)
- **Music Widget Media Controls** — assets_icons_music, assets_icons_play, assets_icons_pause, assets_icons_play_dark, assets_icons_pause_dark, assets_icons_skip_back, assets_icons_skip_forward, assets_icons_repeat [INFERRED 0.85]
- **App Folder Management Actions** — assets_icons_folder, assets_icons_folder_plus, assets_icons_folder_minus, assets_icons_folder_input [INFERRED 0.85]
- **Widget Text Alignment Controls** — assets_icons_align_left, assets_icons_align_center, assets_icons_align_right [INFERRED 0.85]

## Communities (60 total, 31 thin omitted)

### Community 0 - "Win32 Dialog & GDI Controls"
Cohesion: 0.01
Nodes (11): BN_CLICKED, EN_CHANGE, IDC_APP_LISTVIEW, IDC_BROWSE_FILE, IDC_FILTER_LABEL, IDC_SEARCH_EDIT, IDC_SOURCE_COMBO, IDC_SOURCE_LABEL (+3 more)

### Community 1 - "Launcher Config Core"
Cohesion: 0.07
Nodes (13): data_dir(), config_backup_path(), config_path(), generate_unique_id(), LauncherConfig, load(), salvage_launcher_config(), save() (+5 more)

### Community 2 - "App Discovery & Icon Extraction"
Cohesion: 0.05
Nodes (55): add_from_path(), AppPayload, extract_icon(), extract_icon_from_path(), extract_icon_from_path_sized(), extract_icon_sized(), hbitmap_to_rgba(), IconData (+47 more)

### Community 4 - "AI Agent Monitor"
Cohesion: 0.07
Nodes (49): AgentSession, AgentStatus, Completed, Error, Idle, NeedsInput, Thinking, Unknown (+41 more)

### Community 5 - "Main Window & Grid Model"
Cohesion: 0.07
Nodes (17): read_png(), GroupRecord, current_screen_and_columns(), load_icon_image_from_disk(), refresh_grid_model(), refresh_group_modal(), refresh_widgets_model(), UiModelCache (+9 more)

### Community 7 - "Native Shell Context Menu"
Cohesion: 0.07
Nodes (7): CMIC_MASK_PTINVOKE, CMIC_MASK_UNICODE, handle_menu_message(), normalize_file_path(), set_active_menu(), show_desktop_context_menu(), show_file_context_menu()

### Community 8 - "Music Media Session"
Cohesion: 0.10
Nodes (22): clean_app_name(), CONTROLLER, cycle_media_session(), decode_thumbnail_bytes(), ensure_worker(), execute_session_cmd(), get_controller(), get_current_media_track() (+14 more)

### Community 9 - "File/Image Picker Dialogs"
Cohesion: 0.06
Nodes (16): ComGuard, DEFAULT_GRID_COLUMNS, GRID_BOTTOM_MARGIN, GRID_SIDE_MARGIN, hbitmap_to_rgba_image(), MAX_WIDGET_IMAGE_PX, MONTHS_FULL, MONTHS_SHORT (+8 more)

### Community 10 - "System Resource Monitor"
Cohesion: 0.10
Nodes (9): filetime_to_u64(), get_sysmon_state(), get_system_metrics(), query_dxgi_vram(), query_gpu_percent(), read_system_times_raw(), SYSMON_STATE, SysmonState (+1 more)

### Community 11 - "Autostart Registry"
Cohesion: 0.09
Nodes (13): check(), disable(), enable(), LEGACY_VALUE_NAME, RUN_KEY, VALUE_NAME, clean_font_name(), cycle_font_family() (+5 more)

### Community 12 - "Management Test Suite"
Cohesion: 0.09
Nodes (9): ConfigBackupGuard, test_add_from_path(), test_clean_application_titles_never_use_comments(), test_config_crud(), test_native_context_menus(), test_progressive_application_discovery_and_deduplication(), test_refinement_20_music_and_sysmon_widgets(), test_reorder_and_group_apps() (+1 more)

### Community 13 - "App Picker Dialog UI"
Cohesion: 0.21
Nodes (16): pick_application_file(), copy_text_to_clipboard(), EditHistoryState, filter_edit_subclass_proc(), handle_add_selected(), handle_browse_file(), insert_listview_row(), layout_picker_controls() (+8 more)

### Community 14 - "Clock Widget Config"
Cohesion: 0.12
Nodes (17): ClockWidgetConfig, default_clock_alignment(), default_clock_bg_mode(), default_clock_font_family(), default_clock_line_height(), default_clock_size(), default_clock_weight(), default_date_format() (+9 more)

### Community 15 - "Desktop WorkerW Attach"
Cohesion: 0.21
Nodes (11): attach(), class_name(), desktop_host(), find_workerw(), has_defview(), insert_after(), reposition(), set_acrylic_backdrop() (+3 more)

### Community 16 - "Widget Provider Configs"
Cohesion: 0.12
Nodes (5): AiMonitorWidgetConfig, default_sysmon_refresh(), ImageWidgetConfig, MusicWidgetConfig, SystemMonitorWidgetConfig

### Community 17 - "Workspace Grid Ordering"
Cohesion: 0.28
Nodes (10): normalize_grid_order(), WorkspaceRecord, advance_reading_pos(), detect_packed_widgets(), find_first_free_rect(), insert_widget_into_grid_order(), mark_rect_occupied(), rect_overlaps_occupied() (+2 more)

### Community 18 - "Widget Type Enum"
Cohesion: 0.15
Nodes (9): WidgetType, AiAgentMonitor, Clock, Image, Music, StickyNotes, SystemMonitor, TodoList (+1 more)

### Community 19 - "Uninstall Registry Scan"
Cohesion: 0.26
Nodes (8): enumerate_uninstall_registry_view(), find_primary_exe_in_install_dir(), inspect_uninstall_subkey(), is_noise_executable(), is_noise_registry_name(), parse_executable_from_display_icon(), read_reg_dword(), read_reg_sz()

### Community 20 - "Grid Geometry & Placement Tests"
Cohesion: 0.22
Nodes (11): cells_overlap(), clamp_widget_position(), clamp_widget_size(), compute_grid_columns(), grid_span_to_pixel_size(), test_free_grid_placement_items_and_rejections(), test_group_folder_free_placement_and_internal_integrity(), test_image_widget_exact_occupancy_all_dimensions() (+3 more)

### Community 21 - "Sticky Note Content Model"
Cohesion: 0.20
Nodes (7): default_line_type(), default_note_color(), default_note_format_mode(), StickyChecklistItem, StickyLineItem, StickyNoteItem, TextSpan

### Community 22 - "Logging"
Cohesion: 0.27
Nodes (4): init(), LOG, write(), main()

### Community 23 - "Grid Cell Math"
Cohesion: 0.44
Nodes (6): clamp_widget_span(), compute_grid_left(), grid_cell_to_pixel_rect(), pixel_pos_to_grid_cell(), pixel_size_to_grid_span(), registry_entry()

### Community 24 - "Widget Placement Resolution"
Cohesion: 0.50
Nodes (7): compute_app_grid_positions(), find_initial_widget_grid_position(), find_initial_widget_position(), resolve_widget_grid_placement(), resolve_widget_placement(), widget_cells_overlap_any(), WidgetRecord

### Community 25 - "Shell Item Enumeration"
Cohesion: 0.40
Nodes (4): display_name(), enumerate(), is_noise(), pick_image_files()

### Community 26 - "Config Versioning & IDs"
Cohesion: 0.40
Nodes (3): AppDragResolution, CONFIG_VERSION, ID_COUNTER

### Community 28 - "Media Playback Icons"
Cohesion: 0.40
Nodes (5): Music Icon (music widget), Pause Icon, Pause Icon (dark variant), Play Icon, Play Icon (dark variant)

### Community 31 - "Folder Action Icons"
Cohesion: 0.50
Nodes (4): Folder Icon, Folder Input Icon (move into folder), Folder Minus Icon (remove from folder), Folder Plus Icon (create folder)

### Community 34 - "AI Monitor Icons"
Cohesion: 0.67
Nodes (3): Bot Icon (AI monitor), Sparkles Icon (AI), Terminal Icon

### Community 35 - "Orbit Logo"
Cohesion: 1.00
Nodes (3): Orbit App Logo, Connected Ring Nodes Motif, Diagonal Orbit Arcs Motif

## Knowledge Gaps
- **51 isolated node(s):** `orbit`, `Working`, `Thinking`, `NeedsInput`, `Idle` (+46 more)
  These have ≤1 connection - possible missing edges or undocumented components. (Counts symbols only; 442 node(s) total have ≤1 connection when file, concept and rationale nodes are included.)
- **31 thin communities (<3 nodes) omitted from report** — run `graphify query` to explore isolated nodes.

## Suggested Questions
_Questions this graph is uniquely positioned to answer:_

- **Why does `LauncherConfig` connect `Launcher Config Core` to `App Discovery & Icon Extraction`, `Main Window & Grid Model`, `Workspace Grid Ordering`, `Widget Placement Resolution`, `Config Versioning & IDs`?**
  _High betweenness centrality (0.142) - this node is a cross-community bridge._
- **Are the 8 inferred relationships involving `run()` (e.g. with `.drop()` and `compute_grid_left()`) actually correct?**
  _`run()` has 8 INFERRED edges - model-reasoned connections that need verification._
- **What connects `orbit`, `Working`, `Thinking` to the rest of the system?**
  _51 weakly-connected nodes found - possible documentation gaps or missing edges._
- **Should `Win32 Dialog & GDI Controls` be split into smaller, more focused modules?**
  _Cohesion score 0.010752688172043012 - nodes in this community are weakly interconnected._
- **Why does `AppRecord` connect `App Discovery & Icon Extraction` to `Win32 Dialog & GDI Controls`, `Launcher Config Core`, `Main Window & Grid Model`, `COM Icon Rendering`, `App Picker Dialog UI`, `Workspace Grid Ordering`, `Config Versioning & IDs`?**
  _High betweenness centrality (0.092) - this node is a cross-community bridge._
- **Should `Launcher Config Core` be split into smaller, more focused modules?**
  _Cohesion score 0.07051282051282051 - nodes in this community are weakly interconnected._
- **Why does `run()` connect `AI Agent Monitor` to `Launcher Config Core`, `App Discovery & Icon Extraction`, `Main Window & Grid Model`, `Native Shell Context Menu`, `Music Media Session`, `Autostart Registry`, `App Picker Dialog UI`, `Clock Widget Config`, `Desktop WorkerW Attach`, `Grid Geometry & Placement Tests`, `Logging`, `Grid Cell Math`, `Widget Placement Resolution`, `Shell Item Enumeration`?**
  _High betweenness centrality (0.056) - this node is a cross-community bridge._