// Tests for Application Management, Grouping, Workspaces, Persistence, and Icon Extraction

struct ConfigBackupGuard {
    path: Option<std::path::PathBuf>,
    original_bytes: Option<Vec<u8>>,
}

impl ConfigBackupGuard {
    fn new() -> Self {
        let path = grid_launcher::config::config_path();
        let original_bytes = path.as_ref().and_then(|p| std::fs::read(p).ok());
        Self { path, original_bytes }
    }
}

impl Drop for ConfigBackupGuard {
    fn drop(&mut self) {
        if let Some(ref path) = self.path {
            if let Some(ref bytes) = self.original_bytes {
                let _ = std::fs::write(path, bytes);
            }
        }
    }
}

#[test]
fn test_config_crud() {
    let _guard = ConfigBackupGuard::new();
    let mut cfg = grid_launcher::config::LauncherConfig {
        version: 2,
        apps: Vec::new(),
        groups: Vec::new(),
        order: Vec::new(),
        ..Default::default()
    };

    // 1. Add app
    let app1 = grid_launcher::config::AppRecord {
        id: "app-test1".to_string(),
        name: "Test App 1".to_string(),
        target: "C:\\Windows\\notepad.exe".to_string(),
        arguments: String::new(),
        working_dir: String::new(),
        icon_file: None,
        full_bleed: false,
        group_id: None,
    };
    assert!(cfg.add_app(app1));
    assert_eq!(cfg.apps.len(), 1);
    assert_eq!(cfg.order.len(), 1);

    // Prevent duplicate
    let app1_dup = grid_launcher::config::AppRecord {
        id: "app-test1-other".to_string(),
        name: "Test App Duplicate".to_string(),
        target: "C:\\Windows\\notepad.exe".to_string(),
        arguments: String::new(),
        working_dir: String::new(),
        icon_file: None,
        full_bleed: false,
        group_id: None,
    };
    assert!(!cfg.add_app(app1_dup)); // rejected duplicate target
    assert_eq!(cfg.apps.len(), 1);

    // 2. Create group
    let gid = cfg.create_group("Productivity");
    assert_eq!(cfg.groups.len(), 1);
    assert_eq!(cfg.groups[0].name, "Productivity");
    assert!(cfg.order.contains(&format!("group:{gid}")));

    // 3. Move app into group
    assert!(cfg.move_app_to_group("app-test1", Some(gid.clone())));
    assert_eq!(cfg.apps[0].group_id.as_deref(), Some(gid.as_str()));
    // In order, only top-level items exist
    assert!(!cfg.order.contains(&"app:app-test1".to_string()));
    assert!(cfg.order.contains(&format!("group:{gid}")));

    // 4. Rename group
    assert!(cfg.rename_group(&gid, "Office & Tools"));
    assert_eq!(cfg.groups[0].name, "Office & Tools");

    // 4b. Reject empty or whitespace rename (preserves existing name)
    assert!(!cfg.rename_group(&gid, ""));
    assert!(!cfg.rename_group(&gid, "   "));
    assert_eq!(cfg.groups[0].name, "Office & Tools");

    // 5. Delete group -> ensure apps inside are NOT deleted, but returned to main screen!
    assert!(cfg.delete_group(&gid));
    assert_eq!(cfg.groups.len(), 0);
    assert_eq!(cfg.apps.len(), 1);
    assert!(cfg.apps[0].group_id.is_none());
    assert!(cfg.order.contains(&"app:app-test1".to_string()));

    // 6. Remove app -> ensure launcher metadata is removed, but file remains
    assert!(cfg.remove_app("app-test1"));
    assert_eq!(cfg.apps.len(), 0);
    assert_eq!(cfg.order.len(), 0);
}

#[test]
fn test_reorder_and_group_apps() {
    let _guard = ConfigBackupGuard::new();
    let mut cfg = grid_launcher::config::LauncherConfig {
        version: 2,
        apps: Vec::new(),
        groups: Vec::new(),
        order: Vec::new(),
        ..Default::default()
    };

    let app_a = grid_launcher::config::AppRecord {
        id: "app-a".to_string(),
        name: "App A".to_string(),
        target: "C:\\Windows\\notepad.exe".to_string(),
        arguments: String::new(),
        working_dir: String::new(),
        icon_file: None,
        full_bleed: false,
        group_id: None,
    };
    let app_b = grid_launcher::config::AppRecord {
        id: "app-b".to_string(),
        name: "App B".to_string(),
        target: "C:\\Windows\\explorer.exe".to_string(),
        arguments: String::new(),
        working_dir: String::new(),
        icon_file: None,
        full_bleed: false,
        group_id: None,
    };
    let app_c = grid_launcher::config::AppRecord {
        id: "app-c".to_string(),
        name: "App C".to_string(),
        target: "C:\\Windows\\regedit.exe".to_string(),
        arguments: String::new(),
        working_dir: String::new(),
        icon_file: None,
        full_bleed: false,
        group_id: None,
    };

    cfg.add_app(app_a);
    cfg.add_app(app_b);
    cfg.add_app(app_c);
    assert_eq!(cfg.order, vec!["app:app-a", "app:app-b", "app:app-c"]);

    // Test reorder: move app-a (index 0) to index 2
    assert!(cfg.reorder_items(0, 2));
    assert_eq!(cfg.order, vec!["app:app-b", "app:app-c", "app:app-a"]);

    // Test drag-to-group: drag app-c onto app-b to form a new group
    let new_gid = cfg.group_two_apps("app-c", "app-b").expect("grouping failed");
    assert_eq!(cfg.groups.len(), 1);
    assert_eq!(cfg.groups[0].id, new_gid);
    assert_eq!(cfg.apps.iter().find(|a| a.id == "app-b").unwrap().group_id.as_deref(), Some(new_gid.as_str()));
    assert_eq!(cfg.apps.iter().find(|a| a.id == "app-c").unwrap().group_id.as_deref(), Some(new_gid.as_str()));
    assert_eq!(cfg.order, vec![format!("group:{new_gid}"), "app:app-a".to_string()]);

    // Test drag extraction from group to home screen at index 1
    assert!(cfg.extract_app_from_group_to_index("app-c", 1));
    assert!(cfg.apps.iter().find(|a| a.id == "app-c").unwrap().group_id.is_none());
    assert_eq!(cfg.order, vec![format!("group:{new_gid}"), "app:app-c".to_string(), "app:app-a".to_string()]);

    // Test reorder apps within group (add another app to group first)
    assert!(cfg.move_app_to_group("app-a", Some(new_gid.clone())));
    let group_apps_before: Vec<_> = cfg.apps.iter().filter(|a| a.group_id.as_deref() == Some(&new_gid)).map(|a| a.id.as_str()).collect();
    assert_eq!(group_apps_before, vec!["app-a", "app-b"]);
    assert!(cfg.reorder_apps_in_group(&new_gid, 0, 1));
    let group_apps_after: Vec<_> = cfg.apps.iter().filter(|a| a.group_id.as_deref() == Some(&new_gid)).map(|a| a.id.as_str()).collect();
    assert_eq!(group_apps_after, vec!["app-b", "app-a"]);
}

