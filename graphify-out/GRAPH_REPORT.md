# Graph Report - project-grid-desktop  (2026-11-17)

## Corpus Check
- 20 files · ~66,953 words
- Verdict: corpus is large enough that graph structure adds value.
- Unclassified: 6 file(s) not represented in the graph (top: (none) 1, .manifest 1, .rc 1)

## Summary
- 1243 nodes · 2599 edges · 73 communities (42 shown, 31 thin omitted)
- Extraction: 95% EXTRACTED · 5% INFERRED · 0% AMBIGUOUS · INFERRED: 128 edges (avg confidence: 0.84)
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
- WidgetType
- Add-App Dialog UI
- inspect_uninstall_subkey
- Desktop WorkerW Host
- UI Model Cache
- Icon Bitmap Processing
- cache.rs
- DiscoveredApp
- run
- ApplicationDeduplicator
- AI/Music Widget Config
- Unified Grid Solver
- .get_or_update_workspace_widgets_model
- Text Alignment Icons
- run
- show_custom_menu
- Focus Protocol Handler
- DockPosition
- log.rs
- prepend_entries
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
- show_file_context_menu
- TodoListWidgetConfig
- .init
- display_name
- build_ai_groups

## God Nodes (most connected - your core abstractions)
1. `LauncherConfig` - 124 edges
2. `save()` - 81 edges
3. `run()` - 42 edges
4. `WidgetRecord` - 31 edges
5. `AppRecord` - 24 edges
6. `WidgetType` - 23 edges
7. `IconData` - 23 edges
8. `discover_applications_progressive()` - 19 edges
9. `compute_grid_columns()` - 19 edges
10. `UiModelCache` - 18 edges

## Surprising Connections (you probably didn't know these)
- `test_image_widget_transparent_png_alpha_preservation()` --calls--> `load_widget_image_data()`  [INFERRED]
  tests/management_test.rs → src/widgets.rs
- `test_refinement_20_music_and_sysmon_widgets()` --calls--> `registry_entry()`  [INFERRED]
  tests/management_test.rs → src/widgets.rs
- `test_image_widget_modes_slideshow_and_safe_removal()` --calls--> `load_widget_image_data()`  [INFERRED]
  tests/management_test.rs → src/widgets.rs
- `test_ai_agent_monitor_widget_and_service()` --calls--> `registry_entry()`  [INFERRED]
  tests/management_test.rs → src/widgets.rs
- `test_refinement_20_clock_weekday_and_responsive_formatting()` --calls--> `format_clock_and_date()`  [INFERRED]
  tests/management_test.rs → src/widgets.rs

## Import Cycles
- 3-file cycle: `src/apps.rs -> src/config.rs -> src/widgets.rs -> src/apps.rs`

## Hyperedges (group relationships)
- **App Folder Management Actions** — assets_icons_folder, assets_icons_folder_plus, assets_icons_folder_minus, assets_icons_folder_input [INFERRED 0.85]
- **Music Widget Media Controls** — assets_icons_music, assets_icons_play, assets_icons_pause, assets_icons_play_dark, assets_icons_pause_dark, assets_icons_skip_back, assets_icons_skip_forward, assets_icons_repeat [INFERRED 0.85]

## Communities (73 total, 31 thin omitted)

### Community 0 - "Win32 Dialog Controls"
Cohesion: 0.01
Nodes (11): BN_CLICKED, EN_CHANGE, IDC_APP_LISTVIEW, IDC_BROWSE_FILE, IDC_FILTER_LABEL, IDC_SEARCH_EDIT, IDC_SOURCE_COMBO, IDC_SOURCE_LABEL (+3 more)

### Community 1 - "Config & App Records"
Cohesion: 0.06
Nodes (15): AppRecord, config_backup_path(), config_path(), DockConfig, generate_unique_id(), LauncherConfig, load(), normalize_layout() (+7 more)

### Community 2 - "AI Agent Monitor"
Cohesion: 0.05
Nodes (73): AgentSession, AgentStatus, Completed, Error, Idle, NeedsInput, Thinking, Unknown (+65 more)

### Community 3 - "Window Chrome & DWM"
Cohesion: 0.03
Nodes (3): DROP_HANDLER, MAIN_HWND, TASKBAR_CREATED

### Community 4 - "COM File Dialog & GDI"
Cohesion: 0.07
Nodes (24): default_clock_alignment(), default_clock_bg_mode(), default_clock_font_family(), default_clock_line_height(), default_clock_size(), default_clock_weight(), default_date_format(), default_date_size() (+16 more)

### Community 5 - "Window Enumeration & Console"
Cohesion: 0.04
Nodes (6): AF_INET, ancestor_chain(), CHAIN_STOP, creation_time(), MAX_CHAIN, process_table()

### Community 6 - "Single-Instance & Pixel Buffers"
Cohesion: 0.05
Nodes (26): AiUsageUi, CMD_DESK_ADD_APP, CMD_DESK_ADD_WIDGET, CMD_DESK_DISPLAY, CMD_DESK_EDIT, CMD_DESK_NEW_GROUP, CMD_DESK_NEW_WORKSPACE, CMD_DESK_PERSONALIZE (+18 more)