#[test]
fn test_workspaces_management_and_persistence() {
    let _guard = ConfigBackupGuard::new();

    // 1. Start with a legacy v2 config and test migration to v3 Workspaces
    let legacy_json = r#"{
        "version": 2,
        "apps": [
            {
                "id": "app-1",
                "name": "Notepad",
                "target": "C:\\Windows\\notepad.exe",
                "arguments": "",
                "working_dir": "",
                "icon_file": null,
                "full_bleed": false,
                "group_id": null
            },
            {
                "id": "app-2",
                "name": "Regedit",
                "target": "C:\\Windows\\regedit.exe",
                "arguments": "",
                "working_dir": "",
                "icon_file": null,
                "full_bleed": false,
                "group_id": null
            }
        ],
        "groups": [],
        "order": ["app:app-1", "app:app-2"]
    }"#;

    let mut cfg: grid_launcher::config::LauncherConfig =
        serde_json::from_str(legacy_json).expect("legacy v2 json should deserialize");
    cfg.post_deserialize();

    assert_eq!(cfg.version, 4);
    assert_eq!(cfg.workspaces.len(), 1);
    assert_eq!(cfg.workspaces[0].name, "Home");
    assert_eq!(cfg.active_workspace_index(), 0);
    assert_eq!(cfg.apps.len(), 2);

    let ws1_id = cfg.active_workspace_id.clone();

    // 2. Create a second workspace -> immediately becomes active and starts empty
    let ws2_id = cfg.create_workspace(None);
    assert_ne!(ws1_id, ws2_id);
    assert_eq!(cfg.workspaces.len(), 2);
    assert_eq!(cfg.active_workspace_id, ws2_id);
    assert_eq!(cfg.active_workspace_index(), 1);
    assert_eq!(cfg.workspaces[1].name, "Workspace 2");
    assert!(cfg.apps.is_empty());
    assert!(cfg.order.is_empty());

    // 3. Add an app to Workspace 2 and verify Workspace 1 is completely unaffected
    let app3 = grid_launcher::config::AppRecord {
        id: "app-3".to_string(),
        name: "Explorer".to_string(),
        target: "C:\\Windows\\explorer.exe".to_string(),
        arguments: String::new(),
        working_dir: String::new(),
        icon_file: None,
        full_bleed: false,
        group_id: None,
    };
    assert!(cfg.add_app(app3));
    assert_eq!(cfg.apps.len(), 1);
    assert_eq!(cfg.workspaces[0].apps.len(), 2);
    assert_eq!(cfg.workspaces[1].apps.len(), 1);

    // 4. Rename Workspace 2 and reject empty/whitespace names
    assert!(cfg.rename_workspace(&ws2_id, "Development"));
    assert_eq!(cfg.workspaces[1].name, "Development");
    assert!(!cfg.rename_workspace(&ws2_id, ""));
    assert!(!cfg.rename_workspace(&ws2_id, "    "));
    assert_eq!(cfg.workspaces[1].name, "Development");

    // 5. Switch back to Workspace 1 and move app-2 from Workspace 1 to Workspace 2 at slot 0
    assert!(cfg.switch_workspace_by_index(0));
    assert_eq!(cfg.active_workspace_id, ws1_id);
    assert_eq!(cfg.apps.len(), 2);

    assert!(cfg.move_app_to_workspace("app-2", 1, 0));
    // Active workspace automatically becomes destination Workspace 2
    assert_eq!(cfg.active_workspace_id, ws2_id);
    assert_eq!(cfg.workspaces[0].apps.len(), 1);
    assert_eq!(cfg.workspaces[1].apps.len(), 2);
    assert_eq!(cfg.order, vec!["app:app-2", "app:app-3"]);

    // 6. Create a third workspace, then test persistence round-trip
    let ws3_id = cfg.create_workspace(Some("Gaming"));
    assert_eq!(cfg.workspaces.len(), 3);
    assert_eq!(cfg.active_workspace_id, ws3_id);

    let serialized = serde_json::to_string(&cfg).expect("serialize v3 config");
    let mut restored: grid_launcher::config::LauncherConfig =
        serde_json::from_str(&serialized).expect("deserialize v3 config");
    restored.post_deserialize();

    assert_eq!(restored.workspaces.len(), 3);
    assert_eq!(restored.active_workspace_id, ws3_id);
    assert_eq!(restored.workspaces[0].name, "Home");
    assert_eq!(restored.workspaces[1].name, "Development");
    assert_eq!(restored.workspaces[2].name, "Gaming");
    assert_eq!(restored.workspaces[1].order, vec!["app:app-2", "app:app-3"]);

    // 7. Delete active workspace (ws3) -> switches automatically to available workspace
    assert!(restored.delete_workspace(&ws3_id));
    assert_eq!(restored.workspaces.len(), 2);
    assert_eq!(restored.active_workspace_id, ws2_id);

    // 8. Delete inactive workspace (ws1) -> leaves ws2 as the sole workspace
    assert!(restored.delete_workspace(&ws1_id));
    assert_eq!(restored.workspaces.len(), 1);
    assert_eq!(restored.active_workspace_id, ws2_id);

    // 9. Prevent deleting the last remaining workspace (always maintain >= 1 workspace)
    assert!(!restored.delete_workspace(&ws2_id));
    assert_eq!(restored.workspaces.len(), 1);
}

#[test]
fn test_add_from_path() {
    let _guard = ConfigBackupGuard::new();
    let notepad = std::path::Path::new("C:\\Windows\\notepad.exe");
    if notepad.exists() {
        let rec = grid_launcher::apps::add_from_path(notepad, None).expect("failed to add notepad.exe");
        assert_eq!(rec.name.to_lowercase(), "notepad");
        assert!(rec.icon_file.is_some());
    }

    let lnk = std::path::Path::new("C:\\ProgramData\\Microsoft\\Windows\\Start Menu\\Programs\\Adobe Photoshop CC 2019.lnk");
    if lnk.exists() {
        let rec = grid_launcher::apps::add_from_path(lnk, None).expect("failed to add .lnk shortcut");
        assert!(rec.name.contains("Photoshop"));
        assert!(rec.icon_file.is_some());
        assert!(rec.full_bleed); // Photoshop is full bleed
    }
}

#[test]
fn test_native_context_menus() {
    let _guard = ConfigBackupGuard::new();
    let desktop = unsafe { windows::Win32::UI::Shell::SHGetDesktopFolder() };
    assert!(desktop.is_ok(), "SHGetDesktopFolder should succeed");
    let desktop_folder = desktop.unwrap();

    let cm: windows::core::Result<windows::Win32::UI::Shell::IContextMenu> =
        unsafe { desktop_folder.CreateViewObject(windows::Win32::Foundation::HWND(std::ptr::null_mut())) };
    assert!(cm.is_ok(), "CreateViewObject for IContextMenu should succeed on desktop folder");

    // Test path normalization
    let p1 = std::path::Path::new(r"\\?\C:\Windows\notepad.exe");
    let norm1 = grid_launcher::context_menu::normalize_file_path(p1);
    assert_eq!(norm1.to_str().unwrap(), r"C:\Windows\notepad.exe");

    let p2 = std::path::Path::new("\"C:/Windows/notepad.exe\"");
    let norm2 = grid_launcher::context_menu::normalize_file_path(p2);
    assert_eq!(norm2.to_str().unwrap(), r"C:\Windows\notepad.exe");

    let targets = [
        "C:\\Windows\\notepad.exe",
        "C:\\Windows\\regedit.exe",
        "C:\\Users\\Juki\\OneDrive\\Desktop\\Antigravity.lnk",
    ];

    for target in targets {
        let path = std::path::Path::new(target);
        if !path.exists() {
            continue;
        }

        let normalized = grid_launcher::context_menu::normalize_file_path(path);
        let mut wide: Vec<u16> = normalized.to_string_lossy().encode_utf16().collect();
        wide.push(0);

        unsafe {
            let mut pidl = std::ptr::null_mut();
            let parse_res = windows::Win32::UI::Shell::SHParseDisplayName(
                windows::core::PCWSTR(wide.as_ptr()),
                None,
                &mut pidl,
                0,
                None,
            );
            assert!(parse_res.is_ok(), "SHParseDisplayName for {target} should succeed: {parse_res:?}");

            let mut child_pidl = std::ptr::null_mut();
            let parent_res: windows::core::Result<windows::Win32::UI::Shell::IShellFolder> =
                windows::Win32::UI::Shell::SHBindToParent(pidl, Some(&mut child_pidl));
            assert!(parent_res.is_ok(), "SHBindToParent for {target} should succeed");
            let parent_folder = parent_res.unwrap();

            let child_slice = [child_pidl as *const _];
            let file_cm: windows::core::Result<windows::Win32::UI::Shell::IContextMenu> =
                parent_folder.GetUIObjectOf(
                    windows::Win32::Foundation::HWND(std::ptr::null_mut()),
                    &child_slice,
                    None,
                );
            assert!(file_cm.is_ok(), "GetUIObjectOf for {target} should succeed");
            let context_menu = file_cm.unwrap();

            let hmenu = windows::Win32::UI::WindowsAndMessaging::CreatePopupMenu().unwrap();
            let query_res = context_menu.QueryContextMenu(
                hmenu,
                0,
                1,
                0x7FFF,
                windows::Win32::UI::Shell::CMF_NORMAL,
            );
            assert!(query_res.is_ok(), "QueryContextMenu for {target} should succeed");

            let item_count = windows::Win32::UI::WindowsAndMessaging::GetMenuItemCount(Some(hmenu));
            assert!(item_count > 0, "Context menu for {target} should have at least 1 item");

            let _ = windows::Win32::UI::WindowsAndMessaging::DestroyMenu(hmenu);
            windows::Win32::System::Com::CoTaskMemFree(Some(pidl as *const _));
        }
    }
}

#[test]
fn test_clean_application_titles_never_use_comments() {
    let _guard = ConfigBackupGuard::new();

    // 1. Shortcut filenames without .lnk extension
    assert_eq!(
        grid_launcher::apps::resolve_shortcut_display_name(std::path::Path::new(
            r"C:\ProgramData\Microsoft\Windows\Start Menu\Programs\Visual Studio Code.lnk"
        )),
        "Visual Studio Code"
    );
    assert_eq!(
        grid_launcher::apps::resolve_shortcut_display_name(std::path::Path::new(
            r"C:\Users\User\Desktop\Google Chrome - Shortcut.lnk"
        )),
        "Google Chrome"
    );

    // 2. Executable fallback names without .exe extension
    assert_eq!(
        grid_launcher::apps::resolve_executable_display_name(std::path::Path::new(
            r"C:\Program Files\Steam\steam.exe"
        )),
        "steam"
    );

    // 3. Installed application metadata name resolution (strips architecture/version clutter, keeps real numbers)
    assert_eq!(
        grid_launcher::apps::resolve_installed_display_name("7-Zip 24.08 (x64)"),
        "7-Zip"
    );
    assert_eq!(
        grid_launcher::apps::resolve_installed_display_name("Mozilla Firefox (x64 en-US)"),
        "Mozilla Firefox"
    );
    assert_eq!(
        grid_launcher::apps::resolve_installed_display_name("OBS Studio (64-bit)"),
        "OBS Studio"
    );
    assert_eq!(
        grid_launcher::apps::resolve_installed_display_name("Counter-Strike 2"),
        "Counter-Strike 2"
    );
    assert_eq!(
        grid_launcher::apps::resolve_installed_display_name(
            "Visual Studio Code - Code Editing. Redefined."
        ),
        "Visual Studio Code"
    );

    // 4. Packaged application display names
    assert_eq!(
        grid_launcher::apps::resolve_packaged_display_name("Windows Terminal"),
        "Windows Terminal"
    );

    // 5. Create a real temporary .lnk file with a long shortcut comment (Description)
    // and verify add_from_path uses the .lnk filename ("My Clean Launcher App") and NEVER the comment!
    let notepad = std::path::Path::new(r"C:\Windows\notepad.exe");
    if notepad.exists() {
        let temp_lnk = std::env::temp_dir().join("My Clean Launcher App.lnk");
        unsafe {
            let _ = windows::Win32::System::Com::CoInitializeEx(
                None,
                windows::Win32::System::Com::COINIT_APARTMENTTHREADED,
            );
            if let Ok(link) = windows::Win32::System::Com::CoCreateInstance::<
                _,
                windows::Win32::UI::Shell::IShellLinkW,
            >(
                &windows::Win32::UI::Shell::ShellLink,
                None,
                windows::Win32::System::Com::CLSCTX_INPROC_SERVER,
            ) {
                let _ = link.SetPath(windows::core::w!(r"C:\Windows\notepad.exe"));
                let _ = link.SetArguments(windows::core::w!("--profile test"));
                let _ = link.SetWorkingDirectory(windows::core::w!(r"C:\Windows"));
                let _ = link.SetDescription(windows::core::w!(
                    "Verbose Shortcut Comment Metadata That Should Never Be Used As Title"
                ));
                if let Ok(persist) =
                    windows::core::Interface::cast::<windows::Win32::System::Com::IPersistFile>(&link)
                {
                    let wide: Vec<u16> = temp_lnk
                        .to_string_lossy()
                        .encode_utf16()
                        .chain(std::iter::once(0))
                        .collect();
                    let _ = persist.Save(windows::core::PCWSTR(wide.as_ptr()), true);
                }
            }
        }

        if temp_lnk.exists() {
            let rec = grid_launcher::apps::add_from_path(&temp_lnk, None)
                .expect("add_from_path on .lnk with comment should succeed");
            assert_eq!(rec.name, "My Clean Launcher App");
            assert_ne!(
                rec.name,
                "Verbose Shortcut Comment Metadata That Should Never Be Used As Title"
            );
            assert_eq!(rec.arguments, "--profile test");
            assert_eq!(rec.working_dir, r"C:\Windows");
            let _ = std::fs::remove_file(&temp_lnk);
        }
    }
}