### Community 7 - "Management Test Suite"
Cohesion: 0.07
Nodes (18): cells_overlap(), compute_grid_columns(), ConfigBackupGuard, test_add_from_path(), test_clean_application_titles_never_use_comments(), test_config_crud(), test_free_grid_placement_items_and_rejections(), test_group_folder_free_placement_and_internal_integrity() (+10 more)

### Community 8 - "Shell Context Menu Win32"
Cohesion: 0.05
Nodes (3): CMIC_MASK_PTINVOKE, CMIC_MASK_UNICODE, CUSTOM_CMD_BASE

### Community 10 - "Media Session Playback"
Cohesion: 0.12
Nodes (21): clean_app_name(), CONTROLLER, cycle_media_session(), decode_thumbnail_bytes(), ensure_worker(), execute_session_cmd(), get_controller(), get_current_media_track() (+13 more)

### Community 11 - "System Monitor Metrics"
Cohesion: 0.09
Nodes (10): filetime_to_u64(), get_sysmon_state(), get_system_metrics(), query_dxgi_vram(), query_gpu_percent(), read_system_times_raw(), resolve_vram_adapter(), SYSMON_STATE (+2 more)

### Community 12 - "Registry & Autostart"
Cohesion: 0.09
Nodes (13): check(), disable(), enable(), LEGACY_VALUE_NAME, RUN_KEY, VALUE_NAME, clean_font_name(), cycle_font_family() (+5 more)

### Community 13 - "Cache & Serialization"
Cohesion: 0.13
Nodes (11): AppDragResolution, CONFIG_VERSION, ID_COUNTER, default_line_type(), default_note_color(), default_note_format_mode(), parse_line_format(), StickyChecklistItem (+3 more)

### Community 14 - "WidgetType"
Cohesion: 0.13
Nodes (22): clamp_widget_position(), clamp_widget_size(), clamp_widget_span(), compute_grid_left(), grid_cell_to_pixel_rect(), grid_span_to_pixel_size(), pixel_pos_to_grid_cell(), pixel_size_to_grid_span() (+14 more)

### Community 15 - "Add-App Dialog UI"
Cohesion: 0.21
Nodes (16): copy_text_to_clipboard(), EditHistoryState, filter_edit_subclass_proc(), handle_add_selected(), handle_browse_file(), icon_data_to_hicon_20(), insert_listview_row(), layout_picker_controls() (+8 more)

### Community 16 - "inspect_uninstall_subkey"
Cohesion: 0.15
Nodes (18): is_noise(), resolve_executable_display_name(), resolve_installed_display_name(), resolve_packaged_display_name(), resolve_shortcut_display_name(), strip_file_extensions_and_shortcut_suffix(), collect_start_menu_shortcuts(), discover_applications_progressive() (+10 more)

### Community 17 - "Desktop WorkerW Host"
Cohesion: 0.17
Nodes (14): attach(), class_name(), desktop_host(), ensure_geometry(), find_workerw(), has_defview(), insert_after(), reposition() (+6 more)

### Community 18 - "UI Model Cache"
Cohesion: 0.18
Nodes (6): GroupRecord, load_icon_image_from_disk(), refresh_group_modal(), UiModelCache, workspace_layout_fingerprint(), widget_image_cache_key()

### Community 19 - "Icon Bitmap Processing"
Cohesion: 0.18
Nodes (17): extract_icon(), extract_icon_from_path(), extract_icon_from_path_sized(), extract_icon_sized(), hbitmap_to_rgba(), IconData, is_full_bleed(), trim_to_content() (+9 more)

### Community 20 - "cache.rs"
Cohesion: 0.16
Nodes (14): add_from_path(), AppPayload, refresh_worker(), cache_dir(), CACHE_VERSION, data_dir(), icon_file_name(), Index (+6 more)

### Community 21 - "DiscoveredApp"
Cohesion: 0.17
Nodes (10): clear_discovery_cache(), DiscoveredApp, discovery_cache(), DISCOVERY_CACHE, DiscoverySource, InstalledRegistry, PackagedApp, StartMenuCommon (+2 more)

### Community 22 - "run"
Cohesion: 0.39
Nodes (6): current_screen_and_columns(), MenuGuard, refresh_dock_model(), refresh_grid_model(), refresh_widgets_model(), release_stale_pointer()

### Community 23 - "ApplicationDeduplicator"
Cohesion: 0.47
Nodes (3): ApplicationDeduplicator, compute_identity_key(), normalize_path_key()

### Community 24 - "AI/Music Widget Config"
Cohesion: 0.12
Nodes (12): resolve_widget_resize(), AiMonitorWidgetConfig, compute_app_grid_positions(), default_sysmon_refresh(), find_initial_widget_grid_position(), find_initial_widget_position(), MusicWidgetConfig, resolve_widget_grid_placement() (+4 more)

### Community 26 - "Unified Grid Solver"
Cohesion: 0.31
Nodes (10): normalize_grid_order(), WorkspaceRecord, advance_reading_pos(), detect_packed_widgets(), find_first_free_rect(), insert_widget_into_grid_order(), mark_rect_occupied(), rect_overlaps_occupied() (+2 more)