#[test]
fn test_progressive_application_discovery_and_deduplication() {
    let _guard = ConfigBackupGuard::new();

    // 1. Test cross-source deduplication & argument preservation
    let mut dedup = grid_launcher::discovery::ApplicationDeduplicator::new();
    let chrome_exe = std::path::Path::new(r"C:\Program Files\Google\Chrome\Application\chrome.exe");

    // First shortcut (no args) -> accepted
    let id1 = dedup.register(
        "Google Chrome",
        r"C:\ProgramData\Microsoft\Windows\Start Menu\Programs\Google Chrome.lnk",
        Some(chrome_exe),
        "",
        false,
    );
    assert!(id1.is_some());

    // Duplicate shortcut pointing to same exe with same empty args -> deduplicated!
    let id_dup = dedup.register(
        "Google Chrome",
        r"C:\Users\User\AppData\Roaming\Microsoft\Windows\Start Menu\Programs\Google Chrome.lnk",
        Some(chrome_exe),
        "",
        false,
    );
    assert!(id_dup.is_none());

    // Registry entry pointing to same exe -> deduplicated!
    let id_reg = dedup.register(
        "Google Chrome",
        r"C:\Program Files\Google\Chrome\Application\chrome.exe",
        Some(chrome_exe),
        "",
        true,
    );
    assert!(id_reg.is_none());

    // Distinct shortcut pointing to same exe with DIFFERENT launch arguments -> preserved!
    let id_incognito = dedup.register(
        "Google Chrome (Incognito)",
        r"C:\Users\User\AppData\Roaming\Microsoft\Windows\Start Menu\Programs\Chrome Incognito.lnk",
        Some(chrome_exe),
        "--incognito",
        false,
    );
    assert!(id_incognito.is_some());
    assert_ne!(id1, id_incognito);

    // 2. Test progressive discovery & safe cancellation after receiving first batch of apps
    let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let cancel_clone = cancel.clone();
    let mut discovered_list = Vec::new();

    grid_launcher::discovery::discover_applications_progressive(cancel_clone, |app| {
        assert!(!app.name.trim().is_empty());
        assert!(!app.name.to_lowercase().ends_with(".lnk"));
        assert!(!app.name.to_lowercase().ends_with(".exe"));
        discovered_list.push(app);
        if discovered_list.len() >= 5 {
            // Cancel early to verify responsive cancellation
            cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        }
    });

    assert!(
        !discovered_list.is_empty(),
        "Progressive discovery should find at least 1 application before cancellation"
    );
    assert!(
        discovered_list.len() <= 6,
        "Cancellation should stop discovery promptly (got {})",
        discovered_list.len()
    );

    // 3. Convert discovered application to AppRecord and verify duplicate prevention in workspace
    let first = &discovered_list[0];
    let record = grid_launcher::discovery::discovered_app_to_record(first, None)
        .expect("discovered_app_to_record should succeed");
    assert_eq!(record.name, first.name);
    assert_eq!(record.target, first.target);
    assert!(record.icon_file.is_some());

    let mut cfg = grid_launcher::config::LauncherConfig::default();
    cfg.post_deserialize();
    assert!(cfg.add_app(record.clone()));
    // Adding the exact same application again to the same workspace must be rejected
    assert!(!cfg.add_app(record));

    // 4. Verify native Windows Shell `Installed Applications` directory and `IFileOpenDialog` integration
    let shell_dir = grid_launcher::discovery::installed_applications_shell_dir()
        .expect("installed_applications_shell_dir should succeed");
    assert!(shell_dir.exists() && shell_dir.is_dir());

    unsafe {
        let _ = windows::Win32::System::Com::CoInitializeEx(
            None,
            windows::Win32::System::Com::COINIT_APARTMENTTHREADED,
        );
        let dialog: windows::Win32::UI::Shell::IFileOpenDialog =
            windows::Win32::System::Com::CoCreateInstance(
                &windows::Win32::UI::Shell::FileOpenDialog,
                None,
                windows::Win32::System::Com::CLSCTX_INPROC_SERVER,
            )
            .expect("IFileOpenDialog should instantiate");

        let wide: Vec<u16> = shell_dir
            .to_string_lossy()
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let folder_item: windows::Win32::UI::Shell::IShellItem =
            windows::Win32::UI::Shell::SHCreateItemFromParsingName(
                windows::core::PCWSTR(wide.as_ptr()),
                None,
            )
            .expect("SHCreateItemFromParsingName on Installed Applications folder should succeed");

        assert!(dialog.AddPlace(&folder_item, windows::Win32::UI::Shell::FDAP_TOP).is_ok());
        assert!(dialog.SetFolder(&folder_item).is_ok());
    }
}

#[test]
fn test_widget_system_foundation_and_persistence() {
    use grid_launcher::config::LauncherConfig;
    use grid_launcher::widgets::{
        WIDGET_REGISTRY, WidgetType, cells_overlap, compute_app_grid_positions,
        compute_grid_columns, grid_span_to_pixel_size,
    };

    // Verify widget registry catalog contains all 4 required MVP widgets
    assert_eq!(WIDGET_REGISTRY.len(), 4);

    let mut cfg = LauncherConfig::default();
    cfg.post_deserialize();

    let cols = compute_grid_columns(1920);

    // 1. Add all four widget types
    let clock_id = cfg.add_widget(WidgetType::Clock, 1920, 1080);
    let sticky_id = cfg.add_widget(WidgetType::StickyNotes, 1920, 1080);
    let todo_id = cfg.add_widget(WidgetType::TodoList, 1920, 1080);
    let image_id = cfg.add_widget(WidgetType::Image, 1920, 1080);

    // 2. Add multiple instances of the same widget type
    let second_sticky_id = cfg.add_widget(WidgetType::StickyNotes, 1920, 1080);
    assert_ne!(sticky_id, second_sticky_id);
    assert_eq!(cfg.widgets.len(), 5);

    // Verify all initial positions occupy valid grid cells and never overlap each other or app icons
    let app_positions = compute_app_grid_positions(cfg.order.len(), &cfg.widgets, cols);
    let widgets = &cfg.widgets;
    for i in 0..widgets.len() {
        let a = &widgets[i];
        assert!(a.grid_col >= 0 && a.grid_col + a.col_span <= cols);
        assert!(a.grid_row >= 0);
        assert_eq!(
            (a.width, a.height),
            grid_span_to_pixel_size(a.col_span, a.row_span)
        );
        for &(app_col, app_row) in &app_positions {
            assert!(
                !cells_overlap(a.grid_col, a.grid_row, a.col_span, a.row_span, app_col, app_row, 1, 1),
                "Widget {} must not overlap app cell ({}, {})",
                a.id,
                app_col,
                app_row
            );
        }
        for j in (i + 1)..widgets.len() {
            let b = &widgets[j];
            assert!(
                !cells_overlap(
                    a.grid_col,
                    a.grid_row,
                    a.col_span,
                    a.row_span,
                    b.grid_col,
                    b.grid_row,
                    b.col_span,
                    b.row_span
                ),
                "Widgets {} and {} must not overlap on the unified grid",
                a.id,
                b.id
            );
        }
    }

    // 3. Move widget with unified grid cell snapping & overlap prevention
    assert!(cfg.move_widget_grid(&clock_id, 1, 1, cols, 1920));
    let clock_w = cfg.widgets.iter().find(|w| w.id == clock_id).unwrap();
    let target_col = clock_w.grid_col;
    let target_row = clock_w.grid_row;

    // Attempt to move sticky widget onto the exact same grid cell as clock_w -> solver must prevent overlap
    assert!(cfg.move_widget_grid(&sticky_id, target_col, target_row, cols, 1920));
    let clock_w = cfg.widgets.iter().find(|w| w.id == clock_id).unwrap();
    let sticky_w = cfg.widgets.iter().find(|w| w.id == sticky_id).unwrap();
    assert!(
        !cells_overlap(
            clock_w.grid_col,
            clock_w.grid_row,
            clock_w.col_span,
            clock_w.row_span,
            sticky_w.grid_col,
            sticky_w.grid_row,
            sticky_w.col_span,
            sticky_w.row_span
        ),
        "Moving a widget onto another widget must resolve without grid cell overlap"
    );

    // 4. Resize widget across multi-cell spans (1x1 min up to 4x3 max for Clock)
    assert!(cfg.resize_widget_grid(&clock_id, 1, 1, cols, 1920));
    let clock_w = cfg.widgets.iter().find(|w| w.id == clock_id).unwrap();
    assert_eq!((clock_w.col_span, clock_w.row_span), (1, 1));
    assert_eq!((clock_w.width, clock_w.height), grid_span_to_pixel_size(1, 1));

    assert!(cfg.resize_widget_grid(&clock_id, 99, 99, cols, 1920));
    let clock_w = cfg.widgets.iter().find(|w| w.id == clock_id).unwrap();
    assert_eq!((clock_w.col_span, clock_w.row_span), (4, 3));
    assert_eq!((clock_w.width, clock_w.height), grid_span_to_pixel_size(4, 3));

    // 5. Remove widget
    assert!(cfg.remove_widget(&second_sticky_id));
    assert_eq!(cfg.widgets.len(), 4);

    // 6. Persistence across serialize / deserialize (including grid_col, grid_row, col_span, row_span)
    let json = serde_json::to_string_pretty(&cfg).expect("should serialize");
    let mut restored: LauncherConfig = serde_json::from_str(&json).expect("should deserialize");
    restored.post_deserialize();
    assert_eq!(restored.widgets.len(), 4);
    assert!(restored.widgets.iter().any(|w| w.id == clock_id && w.col_span == 4 && w.row_span == 3));
    assert!(restored.widgets.iter().any(|w| w.id == sticky_id));
    assert!(restored.widgets.iter().any(|w| w.id == todo_id));
    assert!(restored.widgets.iter().any(|w| w.id == image_id));
}

#[test]
fn test_image_widget_modes_slideshow_and_safe_removal() {
    use grid_launcher::apps::IconData;
    use grid_launcher::config::LauncherConfig;
    use grid_launcher::widgets::{WidgetType, load_widget_image_data};

    // Create two temporary PNG files on disk to verify image loading and safe non-destructive removal
    let temp_dir = std::env::temp_dir().join("grid_launcher_widget_image_test");
    let _ = std::fs::create_dir_all(&temp_dir);
    let img_path_1 = temp_dir.join("sample_1.png");
    let img_path_2 = temp_dir.join("sample_2.png");

    let icon_data = IconData {
        width: 16,
        height: 16,
        rgba: vec![255u8; 16 * 16 * 4],
    };
    assert!(grid_launcher::cache::write_png(&img_path_1, &icon_data).is_ok());
    assert!(grid_launcher::cache::write_png(&img_path_2, &icon_data).is_ok());

    // Verify load_widget_image_data decodes the PNG cleanly
    let decoded = load_widget_image_data(&img_path_1).expect("should decode PNG");
    assert_eq!(decoded.width, 16);
    assert_eq!(decoded.height, 16);

    let mut cfg = LauncherConfig::default();
    cfg.post_deserialize();
    let img_widget_id = cfg.add_widget(WidgetType::Image, 1920, 1080);

    // 1. Set images (replace) and append images
    let p1 = img_path_1.to_string_lossy().to_string();
    let p2 = img_path_2.to_string_lossy().to_string();
    assert!(cfg.set_widget_images(&img_widget_id, vec![p1.clone()], false));
    assert!(cfg.set_widget_images(&img_widget_id, vec![p2.clone()], true));

    let w = cfg.widgets.iter().find(|w| w.id == img_widget_id).unwrap();
    assert_eq!(w.image_config.images.len(), 2);
    assert_eq!(w.image_config.active_index, 1);

    // 2. Switch display modes: cover -> contain -> stretch -> cover
    assert_eq!(w.image_config.display_mode, "cover");
    assert!(cfg.set_widget_image_display_mode(&img_widget_id, "contain"));
    assert_eq!(
        cfg.widgets
            .iter()
            .find(|w| w.id == img_widget_id)
            .unwrap()
            .image_config
            .display_mode,
        "contain"
    );
    assert!(cfg.set_widget_image_display_mode(&img_widget_id, "stretch"));
    assert_eq!(
        cfg.widgets
            .iter()
            .find(|w| w.id == img_widget_id)
            .unwrap()
            .image_config
            .display_mode,
        "stretch"
    );
    assert!(cfg.set_widget_image_display_mode(&img_widget_id, "cover"));
    assert_eq!(
        cfg.widgets
            .iter()
            .find(|w| w.id == img_widget_id)
            .unwrap()
            .image_config
            .display_mode,
        "cover"
    );

    // 3. Toggle slideshow and cycle interval (10 -> 30 -> 60 -> 5)
    assert!(cfg.toggle_widget_slideshow(&img_widget_id));
    assert!(
        cfg.widgets
            .iter()
            .find(|w| w.id == img_widget_id)
            .unwrap()
            .image_config
            .slideshow_enabled
    );
    assert_eq!(
        cfg.widgets
            .iter()
            .find(|w| w.id == img_widget_id)
            .unwrap()
            .image_config
            .slideshow_interval_secs,
        10
    );
    assert!(cfg.cycle_widget_slideshow_interval(&img_widget_id));
    assert_eq!(
        cfg.widgets
            .iter()
            .find(|w| w.id == img_widget_id)
            .unwrap()
            .image_config
            .slideshow_interval_secs,
        30
    );

    // 4. Manual Next / Prev step
    assert!(cfg.step_widget_image(&img_widget_id, 1));
    assert_eq!(
        cfg.widgets
            .iter()
            .find(|w| w.id == img_widget_id)
            .unwrap()
            .image_config
            .active_index,
        0
    );
    assert!(cfg.step_widget_image(&img_widget_id, -1));
    assert_eq!(
        cfg.widgets
            .iter()
            .find(|w| w.id == img_widget_id)
            .unwrap()
            .image_config
            .active_index,
        1
    );

    // 5. Handle missing image file gracefully
    let missing_path = temp_dir.join("does_not_exist_999.png");
    assert!(load_widget_image_data(&missing_path).is_none());

    // 6. Remove current image and remove widget -> original files on disk MUST STILL EXIST
    assert!(cfg.set_widget_images(&img_widget_id, vec![p1.clone(), p2.clone()], false));
    assert!(cfg.remove_widget_current_image(&img_widget_id));
    assert!(cfg.remove_widget(&img_widget_id));
    assert!(img_path_1.exists(), "Original user image file 1 must NEVER be deleted");
    assert!(img_path_2.exists(), "Original user image file 2 must NEVER be deleted");

    let _ = std::fs::remove_dir_all(&temp_dir);
}

#[test]
fn test_sticky_notes_widget_crud_formatting_and_persistence() {
    use grid_launcher::config::LauncherConfig;
    use grid_launcher::widgets::WidgetType;

    let mut cfg = LauncherConfig::default();
    cfg.post_deserialize();

    let w_id = cfg.add_widget(WidgetType::StickyNotes, 1920, 1080);

    // 1. Update default note title and content
    assert!(cfg.update_sticky_note_content(
        &w_id,
        "Sprint Goals",
        "Ship native desktop widgets MVP",
        true
    ));

    // 2. Create a second note tab inside the same widget
    let note2_id = cfg
        .add_sticky_note(&w_id)
        .expect("should create second note tab");
    let w = cfg.widgets.iter().find(|w| w.id == w_id).unwrap();
    assert_eq!(w.sticky_config.notes.len(), 2);
    assert_eq!(w.sticky_config.active_note_index, 1);
    assert_eq!(w.sticky_config.notes[1].id, note2_id);

    // 3. Change note color & formatting mode
    assert!(cfg.set_sticky_note_color(&w_id, "blue"));
    assert!(cfg.set_sticky_note_format_mode(&w_id, "checklist"));
    let w = cfg.widgets.iter().find(|w| w.id == w_id).unwrap();
    let active_note = &w.sticky_config.notes[w.sticky_config.active_note_index];
    assert_eq!(active_note.color, "blue");
    assert_eq!(active_note.format_mode, "checklist");

    // 4. Add, toggle, and delete checklist items
    assert!(cfg.add_sticky_checklist_item(&w_id, "Write unit tests"));
    assert!(cfg.add_sticky_checklist_item(&w_id, "Verify release build"));
    let chk_id = cfg
        .widgets
        .iter()
        .find(|w| w.id == w_id)
        .unwrap()
        .sticky_config
        .notes[1]
        .checklist[0]
        .id
        .clone();
    assert!(cfg.toggle_sticky_checklist_item(&w_id, &chk_id));
    assert!(
        cfg.widgets
            .iter()
            .find(|w| w.id == w_id)
            .unwrap()
            .sticky_config
            .notes[1]
            .checklist[0]
            .checked
    );
    assert!(cfg.delete_sticky_checklist_item(&w_id, &chk_id));
    assert_eq!(
        cfg.widgets
            .iter()
            .find(|w| w.id == w_id)
            .unwrap()
            .sticky_config
            .notes[1]
            .checklist
            .len(),
        1
    );

    // 5. Persistence across reload
    let json = serde_json::to_string(&cfg).expect("serialize");
    let mut restored: LauncherConfig = serde_json::from_str(&json).expect("deserialize");
    restored.post_deserialize();
    let rw = restored.widgets.iter().find(|w| w.id == w_id).unwrap();
    assert_eq!(rw.sticky_config.notes.len(), 2);
    assert_eq!(rw.sticky_config.notes[0].title, "Sprint Goals");
    assert_eq!(
        rw.sticky_config.notes[0].content,
        "Ship native desktop widgets MVP"
    );

    // 6. Delete note tabs
    assert!(restored.delete_sticky_note(&w_id, 1));
    assert_eq!(
        restored
            .widgets
            .iter()
            .find(|w| w.id == w_id)
            .unwrap()
            .sticky_config
            .notes
            .len(),
        1
    );
}