### Community 27 - ".get_or_update_workspace_widgets_model"
Cohesion: 0.38
Nodes (3): reuse_widget_nested_models(), sync_vec_model(), workspace_widgets_structure_fingerprint()

### Community 28 - "Text Alignment Icons"
Cohesion: 0.22
Nodes (6): Align Center Icon (centered text lines, white stroke), Text Alignment Control (center), Align Left Icon (left-aligned text lines, white stroke 24x24), Text Alignment Control (left), Align Right Icon (right-justified text lines, white stroke, 24x24), Text Alignment Control (right)

### Community 29 - "run"
Cohesion: 0.14
Nodes (19): MenuEntry, Item, Separator, Submenu, desktop_obscured(), enable_dpi_awareness(), on_file_drop(), app_action_entries() (+11 more)

### Community 30 - "show_custom_menu"
Cohesion: 0.27
Nodes (6): cursor_or(), cursor_pos(), handle_menu_message(), shell_verb(), show_custom_menu(), show_desktop_context_menu()

### Community 31 - "Focus Protocol Handler"
Cohesion: 0.48
Nodes (6): activate(), console_window_of(), focus_process_chain(), is_user_window(), window_title(), windows_of()

### Community 32 - "DockPosition"
Cohesion: 0.29
Nodes (6): DockPosition, Bottom, Left, Right, Top, DOCK_POSITIONS

### Community 33 - "log.rs"
Cohesion: 0.31
Nodes (3): LOG, log!, write()

### Community 34 - "prepend_entries"
Cohesion: 0.60
Nodes (4): register_focus_protocol(), build_popup(), prepend_entries(), wide()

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
Cohesion: 0.24
Nodes (6): ClockWidgetConfig, format_clock_and_date(), format_system_time(), FormattedClock, test_clock_and_date_widget_formats_and_accuracy(), test_refinement_20_clock_weekday_and_responsive_formatting()

### Community 43 - "AI Widget Icons"
Cohesion: 0.67
Nodes (3): Bot Icon (AI monitor), Sparkles Icon (AI), Terminal Icon

### Community 44 - "Orbit App Logo"
Cohesion: 1.00
Nodes (3): Orbit App Logo, Connected Ring Nodes Motif, Diagonal Orbit Arcs Motif

### Community 63 - "show_file_context_menu"
Cohesion: 0.40
Nodes (4): normalize_file_path(), open_file_location(), set_active_menu(), show_file_context_menu()

### Community 65 - ".init"
Cohesion: 0.20
Nodes (8): ComGuard, launch(), launch_blocking(), launch_record(), launch_record_blocking(), pick_application_file(), resolve_shortcut(), ShortcutInfo

### Community 66 - "display_name"
Cohesion: 0.50
Nodes (3): display_name(), enumerate(), pick_image_files()

## Knowledge Gaps
- **58 isolated node(s):** `orbit`, `Bottom`, `Left`, `Right`, `Top` (+53 more)
  These have ≤1 connection - possible missing edges or undocumented components. (Counts symbols only; 536 node(s) total have ≤1 connection when file, concept and rationale nodes are included.)
- **31 thin communities (<3 nodes) omitted from report** — run `graphify query` to explore isolated nodes.

## Suggested Questions
_Questions this graph is uniquely positioned to answer:_

- **Why does `LauncherConfig` connect `Config & App Records` to `Single-Instance & Pixel Buffers`, `Cache & Serialization`, `UI Model Cache`, `run`, `AI/Music Widget Config`, `Unified Grid Solver`, `run`?**
  _High betweenness centrality (0.113) - this node is a cross-community bridge._
- **Are the 9 inferred relationships involving `run()` (e.g. with `.drop()` and `compute_grid_columns()`) actually correct?**
  _`run()` has 9 INFERRED edges - model-reasoned connections that need verification._
- **What connects `orbit`, `Bottom`, `Left` to the rest of the system?**
  _58 weakly-connected nodes found - possible documentation gaps or missing edges._
- **Should `Win32 Dialog Controls` be split into smaller, more focused modules?**
  _Cohesion score 0.011111111111111112 - nodes in this community are weakly interconnected._
- **Why does `AppRecord` connect `Config & App Records` to `Win32 Dialog Controls`, `.init`, `Single-Instance & Pixel Buffers`, `Shell Icon Extraction COM`, `Cache & Serialization`, `Add-App Dialog UI`, `inspect_uninstall_subkey`, `cache.rs`, `Unified Grid Solver`, `run`?**
  _High betweenness centrality (0.073) - this node is a cross-community bridge._
- **Should `Config & App Records` be split into smaller, more focused modules?**
  _Cohesion score 0.058221872541306056 - nodes in this community are weakly interconnected._
- **Why does `log!` connect `log.rs` to `Win32 Dialog Controls`, `AI Agent Monitor`, `Window Chrome & DWM`, `COM File Dialog & GDI`, `Shell Icon Extraction COM`, `Cache & Serialization`, `cache.rs`?**
  _High betweenness centrality (0.052) - this node is a cross-community bridge._