#[test]
fn test_clock_and_date_widget_formats_and_accuracy() {
    use grid_launcher::config::LauncherConfig;
    use grid_launcher::widgets::{ClockWidgetConfig, WidgetType, format_system_time};

    // Verify deterministic formatting for 24h and 12h modes
    let cfg_24 = ClockWidgetConfig {
        use_24h: true,
        show_seconds: true,
        show_weekday: true,
        date_format: "iso".to_string(),
    };
    let fmt24 = format_system_time(&cfg_24, 2026, 11, 2, 3, 14, 5, 9);
    assert_eq!(fmt24.time_text, "14:05:09");
    assert_eq!(fmt24.period_text, "");
    assert_eq!(fmt24.weekday_text, "Tuesday");
    assert_eq!(fmt24.date_text, "2026-11-03");

    let cfg_12 = ClockWidgetConfig {
        use_24h: false,
        show_seconds: false,
        show_weekday: false,
        date_format: "long".to_string(),
    };
    let fmt12 = format_system_time(&cfg_12, 2026, 11, 2, 3, 14, 5, 9);
    assert_eq!(fmt12.time_text, "2:05");
    assert_eq!(fmt12.period_text, "PM");
    assert_eq!(fmt12.weekday_text, "");
    assert_eq!(fmt12.date_text, "November 3, 2026");

    // Test Clock widget config toggles & persistence
    let mut cfg = LauncherConfig::default();
    cfg.post_deserialize();
    let clock_id = cfg.add_widget(WidgetType::Clock, 1920, 1080);

    assert!(cfg.toggle_clock_24h(&clock_id));
    assert!(cfg.toggle_clock_seconds(&clock_id));
    assert!(cfg.toggle_clock_weekday(&clock_id));
    assert!(cfg.cycle_clock_date_format(&clock_id));

    let w = cfg.widgets.iter().find(|w| w.id == clock_id).unwrap();
    assert!(w.clock_config.use_24h);
    assert!(w.clock_config.show_seconds);
    assert!(!w.clock_config.show_weekday);
    assert_eq!(w.clock_config.date_format, "short");
}

#[test]
fn test_todo_list_widget_crud_reorder_and_persistence() {
    use grid_launcher::config::LauncherConfig;
    use grid_launcher::widgets::WidgetType;

    let mut cfg = LauncherConfig::default();
    cfg.post_deserialize();
    let todo_id = cfg.add_widget(WidgetType::TodoList, 1920, 1080);

    // 1. Create tasks
    let t1_id = cfg
        .add_todo_task(&todo_id, "Task Alpha", "none", "")
        .expect("should add Task Alpha");
    let t2_id = cfg
        .add_todo_task(&todo_id, "Task Beta", "none", "")
        .expect("should add Task Beta");
    let t3_id = cfg
        .add_todo_task(&todo_id, "Task Gamma", "none", "")
        .expect("should add Task Gamma");

    let tasks = &cfg
        .widgets
        .iter()
        .find(|w| w.id == todo_id)
        .unwrap()
        .todo_config
        .tasks;
    assert_eq!(tasks.len(), 3);

    // 2. Edit task title
    assert!(cfg.edit_todo_task(&todo_id, &t2_id, "Task Beta Edited"));
    assert_eq!(
        cfg.widgets
            .iter()
            .find(|w| w.id == todo_id)
            .unwrap()
            .todo_config
            .tasks[1]
            .title,
        "Task Beta Edited"
    );

    // 3. Cycle priority and due date
    assert!(cfg.cycle_todo_task_priority(&todo_id, &t1_id));
    assert!(cfg.cycle_todo_task_due_date(&todo_id, &t1_id));
    let t1 = &cfg
        .widgets
        .iter()
        .find(|w| w.id == todo_id)
        .unwrap()
        .todo_config
        .tasks[0];
    assert_eq!(t1.priority, "low");
    assert_eq!(t1.due_date, "Today");

    // 4. Reorder tasks (move Task Gamma up)
    assert!(cfg.reorder_todo_task(&todo_id, &t3_id, -1));
    assert_eq!(
        cfg.widgets
            .iter()
            .find(|w| w.id == todo_id)
            .unwrap()
            .todo_config
            .tasks[1]
            .id,
        t3_id
    );

    // 5. Complete task & clear completed tasks
    assert!(cfg.toggle_todo_task(&todo_id, &t1_id));
    assert!(cfg.clear_completed_todo_tasks(&todo_id));
    let remaining = &cfg
        .widgets
        .iter()
        .find(|w| w.id == todo_id)
        .unwrap()
        .todo_config
        .tasks;
    assert_eq!(remaining.len(), 2);
    assert!(remaining.iter().all(|t| !t.completed));

    // 6. Delete individual task & verify persistence
    assert!(cfg.delete_todo_task(&todo_id, &t3_id));
    let json = serde_json::to_string(&cfg).expect("serialize");
    let mut restored: LauncherConfig = serde_json::from_str(&json).expect("deserialize");
    restored.post_deserialize();
    let rtasks = &restored
        .widgets
        .iter()
        .find(|w| w.id == todo_id)
        .unwrap()
        .todo_config
        .tasks;
    assert_eq!(rtasks.len(), 1);
    assert_eq!(rtasks[0].title, "Task Beta Edited");
}

#[test]
fn test_widget_workspace_isolation_and_cross_workspace_move() {
    use grid_launcher::config::LauncherConfig;
    use grid_launcher::widgets::WidgetType;

    let mut cfg = LauncherConfig::default();
    cfg.post_deserialize();

    // Add Clock widget to Workspace 0
    let clock_id = cfg.add_widget(WidgetType::Clock, 1920, 1080);
    assert_eq!(cfg.widgets.len(), 1);

    // Create Workspace 1 and switch to it
    let ws2_id = cfg.create_workspace(None);
    assert!(cfg.switch_workspace(&ws2_id));
    assert_eq!(
        cfg.widgets.len(),
        0,
        "New workspace must start with empty widget layer"
    );

    // Add StickyNotes widget to Workspace 1
    let sticky_id = cfg.add_widget(WidgetType::StickyNotes, 1920, 1080);
    assert_eq!(cfg.widgets.len(), 1);
    assert_eq!(cfg.workspaces[0].widgets.len(), 1);
    assert_eq!(cfg.workspaces[1].widgets.len(), 1);

    // Switch back to Workspace 0 and move Clock widget from Workspace 0 to Workspace 1
    let ws1_id = cfg.workspaces[0].id.clone();
    assert!(cfg.switch_workspace(&ws1_id));
    assert!(cfg.move_widget_to_workspace(&clock_id, 1, 240, 240, 1920, 1080));
    assert_eq!(cfg.workspaces[0].widgets.len(), 0);
    assert_eq!(cfg.workspaces[1].widgets.len(), 2);
    assert!(cfg.workspaces[1].widgets.iter().any(|w| w.id == clock_id));
    assert!(cfg.workspaces[1].widgets.iter().any(|w| w.id == sticky_id));
}

#[test]
fn test_unified_grid_multi_cell_reflow_and_legacy_migration() {
    use grid_launcher::config::{AppRecord, LauncherConfig};
    use grid_launcher::widgets::{
        WidgetType, cells_overlap, compute_app_grid_positions, compute_grid_columns,
    };

    let mut cfg = LauncherConfig::default();
    cfg.post_deserialize();

    // Add 6 applications to active workspace
    for i in 0..6 {
        cfg.add_app(AppRecord {
            id: format!("app-grid-{i}"),
            name: format!("Grid App {i}"),
            target: format!("C:\\Dummy\\grid_{i}.exe"),
            arguments: String::new(),
            working_dir: String::new(),
            icon_file: None,
            full_bleed: false,
            group_id: None,
        });
    }

    let cols = 6;
    let img_id = cfg.add_widget(WidgetType::Image, 1440, 900);

    // Move image widget to (col=1, row=0) and test multi-cell spans: 1x1, 2x1, 1x2, 2x2, 3x2, 4x2
    assert!(cfg.move_widget_grid(&img_id, 1, 0, cols, 1440));
    for &(cs, rs) in &[(1, 1), (2, 1), (1, 2), (2, 2), (3, 2), (4, 2)] {
        assert!(cfg.resize_widget_grid(&img_id, cs, rs, cols, 1440));
        let w = cfg.widgets.iter().find(|w| w.id == img_id).unwrap();
        assert_eq!((w.col_span, w.row_span), (cs, rs));

        // Verify all top-level app icons reflow around the widget's occupied cells with zero overlap
        let app_positions = compute_app_grid_positions(cfg.order.len(), &cfg.widgets, cols);
        assert_eq!(app_positions.len(), cfg.order.len());
        for &(ac, ar) in &app_positions {
            assert!(ac >= 0 && ac < cols);
            assert!(
                !cells_overlap(w.grid_col, w.grid_row, w.col_span, w.row_span, ac, ar, 1, 1),
                "App at ({ac}, {ar}) must never overlap {cs}x{rs} widget at ({}, {})",
                w.grid_col,
                w.grid_row
            );
        }
    }

    // Verify recalculating grid when available columns shrink from 6 to 4 clamps widget into bounds [0..4)
    assert!(cfg.resize_widget_grid(&img_id, 3, 2, 6, 1440));
    assert!(cfg.move_widget_grid(&img_id, 3, 0, 6, 1440));
    cfg.recalculate_grid_for_columns(4, 960);
    let w = cfg.widgets.iter().find(|w| w.id == img_id).unwrap();
    assert!(
        w.grid_col >= 0 && w.grid_col + w.col_span <= 4,
        "Widget must fit within 4 columns after resize: col={}, span={}",
        w.grid_col,
        w.col_span
    );

    // Verify backward-compatible migration of legacy pixel-based widget JSON (missing grid_col/col_span)
    let legacy_json = r#"{
        "version": 2,
        "active_workspace_id": "ws-home",
        "workspaces": [
            {
                "id": "ws-home",
                "name": "Home",
                "apps": [],
                "groups": [],
                "order": [],
                "widgets": [
                    {
                        "id": "widget-legacy-1",
                        "widget_type": "image",
                        "workspace_id": "ws-home",
                        "x": 276,
                        "y": 80,
                        "width": 308,
                        "height": 284,
                        "visible": true
                    }
                ]
            }
        ]
    }"#;
    let mut migrated: LauncherConfig =
        serde_json::from_str(legacy_json).expect("legacy widget JSON should deserialize");
    migrated.post_deserialize();
    assert_eq!(migrated.widgets.len(), 1);
    let mw = &migrated.widgets[0];
    assert!(mw.col_span >= 1 && mw.row_span >= 1);
    assert!(mw.grid_col >= 0 && mw.grid_col + mw.col_span <= compute_grid_columns(1280));
}

#[test]
fn test_image_widget_transparent_png_alpha_preservation() {
    use grid_launcher::apps::IconData;
    use grid_launcher::widgets::load_widget_image_data;

    let temp_dir = std::env::temp_dir().join("grid_launcher_transparent_png_test");
    let _ = std::fs::create_dir_all(&temp_dir);
    let png_path = temp_dir.join("transparent_logo.png");

    // Build a 16x16 RGBA image with:
    // - pixel (0, 0): fully transparent (alpha = 0)
    // - pixel (1, 0): semi-transparent (alpha = 128)
    // - remaining pixels: opaque (alpha = 255)
    let mut rgba = vec![0u8; 16 * 16 * 4];
    // Pixel (0, 0): R=0, G=0, B=0, A=0 (fully transparent)
    rgba[0] = 0;
    rgba[1] = 0;
    rgba[2] = 0;
    rgba[3] = 0;
    // Pixel (1, 0): R=56, G=189, B=248, A=128 (semi-transparent)
    rgba[4] = 56;
    rgba[5] = 189;
    rgba[6] = 248;
    rgba[7] = 128;
    // Pixel (2, 0): R=255, G=255, B=255, A=255 (opaque)
    for px in 2..(16 * 16) {
        let base = px * 4;
        rgba[base] = 240;
        rgba[base + 1] = 245;
        rgba[base + 2] = 250;
        rgba[base + 3] = 255;
    }

    let icon_data = IconData {
        width: 16,
        height: 16,
        rgba,
    };
    assert!(grid_launcher::cache::write_png(&png_path, &icon_data).is_ok());

    // 1. Decode directly from source PNG
    let first_load = load_widget_image_data(&png_path).expect("should decode transparent PNG");
    assert_eq!(first_load.width, 16);
    assert_eq!(first_load.height, 16);
    assert_eq!(
        first_load.rgba[3], 0,
        "Fully transparent pixel alpha (0) must be preserved"
    );
    assert_eq!(
        first_load.rgba[7], 128,
        "Semi-transparent pixel alpha (128) must be preserved"
    );
    assert_eq!(
        first_load.rgba[11], 255,
        "Opaque pixel alpha (255) must be preserved"
    );

    // 2. Decode a second time (hitting the widget image cache) and verify alpha is still preserved
    let cached_load =
        load_widget_image_data(&png_path).expect("should decode cached transparent PNG");
    assert_eq!(cached_load.rgba[3], 0);
    assert_eq!(cached_load.rgba[7], 128);
    assert_eq!(cached_load.rgba[11], 255);

    let _ = std::fs::remove_dir_all(&temp_dir);
}




#[test]
fn test_widget_far_right_positioning_and_boundary_rejection() {
    use grid_launcher::config::LauncherConfig;
    use grid_launcher::widgets::WidgetType;

    let mut cfg = LauncherConfig::default();
    cfg.post_deserialize();

    let cols = 6;
    let screen_w = 1440;

    // 1. Test 1x1 widget moved to the far-right starting column (col = 5)
    let w1_id = cfg.add_widget(WidgetType::Clock, screen_w, 900);
    assert!(cfg.resize_widget_grid(&w1_id, 1, 1, cols, screen_w));
    assert!(
        cfg.move_widget_grid(&w1_id, 5, 0, cols, screen_w),
        "1x1 widget must be able to reach far-right column 5"
    );
    let w1 = cfg.widgets.iter().find(|w| w.id == w1_id).unwrap();
    assert_eq!((w1.grid_col, w1.grid_row), (5, 0));

    // 2. Test 2x1 widget moved to the far-right starting column (col = 4)
    let w2_id = cfg.add_widget(WidgetType::StickyNotes, screen_w, 900);
    assert!(cfg.resize_widget_grid(&w2_id, 2, 1, cols, screen_w));
    assert!(
        cfg.move_widget_grid(&w2_id, 4, 1, cols, screen_w),
        "2x1 widget must be able to reach far-right column 4"
    );
    let w2 = cfg.widgets.iter().find(|w| w.id == w2_id).unwrap();
    assert_eq!((w2.grid_col, w2.grid_row), (4, 1));

    // 3. Test 3x2 widget moved to the far-right starting column (col = 3)
    let w3_id = cfg.add_widget(WidgetType::Image, screen_w, 900);
    assert!(cfg.resize_widget_grid(&w3_id, 3, 2, cols, screen_w));
    assert!(
        cfg.move_widget_grid(&w3_id, 3, 2, cols, screen_w),
        "3x2 widget must be able to reach far-right column 3"
    );
    let w3 = cfg.widgets.iter().find(|w| w.id == w3_id).unwrap();
    assert_eq!((w3.grid_col, w3.grid_row), (3, 2));

    // 4. Verify invalid out-of-bounds positions are rejected
    assert!(
        !cfg.move_widget_grid(&w1_id, 6, 0, cols, screen_w),
        "1x1 widget at col 6 is out of bounds for cols=6 and must return false"
    );
    assert!(
        !cfg.move_widget_grid(&w1_id, -1, 0, cols, screen_w),
        "Negative col must return false"
    );
    assert!(
        !cfg.move_widget_grid(&w1_id, 0, -1, cols, screen_w),
        "Negative row must return false"
    );
    assert!(
        !cfg.move_widget_grid(&w2_id, 5, 1, cols, screen_w),
        "2x1 widget at col 5 would span into col 6 (out of bounds) and must return false"
    );
    assert!(
        !cfg.move_widget_grid(&w3_id, 4, 2, cols, screen_w),
        "3x2 widget at col 4 would span into col 6 (out of bounds) and must return false"
    );

    // Verify widget positions remained untouched after rejected out-of-bounds attempts
    let rw1 = cfg.widgets.iter().find(|w| w.id == w1_id).unwrap();
    assert_eq!((rw1.grid_col, rw1.grid_row), (5, 0));
}

#[test]
fn test_mixed_application_and_widget_relative_ordering() {
    use grid_launcher::config::{AppRecord, LauncherConfig};
    use grid_launcher::widgets::WidgetType;

    let mut cfg = LauncherConfig::default();
    cfg.post_deserialize();

    let cols = 6;
    let screen_w = 1440;

    // Add 4 applications
    for i in 0..4 {
        cfg.add_app(AppRecord {
            id: format!("app-seq-{i}"),
            name: format!("Sequence App {i}"),
            target: format!("C:\\Dummy\\seq_{i}.exe"),
            arguments: String::new(),
            working_dir: String::new(),
            icon_file: None,
            full_bleed: false,
            group_id: None,
        });
    }

    // Add a 2x1 widget
    let w_id = cfg.add_widget(WidgetType::Clock, screen_w, 900);
    assert!(cfg.resize_widget_grid(&w_id, 2, 1, cols, screen_w));

    // 1. Move item immediately before widget
    assert!(cfg.move_item_relative_to_widget("app-seq-3", &w_id, true));
    let w_tag = format!("widget:{w_id}");
    let pos_app3 = cfg.grid_order.iter().position(|t| t == "app:app-seq-3").unwrap();
    let pos_w = cfg.grid_order.iter().position(|t| t == &w_tag).unwrap();
    assert_eq!(
        pos_app3 + 1,
        pos_w,
        "app:app-seq-3 must be positioned immediately before the widget in grid_order"
    );

    // 2. Move item immediately after widget
    assert!(cfg.move_item_relative_to_widget("app-seq-0", &w_id, false));
    let pos_app0 = cfg.grid_order.iter().position(|t| t == "app:app-seq-0").unwrap();
    let pos_w = cfg.grid_order.iter().position(|t| t == &w_tag).unwrap();
    assert_eq!(
        pos_w + 1,
        pos_app0,
        "app:app-seq-0 must be positioned immediately after the widget in grid_order"
    );

    // 3. Add a second widget and move an application item between the two widgets
    let w2_id = cfg.add_widget(WidgetType::StickyNotes, screen_w, 900);
    assert!(cfg.resize_widget_grid(&w2_id, 2, 1, cols, screen_w));
    let w2_tag = format!("widget:{w2_id}");

    // Move app-seq-1 after widget 1 and before widget 2
    assert!(cfg.move_item_relative_to_widget("app-seq-1", &w_id, false));
    let pos_w1 = cfg.grid_order.iter().position(|t| t == &w_tag).unwrap();
    let pos_app1 = cfg.grid_order.iter().position(|t| t == "app:app-seq-1").unwrap();
    assert!(pos_app1 > pos_w1);

    // 4. Persistence across serialize/deserialize
    let json = serde_json::to_string(&cfg).expect("serialize");
    let mut restored: LauncherConfig = serde_json::from_str(&json).expect("deserialize");
    restored.post_deserialize();
    assert_eq!(restored.grid_order, cfg.grid_order);
    assert_eq!(restored.order, cfg.order);
}

#[test]
fn test_mixed_layout_multi_cell_widgets_and_apps_reflow_no_overlap() {
    use grid_launcher::config::{AppRecord, LauncherConfig};
    use grid_launcher::widgets::{WidgetType, cells_overlap};

    let mut cfg = LauncherConfig::default();
    cfg.post_deserialize();

    let cols = 6;
    let screen_w = 1440;

    // Add 8 applications
    for i in 0..8 {
        cfg.add_app(AppRecord {
            id: format!("mixed-app-{i}"),
            name: format!("Mixed App {i}"),
            target: format!("C:\\Dummy\\mixed_{i}.exe"),
            arguments: String::new(),
            working_dir: String::new(),
            icon_file: None,
            full_bleed: false,
            group_id: None,
        });
    }

    // Add 1x2, 2x2, and 3x2 widgets
    let w1_id = cfg.add_widget(WidgetType::StickyNotes, screen_w, 900);
    assert!(cfg.resize_widget_grid(&w1_id, 1, 2, cols, screen_w));

    let w2_id = cfg.add_widget(WidgetType::Clock, screen_w, 900);
    assert!(cfg.resize_widget_grid(&w2_id, 2, 2, cols, screen_w));

    let w3_id = cfg.add_widget(WidgetType::Image, screen_w, 900);
    assert!(cfg.resize_widget_grid(&w3_id, 3, 2, cols, screen_w));

    // Verify computed positions of all apps never collide with any of the 3 multi-cell widgets
    let app_positions = cfg.workspaces[0].compute_app_grid_positions(cols);
    assert_eq!(app_positions.len(), 8);

    for (app_idx, &(ac, ar)) in app_positions.iter().enumerate() {
        assert!(ac >= 0 && ac < cols);
        assert!(ar >= 0);
        for w in &cfg.widgets {
            assert!(
                !cells_overlap(w.grid_col, w.grid_row, w.col_span, w.row_span, ac, ar, 1, 1),
                "App {app_idx} at ({ac}, {ar}) collides with widget {} at ({}, {}) span {}x{}",
                w.id,
                w.grid_col,
                w.grid_row,
                w.col_span,
                w.row_span
            );
        }
    }

    // Verify none of the widgets collide with each other
    for (i, wa) in cfg.widgets.iter().enumerate() {
        for (j, wb) in cfg.widgets.iter().enumerate() {
            if i != j {
                assert!(
                    !cells_overlap(
                        wa.grid_col,
                        wa.grid_row,
                        wa.col_span,
                        wa.row_span,
                        wb.grid_col,
                        wb.grid_row,
                        wb.col_span,
                        wb.row_span
                    ),
                    "Widget {} and Widget {} overlap!",
                    wa.id,
                    wb.id
                );
            }
        }
    }
}