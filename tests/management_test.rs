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
        grid_col: -1,
        grid_row: -1,
        ..Default::default()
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
        grid_col: -1,
        grid_row: -1,
        ..Default::default()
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
        grid_col: -1,
        grid_row: -1,
        ..Default::default()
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
        grid_col: -1,
        grid_row: -1,
        ..Default::default()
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
        grid_col: -1,
        grid_row: -1,
        ..Default::default()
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
        grid_col: -1,
        grid_row: -1,
        ..Default::default()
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

    // Verify widget registry catalog contains all required widgets (4 MVP + Music + System Monitor + AI Agent Monitor)
    assert_eq!(WIDGET_REGISTRY.len(), 7);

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
        ..Default::default()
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
        ..Default::default()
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
        grid_col: -1,
        grid_row: -1,
        ..Default::default()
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
        grid_col: -1,
        grid_row: -1,
        ..Default::default()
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
    let _w2_tag = format!("widget:{w2_id}");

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
        grid_col: -1,
        grid_row: -1,
        ..Default::default()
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

#[test]
fn test_free_grid_placement_items_and_rejections() {
    use grid_launcher::config::{AppRecord, LauncherConfig};
    use grid_launcher::widgets::{WidgetType, compute_grid_columns};

    let mut cfg = LauncherConfig::default();
    cfg.post_deserialize();

    let cols = compute_grid_columns(1920); // 6
    let screen_w = 1920;

    // Add 3 apps
    let a1 = "app1".to_string();
    let a2 = "app2".to_string();
    let a3 = "app3".to_string();
    assert!(cfg.add_app(AppRecord::new_simple(&a1, "App 1", "C:\\app1.exe")));
    assert!(cfg.add_app(AppRecord::new_simple(&a2, "App 2", "C:\\app2.exe")));
    assert!(cfg.add_app(AppRecord::new_simple(&a3, "App 3", "C:\\app3.exe")));

    // Add a 2x3 Image Widget at (2, 1)
    let w_id = cfg.add_widget(WidgetType::Image, screen_w, 900);
    assert!(cfg.resize_widget_grid(&w_id, 2, 3, cols, screen_w));
    assert!(cfg.move_widget_grid(&w_id, 2, 1, cols, screen_w));

    // 1. Move App 1 to an empty cell in the first row (e.g. col 4, row 0)
    assert!(cfg.move_item_free_grid(&a1, 4, 0, cols));
    let pos = cfg.workspaces[0].compute_app_grid_positions(cols);
    let a1_idx = cfg.order.iter().position(|t| t == &format!("app:{a1}")).unwrap();
    assert_eq!(pos[a1_idx], (4, 0));

    // 2. Move App 2 to an empty cell in a later row (e.g. col 1, row 3)
    assert!(cfg.move_item_free_grid(&a2, 1, 3, cols));
    let pos2 = cfg.workspaces[0].compute_app_grid_positions(cols);
    let a2_idx = cfg.order.iter().position(|t| t == &format!("app:{a2}")).unwrap();
    assert_eq!(pos2[a2_idx], (1, 3));

    // 3. Move App 3 to the far-right valid cell (col cols - 1 = 5, row 2)
    assert!(cfg.move_item_free_grid(&a3, cols - 1, 2, cols));
    let pos3 = cfg.workspaces[0].compute_app_grid_positions(cols);
    let a3_idx = cfg.order.iter().position(|t| t == &format!("app:{a3}")).unwrap();
    assert_eq!(pos3[a3_idx], (cols - 1, 2));

    // 4. Reject destinations outside grid bounds
    assert!(!cfg.move_item_free_grid(&a1, -1, 0, cols)); // col < 0
    assert!(!cfg.move_item_free_grid(&a1, cols, 0, cols)); // col >= cols
    assert!(!cfg.move_item_free_grid(&a1, 0, -1, cols)); // row < 0

    // 5. Reject destinations that overlap occupied widget cells
    // Widget is at (2, 1) spanning 2 cols x 3 rows (cols: 2..=3, rows: 1..=3)
    assert!(!cfg.move_item_free_grid(&a1, 2, 1, cols));
    assert!(!cfg.move_item_free_grid(&a1, 3, 1, cols));
    assert!(!cfg.move_item_free_grid(&a1, 2, 2, cols));
    assert!(!cfg.move_item_free_grid(&a1, 3, 2, cols));
    assert!(!cfg.move_item_free_grid(&a1, 2, 3, cols));
    assert!(!cfg.move_item_free_grid(&a1, 3, 3, cols));

    // 6. Reject destinations that overlap another app's cell
    // App 2 is at (1, 3)
    assert!(!cfg.move_item_free_grid(&a1, 1, 3, cols));

    // 7. Verify adjacent cell immediately to the LEFT of the 2x3 Image Widget is available and accepts placement!
    assert!(cfg.move_item_free_grid(&a1, 1, 1, cols));
    let pos4 = cfg.workspaces[0].compute_app_grid_positions(cols);
    let a1_idx2 = cfg.order.iter().position(|t| t == &format!("app:{a1}")).unwrap();
    assert_eq!(pos4[a1_idx2], (1, 1));

    // 8. Verify adjacent cell immediately to the RIGHT of the 2x3 Image Widget is available and accepts placement!
    assert!(cfg.move_item_free_grid(&a1, 4, 1, cols));
    let pos5 = cfg.workspaces[0].compute_app_grid_positions(cols);
    let a1_idx3 = cfg.order.iter().position(|t| t == &format!("app:{a1}")).unwrap();
    assert_eq!(pos5[a1_idx3], (4, 1));
}

#[test]
fn test_image_widget_exact_occupancy_all_dimensions() {
    use grid_launcher::config::{AppRecord, LauncherConfig};
    use grid_launcher::widgets::{WidgetType, cells_overlap, compute_grid_columns};

    let cols = compute_grid_columns(1920); // 6
    let screen_w = 1920;

    // Test dimensions: 1x1, 2x2, 2x3, 3x2, 3x3, 4x2
    let test_dims = [(1, 1), (2, 2), (2, 3), (3, 2), (3, 3), (4, 2)];

    for (cs, rs) in test_dims {
        let mut cfg = LauncherConfig::default();
        cfg.post_deserialize();

        let w_id = cfg.add_widget(WidgetType::Image, screen_w, 900);
        assert!(cfg.resize_widget_grid(&w_id, cs, rs, cols, screen_w));

        let w_col = 1;
        let w_row = 1;
        assert!(cfg.move_widget_grid(&w_id, w_col, w_row, cols, screen_w));

        let w = cfg.widgets.iter().find(|w| w.id == w_id).unwrap();
        assert_eq!(w.col_span, cs);
        assert_eq!(w.row_span, rs);
        assert_eq!(w.grid_col, w_col);
        assert_eq!(w.grid_row, w_row);

        // Verify exact cell overlap:
        // Inside rectangle [w_col, w_col + cs) x [w_row, w_row + rs) MUST overlap
        for r in 0..10 {
            for c in 0..cols {
                let inside = c >= w_col && c < w_col + cs && r >= w_row && r < w_row + rs;
                let overlaps = cells_overlap(w_col, w_row, cs, rs, c, r, 1, 1);
                assert_eq!(
                    overlaps, inside,
                    "Mismatch for span ({cs}x{rs}) at test cell ({c}, {r}): expected {inside}, got {overlaps}"
                );
            }
        }

        // Available adjacent cell on the left: (w_col - 1, w_row) must NOT overlap
        if w_col > 0 {
            assert!(!cells_overlap(w_col, w_row, cs, rs, w_col - 1, w_row, 1, 1));
        }
        // Available adjacent cell on the right: (w_col + cs, w_row) must NOT overlap
        if w_col + cs < cols {
            assert!(!cells_overlap(w_col, w_row, cs, rs, w_col + cs, w_row, 1, 1));
        }

        // Test free placement of an app right next to the widget
        let a_id = "adj-app".to_string();
        assert!(cfg.add_app(AppRecord::new_simple(&a_id, "Adjacent App", "C:\\app.exe")));
        if w_col > 0 {
            assert!(cfg.move_item_free_grid(&a_id, w_col - 1, w_row, cols));
        }
        if w_col + cs < cols {
            assert!(cfg.move_item_free_grid(&a_id, w_col + cs, w_row, cols));
        }
    }
}

#[test]
fn test_group_folder_free_placement_and_internal_integrity() {
    use grid_launcher::config::{AppRecord, LauncherConfig};
    use grid_launcher::widgets::{WidgetType, compute_grid_columns};

    let mut cfg = LauncherConfig::default();
    cfg.post_deserialize();

    let cols = compute_grid_columns(1920);
    let screen_w = 1920;

    let a1 = "a1".to_string();
    let a2 = "a2".to_string();
    let a3 = "a3".to_string();
    let a4 = "a4".to_string();
    assert!(cfg.add_app(AppRecord::new_simple(&a1, "A1", "C:\\a1.exe")));
    assert!(cfg.add_app(AppRecord::new_simple(&a2, "A2", "C:\\a2.exe")));
    assert!(cfg.add_app(AppRecord::new_simple(&a3, "A3", "C:\\a3.exe")));
    assert!(cfg.add_app(AppRecord::new_simple(&a4, "A4", "C:\\a4.exe")));

    // Group a1 and a2 into Folder 1
    let gid = cfg.group_two_apps(&a1, &a2).unwrap();
    assert_eq!(cfg.groups.len(), 1);

    // Group apps inside the folder retain their group_id
    assert_eq!(cfg.apps.iter().find(|a| a.id == a1).unwrap().group_id, Some(gid.clone()));
    assert_eq!(cfg.apps.iter().find(|a| a.id == a2).unwrap().group_id, Some(gid.clone()));

    // Move group folder freely to (3, 2)
    assert!(cfg.move_item_free_grid(&gid, 3, 2, cols));
    let pos = cfg.workspaces[0].compute_app_grid_positions(cols);
    let g_idx = cfg.order.iter().position(|t| t == &format!("group:{gid}")).unwrap();
    assert_eq!(pos[g_idx], (3, 2));

    // Internal group contents are unchanged
    let member_ids: Vec<String> = cfg.apps.iter().filter(|a| a.group_id.as_deref() == Some(&gid)).map(|a| a.id.clone()).collect();
    assert_eq!(member_ids, vec![a1.clone(), a2.clone()]);

    // Insert a widget and test inserting folder before and after the widget
    let wid = cfg.add_widget(WidgetType::Clock, screen_w, 900);
    assert!(cfg.move_item_relative_to_widget(&gid, &wid, true));
    let g_pos = cfg.grid_order.iter().position(|t| t == &format!("group:{gid}")).unwrap();
    let w_pos = cfg.grid_order.iter().position(|t| t == &format!("widget:{wid}")).unwrap();
    assert_eq!(g_pos + 1, w_pos);

    assert!(cfg.move_item_relative_to_widget(&gid, &wid, false));
    let g_pos2 = cfg.grid_order.iter().position(|t| t == &format!("group:{gid}")).unwrap();
    let w_pos2 = cfg.grid_order.iter().position(|t| t == &format!("widget:{wid}")).unwrap();
    assert_eq!(w_pos2 + 1, g_pos2);

    // Contents remain unchanged
    let member_ids_after: Vec<String> = cfg.apps.iter().filter(|a| a.group_id.as_deref() == Some(&gid)).map(|a| a.id.clone()).collect();
    assert_eq!(member_ids_after, vec![a1, a2]);
}

#[test]
fn test_insertion_before_after_apps_and_widgets() {
    use grid_launcher::config::{AppRecord, LauncherConfig};
    use grid_launcher::widgets::WidgetType;

    let mut cfg = LauncherConfig::default();
    cfg.post_deserialize();

    let screen_w = 1920;

    let a1 = "app-a".to_string();
    let a2 = "app-b".to_string();
    let a3 = "app-c".to_string();
    assert!(cfg.add_app(AppRecord::new_simple(&a1, "App A", "C:\\a.exe")));
    assert!(cfg.add_app(AppRecord::new_simple(&a2, "App B", "C:\\b.exe")));
    assert!(cfg.add_app(AppRecord::new_simple(&a3, "App C", "C:\\c.exe")));

    // Reorder: insert App C before App A
    let c_idx = cfg.order.iter().position(|t| t == &format!("app:{a3}")).unwrap();
    let a_idx = cfg.order.iter().position(|t| t == &format!("app:{a1}")).unwrap();
    assert!(cfg.reorder_items(c_idx, a_idx));
    assert_eq!(cfg.order[0], format!("app:{a3}"));

    // Add a widget
    let wid = cfg.add_widget(WidgetType::Clock, screen_w, 900);

    // Insert App B before widget
    assert!(cfg.move_item_relative_to_widget(&a2, &wid, true));
    let b_grid_pos = cfg.grid_order.iter().position(|t| t == &format!("app:{a2}")).unwrap();
    let w_grid_pos = cfg.grid_order.iter().position(|t| t == &format!("widget:{wid}")).unwrap();
    assert_eq!(b_grid_pos + 1, w_grid_pos);

    // Insert App B after widget
    assert!(cfg.move_item_relative_to_widget(&a2, &wid, false));
    let b_grid_pos2 = cfg.grid_order.iter().position(|t| t == &format!("app:{a2}")).unwrap();
    let w_grid_pos2 = cfg.grid_order.iter().position(|t| t == &format!("widget:{wid}")).unwrap();
    assert_eq!(w_grid_pos2 + 1, b_grid_pos2);
}

#[test]
fn test_rightmost_grid_columns_eight_columns() {
    use grid_launcher::config::{AppRecord, LauncherConfig};

    let mut cfg = LauncherConfig::default();
    cfg.post_deserialize();
    let cols = 8;
    cfg.active_columns = cols;
    cfg.active_screen_w = 1920;

    let a1 = "app-right-1".to_string();
    let a2 = "app-right-2".to_string();
    assert!(cfg.add_app(AppRecord::new_simple(&a1, "Right 1", "C:\\r1.exe")));
    assert!(cfg.add_app(AppRecord::new_simple(&a2, "Right 2", "C:\\r2.exe")));

    // Move app 1 to the second-from-right column (col 6, row 0)
    assert!(cfg.move_item_free_grid(&a1, 6, 0, cols));
    let pos1 = cfg.workspaces[0].compute_app_grid_positions(cols);
    let idx1 = cfg.order.iter().position(|t| t == &format!("app:{a1}")).unwrap();
    assert_eq!(pos1[idx1], (6, 0), "Column 6 must accept placement and stay at (6, 0)");

    // Move app 2 to the rightmost column (col 7, row 0)
    assert!(cfg.move_item_free_grid(&a2, 7, 0, cols));
    let pos2 = cfg.workspaces[0].compute_app_grid_positions(cols);
    let idx2 = cfg.order.iter().position(|t| t == &format!("app:{a2}")).unwrap();
    assert_eq!(pos2[idx2], (7, 0), "Column 7 must accept placement and stay at (7, 0)");

    // Verify neither item got pushed away
    let pos_after = cfg.workspaces[0].compute_app_grid_positions(cols);
    let idx1_after = cfg.order.iter().position(|t| t == &format!("app:{a1}")).unwrap();
    let idx2_after = cfg.order.iter().position(|t| t == &format!("app:{a2}")).unwrap();
    assert_eq!(pos_after[idx1_after], (6, 0));
    assert_eq!(pos_after[idx2_after], (7, 0));
}

#[test]
fn test_pushed_item_retains_slot_when_middle_element_moved_away() {
    use grid_launcher::config::{AppRecord, LauncherConfig};
    use grid_launcher::widgets::WidgetType;

    let mut cfg = LauncherConfig::default();
    cfg.post_deserialize();
    let cols = 8;
    let screen_w = 1920;
    cfg.active_columns = cols;
    cfg.active_screen_w = screen_w;

    let a1 = "app-first".to_string();
    let a2 = "app-second".to_string();
    assert!(cfg.add_app(AppRecord::new_simple(&a1, "First", "C:\\first.exe")));
    assert!(cfg.add_app(AppRecord::new_simple(&a2, "Second", "C:\\second.exe")));

    // Place app 1 at (0, 0) and app 2 at (1, 0)
    assert!(cfg.move_item_free_grid(&a1, 0, 0, cols));
    assert!(cfg.move_item_free_grid(&a2, 1, 0, cols));

    let pos_init = cfg.workspaces[0].compute_app_grid_positions(cols);
    let idx1 = cfg.order.iter().position(|t| t == &format!("app:{a1}")).unwrap();
    let idx2 = cfg.order.iter().position(|t| t == &format!("app:{a2}")).unwrap();
    assert_eq!(pos_init[idx1], (0, 0));
    assert_eq!(pos_init[idx2], (1, 0));

    // Now place a 1x1 widget at (1, 0) - directly where App 2 was located
    let wid = cfg.add_widget(WidgetType::Clock, screen_w, 900);
    assert!(cfg.resize_widget_grid(&wid, 1, 1, cols, screen_w));
    assert!(cfg.move_widget_grid(&wid, 1, 0, cols, screen_w));

    // App 2 must shift to the next available free slot (2, 0)
    let pos_after_w = cfg.workspaces[0].compute_app_grid_positions(cols);
    let idx2_shifted = cfg.order.iter().position(|t| t == &format!("app:{a2}")).unwrap();
    assert_eq!(pos_after_w[idx2_shifted], (2, 0), "App 2 should shift to (2, 0)");

    // Now MOVE THE WIDGET AWAY from (1, 0) to (5, 0)
    assert!(cfg.move_widget_grid(&wid, 5, 0, cols, screen_w));

    // Crucial check: App 2 MUST STAY AT (2, 0) and NOT revert back to (1, 0)!
    let pos_after_move_away = cfg.workspaces[0].compute_app_grid_positions(cols);
    let idx2_final = cfg.order.iter().position(|t| t == &format!("app:{a2}")).unwrap();
    assert_eq!(
        pos_after_move_away[idx2_final],
        (2, 0),
        "App 2 must stay at (2, 0) and NOT spring back to (1, 0) when the middle widget moves away"
    );
}


#[test]
fn test_sticky_notes_rich_text_unified_experience_and_color_independence() {
    use grid_launcher::config::LauncherConfig;
    use grid_launcher::widgets::WidgetType;

    let mut cfg = LauncherConfig::default();
    cfg.post_deserialize();
    let screen_w = 1920;
    let wid = cfg.add_widget(WidgetType::StickyNotes, screen_w, 900);

    // Initial state: 1 default note with 1 default paragraph line and default color yellow
    let w = cfg.widgets.iter().find(|w| w.id == wid).unwrap();
    assert_eq!(w.sticky_config.notes.len(), 1);
    assert_eq!(w.sticky_config.active_note_index, 0);
    assert_eq!(w.sticky_config.notes[0].color, "yellow");
    assert!(!w.sticky_config.notes[0].lines.is_empty());

    let line0_id = w.sticky_config.notes[0].lines[0].id.clone();
    assert!(cfg.update_sticky_line_text(&wid, &line0_id, "Project Planning", true));
    assert!(cfg.set_sticky_line_format(&wid, &line0_id, "heading"));

    // Insert bullet line
    let line1_id = cfg.insert_sticky_line(&wid, &line0_id, "bullet").expect("insert line 1");
    assert!(cfg.update_sticky_line_text(&wid, &line1_id, "First milestone", true));

    // Insert checklist line
    let line2_id = cfg.insert_sticky_line(&wid, &line1_id, "checklist").expect("insert line 2");
    assert!(cfg.update_sticky_line_text(&wid, &line2_id, "Review requirements", true));
    assert!(cfg.toggle_sticky_line_check(&wid, &line2_id));

    // Insert numbered line with bold and italic
    let line3_id = cfg.insert_sticky_line(&wid, &line2_id, "numbered").expect("insert line 3");
    assert!(cfg.update_sticky_line_text(&wid, &line3_id, "Ship release", true));
    assert!(cfg.set_sticky_line_format(&wid, &line3_id, "bold"));
    assert!(cfg.set_sticky_line_format(&wid, &line3_id, "italic"));
    assert!(cfg.set_sticky_line_format(&wid, &line3_id, "underline"));

    // Check mixed document content on Note 1
    let note1_id = {
        let w = cfg.widgets.iter().find(|w| w.id == wid).unwrap();
        let note1 = &w.sticky_config.notes[0];
        assert_eq!(note1.lines.len(), 4);
        assert_eq!(note1.lines[0].line_type, "heading");
        assert_eq!(note1.lines[1].line_type, "bullet");
        assert_eq!(note1.lines[2].line_type, "checklist");
        assert!(note1.lines[2].checked);
        assert_eq!(note1.lines[3].line_type, "numbered");
        assert!(note1.lines[3].bold);
        assert!(note1.lines[3].italic);
        assert!(note1.lines[3].underline);
        note1.id.clone()
    };

    // Change Note 1 color to pink
    assert!(cfg.set_sticky_note_color(&wid, "pink"));
    assert_eq!(cfg.widgets.iter().find(|w| w.id == wid).unwrap().sticky_config.notes[0].color, "pink");

    // Add a second note
    let n2_id = cfg.add_sticky_note(&wid).expect("add note 2");
    assert_ne!(n2_id, note1_id);
    let w = cfg.widgets.iter().find(|w| w.id == wid).unwrap();
    assert_eq!(w.sticky_config.notes.len(), 2);
    assert_eq!(w.sticky_config.active_note_index, 1);

    // Note 2 starts with sensible default color, let's change it to blue
    assert!(cfg.set_sticky_note_color(&wid, "blue"));
    let w = cfg.widgets.iter().find(|w| w.id == wid).unwrap();
    assert_eq!(w.sticky_config.notes[1].color, "blue");
    // Verify Note 1 STILL has pink color (independence!)
    assert_eq!(w.sticky_config.notes[0].color, "pink");

    // Test Navigation Method B (direct selection by index)
    assert!(cfg.select_sticky_note(&wid, 0));
    assert_eq!(cfg.widgets.iter().find(|w| w.id == wid).unwrap().sticky_config.active_note_index, 0);

    // Test Navigation Method A (cycle notes forward and backward)
    assert!(cfg.cycle_sticky_note(&wid, true)); // forward to note 1 (second note)
    assert_eq!(cfg.widgets.iter().find(|w| w.id == wid).unwrap().sticky_config.active_note_index, 1);
    assert!(cfg.cycle_sticky_note(&wid, false)); // backward to note 0 (first note)
    assert_eq!(cfg.widgets.iter().find(|w| w.id == wid).unwrap().sticky_config.active_note_index, 0);

    // Delete Note 2 (by selecting it and deleting)
    assert!(cfg.delete_sticky_note(&wid, 1));
    let w = cfg.widgets.iter().find(|w| w.id == wid).unwrap();
    assert_eq!(w.sticky_config.notes.len(), 1);

    // Cannot delete the last remaining note
    assert!(!cfg.delete_sticky_note(&wid, 0));
    assert_eq!(cfg.widgets.iter().find(|w| w.id == wid).unwrap().sticky_config.notes.len(), 1);

    // Serialization & Persistence check
    let serialized = serde_json::to_string(&cfg).expect("serialize");
    let mut restored: LauncherConfig = serde_json::from_str(&serialized).expect("deserialize");
    restored.post_deserialize();
    let rw = restored.widgets.iter().find(|w| w.id == wid).unwrap();
    assert_eq!(rw.sticky_config.notes[0].color, "pink");
    assert_eq!(rw.sticky_config.notes[0].lines[2].line_type, "checklist");
    assert!(rw.sticky_config.notes[0].lines[2].checked);
    assert!(rw.sticky_config.notes[0].lines[3].bold);
}

#[test]
fn test_todo_list_progress_bar_and_long_task_wrapping() {
    use grid_launcher::config::LauncherConfig;
    use grid_launcher::widgets::WidgetType;

    let mut cfg = LauncherConfig::default();
    cfg.post_deserialize();
    let screen_w = 1920;
    let wid = cfg.add_widget(WidgetType::TodoList, screen_w, 900);

    // 1. Empty state: progress must be 0% and no division by zero
    let w = cfg.widgets.iter().find(|w| w.id == wid).unwrap();
    assert_eq!(w.todo_config.tasks.len(), 0);
    assert_eq!(w.todo_config.completed_count(), 0);
    assert_eq!(w.todo_config.progress_percent(), 0);

    // 2. Add long task title (200+ characters)
    let long_title = "This is a very comprehensive task description with detailed instructions spanning across multiple lines of text to ensure that multi-line wrapping and complete visibility work reliably on any display resolution without truncation";
    let t1_id = cfg.add_todo_task(&wid, long_title, "high", "Today").expect("task 1");
    let t2_id = cfg.add_todo_task(&wid, "Second quick task", "medium", "Tomorrow").expect("task 2");
    let t3_id = cfg.add_todo_task(&wid, "Third task for review", "low", "").expect("task 3");
    let t4_id = cfg.add_todo_task(&wid, "Fourth task finalization", "none", "").expect("task 4");

    let w = cfg.widgets.iter().find(|w| w.id == wid).unwrap();
    assert_eq!(w.todo_config.tasks.len(), 4);
    assert_eq!(w.todo_config.completed_count(), 0);
    assert_eq!(w.todo_config.incomplete_count(), 4);
    assert_eq!(w.todo_config.progress_percent(), 0); // 0 of 4 = 0%
    assert_eq!(w.todo_config.tasks[0].title, long_title);

    // Complete 1 of 4: progress = 25%
    assert!(cfg.toggle_todo_task(&wid, &t1_id));
    let w = cfg.widgets.iter().find(|w| w.id == wid).unwrap();
    assert_eq!(w.todo_config.completed_count(), 1);
    assert_eq!(w.todo_config.progress_percent(), 25);

    // Complete second task: 2 of 4 = 50%
    assert!(cfg.toggle_todo_task(&wid, &t2_id));
    let w = cfg.widgets.iter().find(|w| w.id == wid).unwrap();
    assert_eq!(w.todo_config.completed_count(), 2);
    assert_eq!(w.todo_config.progress_percent(), 50);

    // Complete all 4 tasks: 4 of 4 = 100%
    assert!(cfg.toggle_todo_task(&wid, &t3_id));
    assert!(cfg.toggle_todo_task(&wid, &t4_id));
    let w = cfg.widgets.iter().find(|w| w.id == wid).unwrap();
    assert_eq!(w.todo_config.completed_count(), 4);
    assert_eq!(w.todo_config.progress_percent(), 100);

    // Clear completed tasks: removes all 4, resetting list safely
    assert!(cfg.clear_completed_todo_tasks(&wid));
    let w = cfg.widgets.iter().find(|w| w.id == wid).unwrap();
    assert_eq!(w.todo_config.tasks.len(), 0);
    assert_eq!(w.todo_config.progress_percent(), 0);
}

#[test]
fn test_clock_customization_transparency_alignment_and_independent_sizes() {
    use grid_launcher::config::LauncherConfig;
    use grid_launcher::widgets::WidgetType;

    let mut cfg = LauncherConfig::default();
    cfg.post_deserialize();
    let screen_w = 1920;
    let wid = cfg.add_widget(WidgetType::Clock, screen_w, 900);

    // Verify defaults
    let w = cfg.widgets.iter().find(|w| w.id == wid).unwrap();
    assert!(!w.clock_config.transparent_bg);
    assert_eq!(w.clock_config.alignment, "center");
    assert_eq!(w.clock_config.clock_size, 42);
    assert_eq!(w.clock_config.date_size, 13);
    assert_eq!(w.clock_config.weekday_size, 12);

    // 1. Toggle transparency mode
    assert!(cfg.toggle_clock_transparent_bg(&wid));
    assert!(cfg.widgets.iter().find(|w| w.id == wid).unwrap().clock_config.transparent_bg);
    assert!(cfg.toggle_clock_transparent_bg(&wid));
    assert!(!cfg.widgets.iter().find(|w| w.id == wid).unwrap().clock_config.transparent_bg);

    // 2. Alignment options (left, center, right)
    assert!(cfg.set_clock_alignment(&wid, "left"));
    assert_eq!(cfg.widgets.iter().find(|w| w.id == wid).unwrap().clock_config.alignment, "left");
    assert!(cfg.set_clock_alignment(&wid, "right"));
    assert_eq!(cfg.widgets.iter().find(|w| w.id == wid).unwrap().clock_config.alignment, "right");
    assert!(cfg.set_clock_alignment(&wid, "center"));
    assert_eq!(cfg.widgets.iter().find(|w| w.id == wid).unwrap().clock_config.alignment, "center");
    assert!(!cfg.set_clock_alignment(&wid, "invalid_align"));

    // 3. Independent size customizations
    // Adjust clock size: should NOT change date or weekday size
    assert!(cfg.adjust_clock_size(&wid, 8));
    let w = cfg.widgets.iter().find(|w| w.id == wid).unwrap();
    assert_eq!(w.clock_config.clock_size, 50);
    assert_eq!(w.clock_config.date_size, 13);
    assert_eq!(w.clock_config.weekday_size, 12);

    // Adjust date size: should NOT change clock or weekday size
    assert!(cfg.adjust_clock_date_size(&wid, 5));
    let w = cfg.widgets.iter().find(|w| w.id == wid).unwrap();
    assert_eq!(w.clock_config.clock_size, 50);
    assert_eq!(w.clock_config.date_size, 18);
    assert_eq!(w.clock_config.weekday_size, 12);

    // Adjust weekday size: should NOT change clock or date size
    assert!(cfg.adjust_clock_weekday_size(&wid, 4));
    let w = cfg.widgets.iter().find(|w| w.id == wid).unwrap();
    assert_eq!(w.clock_config.clock_size, 50);
    assert_eq!(w.clock_config.date_size, 18);
    assert_eq!(w.clock_config.weekday_size, 16);

    // Clamping limits
    assert!(cfg.adjust_clock_size(&wid, 200));
    assert_eq!(cfg.widgets.iter().find(|w| w.id == wid).unwrap().clock_config.clock_size, 96);
    assert!(cfg.adjust_clock_size(&wid, -200));
    assert_eq!(cfg.widgets.iter().find(|w| w.id == wid).unwrap().clock_config.clock_size, 18);

    // Persistence across serialization
    assert!(cfg.toggle_clock_transparent_bg(&wid));
    assert!(cfg.set_clock_alignment(&wid, "left"));
    let serialized = serde_json::to_string(&cfg).expect("serialize");
    let mut restored: LauncherConfig = serde_json::from_str(&serialized).expect("deserialize");
    restored.post_deserialize();
    let rw = restored.widgets.iter().find(|w| w.id == wid).unwrap();
    assert!(rw.clock_config.transparent_bg);
    assert_eq!(rw.clock_config.alignment, "left");
    assert_eq!(rw.clock_config.clock_size, 18);
    assert_eq!(rw.clock_config.date_size, 18);
    assert_eq!(rw.clock_config.weekday_size, 16);
    assert_eq!(rw.clock_config.line_height, 4);

    assert!(cfg.adjust_clock_line_height(&wid, 6));
    let w = cfg.widgets.iter().find(|w| w.id == wid).unwrap();
    assert_eq!(w.clock_config.line_height, 10);
}

#[test]
fn test_sticky_notes_focus_stability_continuous_typing_and_structural_prefix() {
    use grid_launcher::config::LauncherConfig;
    use grid_launcher::widgets::WidgetType;

    let mut cfg = LauncherConfig::default();
    cfg.post_deserialize();
    let screen_w = 1920;
    let wid = cfg.add_widget(WidgetType::StickyNotes, screen_w, 900);

    let w = cfg.widgets.iter().find(|w| w.id == wid).unwrap();
    let line0_id = w.sticky_config.notes[0].lines[0].id.clone();

    // 1. Regular text typing returns structural_change = false (No UI recreation, focus retained!)
    let res = cfg.update_sticky_line_text_structural(&wid, &line0_id, "Typing regular notes smoothly", false);
    assert_eq!(res, Some(false));
    let w = cfg.widgets.iter().find(|w| w.id == wid).unwrap();
    assert_eq!(w.sticky_config.notes[0].lines[0].text, "Typing regular notes smoothly");
    assert_eq!(w.sticky_config.notes[0].lines[0].line_type, "paragraph");

    // 2. Typing "- " prefix converts line to bullet and returns structural_change = true
    let res = cfg.update_sticky_line_text_structural(&wid, &line0_id, "- First bullet item", false);
    assert_eq!(res, Some(true));
    let w = cfg.widgets.iter().find(|w| w.id == wid).unwrap();
    assert_eq!(w.sticky_config.notes[0].lines[0].line_type, "bullet");
    assert_eq!(w.sticky_config.notes[0].lines[0].text, "First bullet item");

    // 3. Insert line and type "[ ] " prefix for checklist
    let line1_id = cfg.insert_sticky_line(&wid, &line0_id, "paragraph").expect("insert line 1");
    let res = cfg.update_sticky_line_text_structural(&wid, &line1_id, "[ ] Buy groceries", false);
    assert_eq!(res, Some(true));
    let w = cfg.widgets.iter().find(|w| w.id == wid).unwrap();
    assert_eq!(w.sticky_config.notes[0].lines[1].line_type, "checklist");
    assert_eq!(w.sticky_config.notes[0].lines[1].text, "Buy groceries");
    assert!(!w.sticky_config.notes[0].lines[1].checked);

    // 4. Type "[x] " prefix for completed checklist
    let line2_id = cfg.insert_sticky_line(&wid, &line1_id, "paragraph").expect("insert line 2");
    let res = cfg.update_sticky_line_text_structural(&wid, &line2_id, "[x] Task finished", false);
    assert_eq!(res, Some(true));
    let w = cfg.widgets.iter().find(|w| w.id == wid).unwrap();
    assert_eq!(w.sticky_config.notes[0].lines[2].line_type, "checklist");
    assert!(w.sticky_config.notes[0].lines[2].checked);

    // 5. Test delete_sticky_line_with_prev returns preceding line ID for focus tracking
    let prev_id = cfg.delete_sticky_line_with_prev(&wid, &line2_id);
    assert_eq!(prev_id, Some(line1_id.clone()));
    let w = cfg.widgets.iter().find(|w| w.id == wid).unwrap();
    assert_eq!(w.sticky_config.notes[0].lines.len(), 2);
}

#[test]
fn test_clock_font_family_and_acrylic_settings() {
    use grid_launcher::config::LauncherConfig;
    use grid_launcher::widgets::WidgetType;
    use grid_launcher::fonts;

    let mut cfg = LauncherConfig::default();
    cfg.post_deserialize();
    let screen_w = 1920;
    let wid = cfg.add_widget(WidgetType::Clock, screen_w, 900);

    // 1. Verify default font and bg_mode
    let w = cfg.widgets.iter().find(|w| w.id == wid).unwrap();
    assert_eq!(w.clock_config.font_family, "Segoe UI");
    assert_eq!(w.clock_config.bg_mode, "solid");
    assert!(!w.clock_config.transparent_bg);
    assert_eq!(w.clock_config.clock_weight, 700);
    assert_eq!(w.clock_config.date_weight, 500);
    assert_eq!(w.clock_config.weekday_weight, 600);

    // 2. Transparent and Solid mode switching + invalid acrylic mode falls back to solid
    assert!(cfg.set_clock_bg_mode(&wid, "acrylic"));
    let w = cfg.widgets.iter().find(|w| w.id == wid).unwrap();
    assert_eq!(w.clock_config.bg_mode, "solid");
    assert!(!w.clock_config.transparent_bg);

    assert!(cfg.set_clock_bg_mode(&wid, "transparent"));
    let w = cfg.widgets.iter().find(|w| w.id == wid).unwrap();
    assert_eq!(w.clock_config.bg_mode, "transparent");
    assert!(w.clock_config.transparent_bg);

    assert!(cfg.set_clock_bg_mode(&wid, "solid"));
    let w = cfg.widgets.iter().find(|w| w.id == wid).unwrap();
    assert_eq!(w.clock_config.bg_mode, "solid");
    assert!(!w.clock_config.transparent_bg);

    // 3. Test independent component weight adjustments
    assert!(cfg.adjust_clock_weight(&wid, 1));
    let w = cfg.widgets.iter().find(|w| w.id == wid).unwrap();
    assert_eq!(w.clock_config.clock_weight, 800);

    assert!(cfg.adjust_clock_date_weight(&wid, -1));
    let w = cfg.widgets.iter().find(|w| w.id == wid).unwrap();
    assert_eq!(w.clock_config.date_weight, 400);

    assert!(cfg.adjust_clock_weekday_weight(&wid, 1));
    let w = cfg.widgets.iter().find(|w| w.id == wid).unwrap();
    assert_eq!(w.clock_config.weekday_weight, 700);

    // 4. Test installed font enumeration and cycling
    let installed = fonts::get_installed_font_families();
    assert!(!installed.is_empty(), "Windows system fonts should be enumerated");
    assert!(installed.iter().any(|f| f == "Segoe UI" || f == "Arial"));

    // Cycle forward and backward
    let next_font = cfg.cycle_clock_font_family(&wid, 1).expect("cycle font forward");
    let w = cfg.widgets.iter().find(|w| w.id == wid).unwrap();
    assert_eq!(w.clock_config.font_family, next_font);

    let prev_font = cfg.cycle_clock_font_family(&wid, -1).expect("cycle font backward");
    let w = cfg.widgets.iter().find(|w| w.id == wid).unwrap();
    assert_eq!(w.clock_config.font_family, prev_font);

    // Set valid font family
    assert!(cfg.set_clock_font_family(&wid, "Consolas"));
    let w = cfg.widgets.iter().find(|w| w.id == wid).unwrap();
    assert_eq!(w.clock_config.font_family, "Consolas");

    // Setting unknown font family gracefully falls back
    assert!(cfg.set_clock_font_family(&wid, "CompletelyNonExistentFontXYZ123"));
    let w = cfg.widgets.iter().find(|w| w.id == wid).unwrap();
    assert_eq!(w.clock_config.font_family, "Segoe UI");

    // 5. Persistence across serialization & deserialization
    assert!(cfg.set_clock_bg_mode(&wid, "transparent"));
    assert!(cfg.set_clock_font_family(&wid, "Georgia"));
    let serialized = serde_json::to_string(&cfg).expect("serialize");
    let mut restored: LauncherConfig = serde_json::from_str(&serialized).expect("deserialize");
    restored.post_deserialize();
    let rw = restored.widgets.iter().find(|w| w.id == wid).unwrap();
    assert_eq!(rw.clock_config.bg_mode, "transparent");
    assert_eq!(rw.clock_config.font_family, "Georgia");
    assert_eq!(rw.clock_config.clock_weight, 800);
    assert_eq!(rw.clock_config.date_weight, 400);
    assert_eq!(rw.clock_config.weekday_weight, 700);
}

#[test]
fn test_sticky_notes_selection_aware_formatting_and_spans() {
    use grid_launcher::config::LauncherConfig;
    use grid_launcher::widgets::WidgetType;

    let mut cfg = LauncherConfig::default();
    cfg.post_deserialize();
    let screen_w = 1920;
    let wid = cfg.add_widget(WidgetType::StickyNotes, screen_w, 900);

    let w = cfg.widgets.iter().find(|w| w.id == wid).unwrap();
    let line0_id = w.sticky_config.notes[0].lines[0].id.clone();

    // Set text to "Hello Beautiful World"
    cfg.update_sticky_line_text_structural(&wid, &line0_id, "Hello Beautiful World", false);

    // 1. Format ONLY "Beautiful" (byte range 6..15) as bold
    assert!(cfg.set_sticky_line_format_range(&wid, &line0_id, "bold", 6, 15));
    let w = cfg.widgets.iter().find(|w| w.id == wid).unwrap();
    let line = &w.sticky_config.notes[0].lines[0];
    assert_eq!(line.spans.len(), 3);
    assert_eq!(line.spans[0].text, "Hello ");
    assert!(!line.spans[0].bold);
    assert_eq!(line.spans[1].text, "Beautiful");
    assert!(line.spans[1].bold);
    assert_eq!(line.spans[2].text, " World");
    assert!(!line.spans[2].bold);

    // 2. Coexistence of multiple styles: format "World" (byte range 16..21) as italic
    assert!(cfg.set_sticky_line_format_range(&wid, &line0_id, "italic", 16, 21));
    let w = cfg.widgets.iter().find(|w| w.id == wid).unwrap();
    let line = &w.sticky_config.notes[0].lines[0];
    assert!(line.spans.iter().any(|s| s.text == "Beautiful" && s.bold && !s.italic));
    assert!(line.spans.iter().any(|s| s.text == "World" && !s.bold && s.italic));
    assert!(line.spans.iter().any(|s| s.text.contains("Hello") && !s.bold && !s.italic));

    // 3. Selection-free formatting does NOT format the entire note
    // Calling with start_byte == end_byte (no selection) is a no-op that leaves existing spans intact
    assert!(!cfg.set_sticky_line_format_range(&wid, &line0_id, "underline", 5, 5));
    let w = cfg.widgets.iter().find(|w| w.id == wid).unwrap();
    let line = &w.sticky_config.notes[0].lines[0];
    assert!(!line.underline);

    // 4. Persistence across serialization
    let serialized = serde_json::to_string(&cfg).expect("serialize");
    let mut restored: LauncherConfig = serde_json::from_str(&serialized).expect("deserialize");
    restored.post_deserialize();
    let r_line = &restored.widgets.iter().find(|w| w.id == wid).unwrap().sticky_config.notes[0].lines[0];
    assert_eq!(r_line.spans.len(), line.spans.len());
    assert!(r_line.spans.iter().any(|s| s.text == "Beautiful" && s.bold));
}

#[test]
fn test_sticky_notes_list_formatting_and_lifecycle() {
    use grid_launcher::config::LauncherConfig;
    use grid_launcher::widgets::WidgetType;

    let mut cfg = LauncherConfig::default();
    cfg.post_deserialize();
    let screen_w = 1920;
    let wid = cfg.add_widget(WidgetType::StickyNotes, screen_w, 900);

    let w = cfg.widgets.iter().find(|w| w.id == wid).unwrap();
    let line0_id = w.sticky_config.notes[0].lines[0].id.clone();

    // 1. Structural conversion to numbered list
    cfg.update_sticky_line_text_structural(&wid, &line0_id, "1. Item One", false);
    let line1_id = cfg.insert_sticky_line(&wid, &line0_id, "numbered").expect("insert line 1");
    cfg.update_sticky_line_text_structural(&wid, &line1_id, "Item Two", false);
    let line2_id = cfg.insert_sticky_line(&wid, &line1_id, "numbered").expect("insert line 2");
    cfg.update_sticky_line_text_structural(&wid, &line2_id, "Item Three", false);

    let w = cfg.widgets.iter().find(|w| w.id == wid).unwrap();
    let note = &w.sticky_config.notes[0];
    assert_eq!(note.lines.len(), 3);
    assert_eq!(note.lines[0].line_type, "numbered");
    assert_eq!(note.lines[1].line_type, "numbered");
    assert_eq!(note.lines[2].line_type, "numbered");

    // 2. Empty list item on Enter exits list mode (returns to paragraph)
    let empty_line_id = cfg.insert_sticky_line(&wid, &line2_id, "numbered").expect("insert empty line");
    // When text is empty, pressing Enter converts the line to paragraph mode
    assert!(cfg.set_sticky_line_format(&wid, &empty_line_id, "paragraph"));
    let w = cfg.widgets.iter().find(|w| w.id == wid).unwrap();
    let exit_line = w.sticky_config.notes[0].lines.iter().find(|l| l.id == empty_line_id).unwrap();
    assert_eq!(exit_line.line_type, "paragraph");

    // 3. Independent checklist check state
    let check1_id = cfg.insert_sticky_line(&wid, &empty_line_id, "checklist").expect("insert check 1");
    let check2_id = cfg.insert_sticky_line(&wid, &check1_id, "checklist").expect("insert check 2");
    assert!(cfg.toggle_sticky_line_check(&wid, &check1_id));
    let w = cfg.widgets.iter().find(|w| w.id == wid).unwrap();
    let c1 = w.sticky_config.notes[0].lines.iter().find(|l| l.id == check1_id).unwrap();
    let c2 = w.sticky_config.notes[0].lines.iter().find(|l| l.id == check2_id).unwrap();
    assert!(c1.checked);
    assert!(!c2.checked);
}

#[test]
fn test_refinement_20_data_preservation_and_schema_safety() {
    use grid_launcher::config::LauncherConfig;
    use grid_launcher::widgets::WidgetType;

    // 1. Backward-compatible JSON with future unknown fields and unknown widget type
    let future_json = r#"{
        "version": 99,
        "active_workspace_id": "ws-alpha",
        "custom_future_flag": "preserved_value",
        "workspaces": [
            {
                "id": "ws-alpha",
                "name": "Production Home",
                "custom_workspace_metadata": {"theme": "cyberpunk"},
                "order": ["app:app-calc", "widget:w-clock", "widget:w-future"],
                "apps": [
                    {
                        "id": "app-calc",
                        "name": "Calculator",
                        "target": "calc.exe",
                        "custom_app_extra_field": 42
                    }
                ],
                "groups": [],
                "widgets": [
                    {
                        "id": "w-clock",
                        "widget_type": "clock",
                        "grid_col": 0,
                        "grid_row": 0,
                        "col_span": 2,
                        "row_span": 2,
                        "visible": true,
                        "clock_config": {
                            "show_weekday": true,
                            "custom_clock_prop": "vivid"
                        }
                    },
                    {
                        "id": "w-future",
                        "widget_type": "ai_assistant_quantum",
                        "grid_col": 3,
                        "grid_row": 0,
                        "col_span": 2,
                        "row_span": 2,
                        "visible": true,
                        "future_widget_payload": [1, 2, 3]
                    }
                ]
            }
        ],
        "apps": [
            {
                "id": "app-calc",
                "name": "Calculator",
                "target": "calc.exe",
                "custom_app_extra_field": 42
            }
        ],
        "groups": [],
        "widgets": [
            {
                "id": "w-clock",
                "widget_type": "clock",
                "grid_col": 0,
                "grid_row": 0,
                "col_span": 2,
                "row_span": 2,
                "visible": true
            },
            {
                "id": "w-future",
                "widget_type": "ai_assistant_quantum",
                "grid_col": 3,
                "grid_row": 0,
                "col_span": 2,
                "row_span": 2,
                "visible": true
            }
        ]
    }"#;

    // Deserialization must succeed without failing or resetting data
    let mut cfg: LauncherConfig = serde_json::from_str(future_json).expect("must parse future schema");
    cfg.post_deserialize();

    // Verify workspace preserved
    assert_eq!(cfg.workspaces.len(), 1);
    assert_eq!(cfg.workspaces[0].id, "ws-alpha");
    assert_eq!(cfg.workspaces[0].name, "Production Home");
    assert_eq!(cfg.workspaces[0].apps.len(), 1);
    assert_eq!(cfg.workspaces[0].apps[0].id, "app-calc");

    // Verify unknown future field on top-level preserved
    assert_eq!(
        cfg.extra.get("custom_future_flag").and_then(|v| v.as_str()),
        Some("preserved_value")
    );

    // Verify unknown widget was mapped to WidgetType::Unknown without throwing parse error
    let future_widget = cfg.workspaces[0].widgets.iter().find(|w| w.id == "w-future").unwrap();
    assert_eq!(future_widget.widget_type, WidgetType::Unknown);
    assert!(future_widget.extra.contains_key("future_widget_payload"));

    // Verify round-trip serialization preserves all custom fields
    let reserialized = serde_json::to_string(&cfg).expect("reserialize");
    assert!(reserialized.contains("preserved_value"));
    assert!(reserialized.contains("cyberpunk"));
    assert!(reserialized.contains("custom_app_extra_field"));
}

#[test]
fn test_refinement_20_group_free_item_extraction() {
    use grid_launcher::config::{AppRecord, LauncherConfig};
    let mut cfg = LauncherConfig::default();
    cfg.post_deserialize();
    let cols = 6;

    // Create a group
    let group_id = cfg.create_group("Tools");
    // Add two apps to group
    let app1 = AppRecord::new_simple("app-tool-1", "Tool 1", "C:\\tool1.exe");
    let app2 = AppRecord::new_simple("app-tool-2", "Tool 2", "C:\\tool2.exe");
    let app1_id = app1.id.clone();
    let app2_id = app2.id.clone();
    assert!(cfg.add_app(app1));
    assert!(cfg.add_app(app2));
    assert!(cfg.move_app_to_group(&app1_id, Some(group_id.clone())));
    assert!(cfg.move_app_to_group(&app2_id, Some(group_id.clone())));

    // Verify apps are inside group
    let active_ws = &cfg.workspaces[cfg.active_workspace_index()];
    assert!(active_ws.apps.iter().find(|a| a.id == app1_id).unwrap().group_id.as_deref() == Some(&group_id));
    assert!(active_ws.apps.iter().find(|a| a.id == app2_id).unwrap().group_id.as_deref() == Some(&group_id));

    // 1. Extract app1 directly to an empty grid cell (col 4, row 3)
    let extracted = cfg.extract_app_from_group_to_cell(&app1_id, 4, 3, cols);
    assert!(extracted, "Extraction to empty cell must succeed");

    // Verify app1 is no longer in group
    let active_ws = &cfg.workspaces[cfg.active_workspace_index()];
    let a1 = active_ws.apps.iter().find(|a| a.id == app1_id).unwrap();
    assert!(a1.group_id.is_none());
    assert_eq!(a1.grid_col, 4);
    assert_eq!(a1.grid_row, 3);
    assert!(active_ws.order.contains(&format!("app:{}", app1_id)));

    // Verify app2 remains in group untouched
    let a2 = active_ws.apps.iter().find(|a| a.id == app2_id).unwrap();
    assert_eq!(a2.group_id.as_deref(), Some(group_id.as_str()));

    // 2. Invalid drop: Dropping onto the same occupied cell (4, 3) must fail and keep item in group
    let invalid_extracted = cfg.extract_app_from_group_to_cell(&app2_id, 4, 3, cols);
    assert!(!invalid_extracted, "Extraction to occupied cell must fail");

    // Verify app2 is STILL in group and was not corrupted
    let active_ws = &cfg.workspaces[cfg.active_workspace_index()];
    let a2_after = active_ws.apps.iter().find(|a| a.id == app2_id).unwrap();
    assert_eq!(a2_after.group_id.as_deref(), Some(group_id.as_str()));
}

#[test]
fn test_refinement_20_music_and_sysmon_widgets() {
    use grid_launcher::config::LauncherConfig;
    use grid_launcher::widgets::{registry_entry, WidgetType};

    let mut cfg = LauncherConfig::default();
    cfg.post_deserialize();
    let screen_w = 1920;
    let screen_h = 1080;

    // 1. Verify registry entries
    let music_entry = registry_entry(WidgetType::Music);
    assert_eq!(music_entry.display_name, "Music Controller");
    assert_eq!(music_entry.default_col_span, 2);
    assert_eq!(music_entry.default_row_span, 2);

    let sysmon_entry = registry_entry(WidgetType::SystemMonitor);
    assert_eq!(sysmon_entry.display_name, "System Monitor");
    assert_eq!(sysmon_entry.default_col_span, 2);
    assert_eq!(sysmon_entry.default_row_span, 2);

    // 2. Add Music Widget
    let music_wid = cfg.add_widget(WidgetType::Music, screen_w, screen_h);
    assert!(!music_wid.is_empty());
    let w_music = cfg.find_widget(&music_wid).expect("music widget exists");
    assert_eq!(w_music.widget_type, WidgetType::Music);

    // 3. Add System Monitor Widget
    let sysmon_wid = cfg.add_widget(WidgetType::SystemMonitor, screen_w, screen_h);
    assert!(!sysmon_wid.is_empty());
    let w_sysmon = cfg.find_widget(&sysmon_wid).expect("sysmon widget exists");
    assert_eq!(w_sysmon.widget_type, WidgetType::SystemMonitor);
    assert_eq!(w_sysmon.system_monitor_config.refresh_interval_secs, 2);

    // 4. Adjust Sysmon refresh interval
    assert!(cfg.adjust_sysmon_refresh(&sysmon_wid, 3)); // 2 -> 5s
    let w_sysmon2 = cfg.find_widget(&sysmon_wid).unwrap();
    assert_eq!(w_sysmon2.system_monitor_config.refresh_interval_secs, 5);

    // 5. Verify roundtrip serialization preserves configurations
    let json = serde_json::to_string(&cfg).expect("serialize cfg");
    let cfg2: LauncherConfig = serde_json::from_str(&json).expect("deserialize cfg");
    assert_eq!(cfg2.widgets.len(), 2);
    let restored_sysmon = cfg2.find_widget(&sysmon_wid).unwrap();
    assert_eq!(restored_sysmon.system_monitor_config.refresh_interval_secs, 5);
}

#[test]
fn test_refinement_20_clock_weekday_and_responsive_formatting() {
    use grid_launcher::config::LauncherConfig;
    use grid_launcher::widgets::{format_clock_and_date, WidgetType};

    let mut cfg = LauncherConfig::default();
    cfg.post_deserialize();
    let screen_w = 1920;
    let wid = cfg.add_widget(WidgetType::Clock, screen_w, 900);

    let w = cfg.find_widget(&wid).unwrap();
    assert!(w.clock_config.show_weekday);

    let fmt = format_clock_and_date(&w.clock_config);
    assert!(!fmt.time_text.is_empty());
    assert!(!fmt.date_text.is_empty());
    assert!(!fmt.weekday_text.is_empty(), "Weekday text must be generated");

    // Toggle weekday off
    assert!(cfg.toggle_clock_weekday(&wid));
    let w = cfg.find_widget(&wid).unwrap();
    assert!(!w.clock_config.show_weekday);

    // Toggle weekday back on
    assert!(cfg.toggle_clock_weekday(&wid));
    let w = cfg.find_widget(&wid).unwrap();
    assert!(w.clock_config.show_weekday);
}

#[test]
fn test_ai_agent_monitor_widget_and_service() {
    use grid_launcher::ai_monitor::{self, AgentStatus};
    use grid_launcher::config::LauncherConfig;
    use grid_launcher::widgets::{registry_entry, WidgetType};

    let mut cfg = LauncherConfig::default();
    cfg.post_deserialize();
    let screen_w = 1920;
    let screen_h = 1080;

    // 1. Verify Catalog Registry Entry
    let entry = registry_entry(WidgetType::AiAgentMonitor);
    assert_eq!(entry.type_id, "ai_monitor");
    assert_eq!(entry.default_col_span, 2);
    assert_eq!(entry.default_row_span, 2);
    assert_eq!(entry.min_col_span, 2);
    assert_eq!(entry.min_row_span, 1);
    assert_eq!(entry.max_col_span, 4);
    assert_eq!(entry.max_row_span, 4);
    assert_eq!(entry.default_width, 308);
    assert_eq!(entry.default_height, 284);

    // 2. Add AI Agent Monitor Widget
    let wid = cfg.add_widget(WidgetType::AiAgentMonitor, screen_w, screen_h);
    assert!(!wid.is_empty());
    let w = cfg.find_widget(&wid).expect("AI monitor widget exists");
    assert_eq!(w.widget_type, WidgetType::AiAgentMonitor);
    assert!(w.ai_monitor_config.enabled);
    assert!(w.ai_monitor_config.show_notifications);
    assert!(!w.ai_monitor_config.show_settings);

    // 3. Toggle Settings View
    assert!(cfg.toggle_ai_monitor_settings(&wid));
    let w_settings = cfg.find_widget(&wid).unwrap();
    assert!(w_settings.ai_monitor_config.show_settings);

    assert!(cfg.toggle_ai_monitor_settings(&wid));
    let w_normal = cfg.find_widget(&wid).unwrap();
    assert!(!w_normal.ai_monitor_config.show_settings);

    // 4. Persistence Roundtrip Serialization
    let json = serde_json::to_string(&cfg).expect("serialize launcher config");
    let cfg_restored: LauncherConfig = serde_json::from_str(&json).expect("deserialize launcher config");
    let restored_w = cfg_restored.find_widget(&wid).expect("restored widget exists");
    assert_eq!(restored_w.widget_type, WidgetType::AiAgentMonitor);
    assert_eq!(restored_w.col_span, 2);
    assert_eq!(restored_w.row_span, 2);

    // 5. Test Event Lifecycle & Normalization
    let test_session_id = format!("test-sess-{}", std::process::id());

    // Event 1: Session start
    ai_monitor::process_incoming_event(serde_json::json!({
        "session_id": &test_session_id,
        "provider": "claude_code",
        "project": "orbit-project",
        "cwd": "C:\\Projects\\orbit",
        "hook_event_name": "SessionStart",
    }));

    {
        let svc = ai_monitor::get_service();
        let guard = svc.lock().unwrap();
        let sess = guard.sessions.get(&test_session_id).expect("session registered");
        assert_eq!(sess.provider_id, "claude_code");
        assert_eq!(sess.status, AgentStatus::Idle);
        assert_eq!(sess.project_name, "orbit-project");
        assert!(!sess.needs_attention);
    }

    // Event 2: Tool execution
    ai_monitor::process_incoming_event(serde_json::json!({
        "session_id": &test_session_id,
        "hook_event_name": "PreToolUse",
        "tool_name": "Bash",
        "tool_input": { "command": "cargo build --release" }
    }));

    {
        let svc = ai_monitor::get_service();
        let guard = svc.lock().unwrap();
        let sess = guard.sessions.get(&test_session_id).expect("session updated");
        assert_eq!(sess.status, AgentStatus::Working);
        assert!(sess.activity.contains("Bash"));
    }

    // Event 3: Human attention required (Notification)
    ai_monitor::process_incoming_event(serde_json::json!({
        "session_id": &test_session_id,
        "hook_event_name": "Notification",
        "message": "Permission requested to run destructive command"
    }));

    {
        let svc = ai_monitor::get_service();
        let guard = svc.lock().unwrap();
        let sess = guard.sessions.get(&test_session_id).expect("session needs attention");
        assert_eq!(sess.status, AgentStatus::NeedsInput);
        assert!(sess.needs_attention);
        assert_eq!(sess.attention_reason, "Permission requested to run destructive command");
    }

    // Event 4: Completion (SessionEnd)
    ai_monitor::process_incoming_event(serde_json::json!({
        "session_id": &test_session_id,
        "hook_event_name": "SessionEnd"
    }));

    {
        let svc = ai_monitor::get_service();
        let guard = svc.lock().unwrap();
        let sess = guard.sessions.get(&test_session_id).expect("session completed");
        assert_eq!(sess.status, AgentStatus::Completed);
        assert!(!sess.needs_attention);
    }

    // Event 5: Test multi-line text sanitization and collapsing
    ai_monitor::process_incoming_event(serde_json::json!({
        "session_id": &test_session_id,
        "provider": "gemini",
        "status": "needs_input",
        "activity": "Executing multiline prompt:\nLine 2 details\r\nLine 3 summary",
        "attention_reason": "Confirm action:\n[Y/n]?\r\nWaiting...",
    }));

    {
        let svc = ai_monitor::get_service();
        let guard = svc.lock().unwrap();
        let sess = guard.sessions.get(&test_session_id).expect("session exists");
        assert!(!sess.activity.contains('\n'), "Activity must not contain raw newlines");
        assert!(!sess.activity.contains('\r'), "Activity must not contain raw carriage returns");
        assert_eq!(sess.activity, "Executing multiline prompt: Line 2 details Line 3 summary");
        assert!(!sess.attention_reason.contains('\n'), "Attention reason must not contain raw newlines");
        assert_eq!(sess.attention_reason, "Confirm action: [Y/n]? Waiting...");
    }

    // 6. Test Provider Catalog
    let providers = ai_monitor::get_available_providers();
    assert!(providers.iter().any(|p| p.id == "claude_code"));
    assert!(providers.iter().any(|p| p.id == "codex"));
    assert!(providers.iter().any(|p| p.id == "agy" && p.name == "Antigravity"));
    assert!(!providers.iter().any(|p| p.id == "gemini"));
    assert!(providers.iter().any(|p| p.id == "aider"));
    assert!(providers.iter().any(|p| p.id == "hermes"));
    assert!(providers.iter().any(|p| p.id == "custom"));

    // 7a. Antigravity CLI (agy) classification: camelCase protojson hook payload
    // even when running a Gemini or Claude model must resolve to "agy" (not "gemini"/"claude_code").
    let agy_session_id = format!("agy-sess-{}", std::process::id());
    ai_monitor::process_incoming_event(serde_json::json!({
        "hookEventName": "PreToolUse",
        "conversationId": &agy_session_id,
        "modelName": "gemini-4-neon-medium",
        "cwd": "C:\\Projects\\orbit",
        "toolCall": {
            "id": "toolu_agy_1",
            "name": "run_command",
            "args": {
                "CommandLine": "cargo test"
            }
        }
    }));

    {
        let svc = ai_monitor::get_service();
        let guard = svc.lock().unwrap();
        let sess = guard.sessions.get(&agy_session_id).expect("agy session registered");
        assert_eq!(sess.provider_id, "agy");
        assert_eq!(sess.provider_name, "Antigravity");
        assert_eq!(sess.status, AgentStatus::Working);
        assert!(sess.activity.contains("run_command"));
    }

    // 7b. Hermes Agent classification: a snake_case outbound-webhook payload (which
    // carries tool_input, so it must NOT be mistaken for Claude Code) resolves to
    // provider "hermes" and maps pre_tool_call -> Working.
    let hermes_session_id = format!("hermes-sess-{}", std::process::id());
    ai_monitor::process_incoming_event(serde_json::json!({
        "hook_event_name": "pre_tool_call",
        "tool_name": "terminal",
        "tool_input": {"command": "cargo test"},
        "session_id": &hermes_session_id,
        "cwd": "C:\\Projects\\orbit",
        "profile": "default",
        "delivery_id": "test-delivery",
        "timestamp": "2026-11-26T10:00:00Z"
    }));

    {
        let svc = ai_monitor::get_service();
        let guard = svc.lock().unwrap();
        let sess = guard.sessions.get(&hermes_session_id).expect("hermes session registered");
        assert_eq!(sess.provider_id, "hermes");
        assert_eq!(sess.provider_name, "Hermes");
        assert_eq!(sess.status, AgentStatus::Working);
        assert!(sess.activity.contains("terminal"));
    }

    // 7. Verify legacy "gemini" events map into unified Antigravity ("agy") provider
    let gemini_session_id = format!("gemini-sess-{}", std::process::id());
    ai_monitor::process_incoming_event(serde_json::json!({
        "session_id": &gemini_session_id,
        "provider": "gemini",
        "hook_event_name": "BeforeTool",
        "tool_name": "execute_shell",
        "cwd": "C:\\Projects\\gemini-agent"
    }));

    {
        let svc = ai_monitor::get_service();
        let guard = svc.lock().unwrap();
        let sess = guard.sessions.get(&gemini_session_id).expect("gemini session registered under agy");
        assert_eq!(sess.provider_id, "agy");
        assert_eq!(sess.provider_name, "Antigravity");
        assert_eq!(sess.status, AgentStatus::Working);
        assert!(sess.activity.contains("execute_shell"));
    }

    // 8. Test Provider Disable/Remove & Re-Enable Toggle (using unified "agy" / legacy "gemini")
    assert!(cfg.toggle_ai_monitor_provider(&wid, "gemini"));
    let w_disabled = cfg.find_widget(&wid).unwrap();
    assert!(!w_disabled.ai_monitor_config.is_provider_enabled("agy"));
    assert!(w_disabled.ai_monitor_config.disabled_providers.contains(&"agy".to_string()));

    // Verify existing Antigravity/Gemini sessions are purged when provider is disabled
    {
        let svc = ai_monitor::get_service();
        let guard = svc.lock().unwrap();
        assert!(guard.sessions.get(&gemini_session_id).is_none(), "session purged on disable");
    }

    // While disabled, incoming Gemini/Antigravity events must be ignored
    ai_monitor::process_incoming_event(serde_json::json!({
        "session_id": &gemini_session_id,
        "provider": "gemini",
        "hook_event_name": "BeforeModel"
    }));

    {
        let svc = ai_monitor::get_service();
        let guard = svc.lock().unwrap();
        assert!(guard.sessions.get(&gemini_session_id).is_none(), "incoming event ignored while disabled");
    }

    // Re-enable Antigravity provider
    assert!(cfg.toggle_ai_monitor_provider(&wid, "agy"));
    let w_enabled = cfg.find_widget(&wid).unwrap();
    assert!(w_enabled.ai_monitor_config.is_provider_enabled("agy"));
    assert!(!w_enabled.ai_monitor_config.disabled_providers.contains(&"agy".to_string()));

    // Events are now accepted again
    ai_monitor::process_incoming_event(serde_json::json!({
        "session_id": &gemini_session_id,
        "provider": "gemini",
        "hook_event_name": "BeforeModel"
    }));

    {
        let svc = ai_monitor::get_service();
        let guard = svc.lock().unwrap();
        let sess = guard.sessions.get(&gemini_session_id).expect("gemini session re-accepted after re-enabling");
        assert_eq!(sess.provider_id, "agy");
        assert_eq!(sess.provider_name, "Antigravity");
        assert_eq!(sess.status, AgentStatus::Thinking);
    }

    // 9. Test Manual Session Dismissal
    ai_monitor::dismiss_session(&gemini_session_id);
    {
        let svc = ai_monitor::get_service();
        let guard = svc.lock().unwrap();
        assert!(guard.sessions.get(&gemini_session_id).is_none(), "session dismissed manually");
    }
}

#[test]
fn test_persistent_dock_pin_reorder_position_and_persistence() {
    use grid_launcher::config::{AppRecord, DockPosition, LauncherConfig};
    let _guard = ConfigBackupGuard::new();
    let mut cfg = LauncherConfig { version: 4, ..Default::default() };
    assert!(cfg.dock.enabled, "dock is enabled by default");
    assert_eq!(cfg.dock.position, DockPosition::Bottom);

    for (id, target) in [("app-a", r"C:\a.exe"), ("app-b", r"C:\b.exe"), ("app-c", r"C:\c.exe")] {
        assert!(cfg.add_app(AppRecord::new_simple(id, id, target)));
    }

    // Pin copies the record; duplicates (same target) are rejected; unknown ids fail.
    assert!(cfg.pin_app_to_dock("app-a", -1));
    assert!(!cfg.pin_app_to_dock("app-a", -1));
    assert!(!cfg.pin_app_to_dock("missing", -1));
    assert!(cfg.pin_app_to_dock("app-b", -1));
    assert!(cfg.pin_app_to_dock("app-c", 0)); // inserted at the front
    let targets: Vec<_> = cfg.dock.apps.iter().map(|a| a.target.clone()).collect();
    assert_eq!(targets, [r"C:\c.exe", r"C:\a.exe", r"C:\b.exe"]);
    assert!(cfg.dock.apps.iter().all(|a| a.id.starts_with("dock") && a.group_id.is_none()));
    assert!(cfg.is_app_pinned_to_dock("app-a"));

    // Dock is independent of the grid and of workspaces.
    assert!(cfg.remove_app("app-a"));
    assert_eq!(cfg.dock.apps.len(), 3);
    let ws_count = cfg.workspaces.len();
    cfg.create_workspace(Some("Second"));
    assert_eq!(cfg.workspaces.len(), ws_count + 1);
    assert_eq!(cfg.dock.apps.len(), 3);

    // Reorder and remove.
    assert!(cfg.reorder_dock_app(0, 2));
    assert_eq!(cfg.dock.apps[2].target, r"C:\c.exe");
    assert!(!cfg.reorder_dock_app(5, 0));
    let first = cfg.dock.apps[0].id.clone();
    assert!(cfg.remove_dock_app(&first));
    assert_eq!(cfg.dock.apps.len(), 2);
    assert!(cfg.unpin_grid_app_from_dock("app-b"));
    assert_eq!(cfg.dock.apps.len(), 1);

    // Position / visibility; choosing a position re-enables a hidden dock.
    assert!(cfg.set_dock_enabled(false));
    assert!(cfg.set_dock_position(DockPosition::Left));
    assert!(cfg.dock.enabled);
    assert_eq!(DockPosition::from_str("RIGHT"), Some(DockPosition::Right));
    assert_eq!(DockPosition::Top.as_str(), "top");

    // Serialization round-trip, and configs from before the dock existed still load.
    let json = serde_json::to_string(&cfg).unwrap();
    assert!(json.contains("\"position\":\"left\""));
    let back: LauncherConfig = serde_json::from_str(&json).unwrap();
    assert_eq!(back.dock, cfg.dock);
    let legacy: LauncherConfig = serde_json::from_str(r#"{"version":4,"workspaces":[]}"#).unwrap();
    assert!(legacy.dock.enabled && legacy.dock.apps.is_empty());
    assert_eq!(legacy.dock.position, DockPosition::Bottom);
}

#[test]
fn test_ai_hook_sender_process_is_resolved_with_ancestors() {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    // Like a hook: a shell (cmd.exe) runs curl.exe, which posts the event.
    let mut child = std::process::Command::new("cmd.exe")
        .args(["/C", "curl.exe", "-s", "-m", "5", "-X", "POST", &format!("http://127.0.0.1:{port}/api/agent-event"), "-d", "{}"])
        .stdout(std::process::Stdio::null())
        .spawn()
        .expect("curl.exe available on Windows 10+");
    let (mut stream, peer) = listener.accept().unwrap();

    let curl = grid_launcher::focus::loopback_peer_pid(peer.port(), port).expect("sender resolved");
    assert_ne!(curl, child.id(), "the socket belongs to curl, not to the shell");
    let chain = grid_launcher::focus::ancestor_chain(curl);
    // curl -> cmd, then the walk stops at this (the monitoring) process.
    assert_eq!(chain, vec![curl, child.id()], "sender chain");

    let mut buf = [0u8; 1024];
    let _ = stream.read(&mut buf);
    let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
    let _ = child.wait();
}


#[test]
fn test_dynamic_notch_config_migration_preserves_existing_data() {
    use grid_launcher::config::LauncherConfig;

    // Simulate a legacy config.json without any `notch` field
    let legacy_json = r#"{
        "version": 4,
        "active_workspace_id": "ws-home",
        "workspaces": [{
            "id": "ws-home",
            "name": "Home",
            "apps": [{
                "id": "app-1",
                "name": "VS Code",
                "target": "C:\\code.exe",
                "icon_file": "code.png",
                "grid_col": 0,
                "grid_row": 0
            }],
            "groups": [],
            "order": ["app:app-1"],
            "widgets": [],
            "grid_order": ["app:app-1"]
        }],
        "dock": {
            "enabled": true,
            "position": "bottom",
            "apps": []
        },
        "custom_unknown_flag": "keep-me"
    }"#;

    let mut cfg: LauncherConfig = serde_json::from_str(legacy_json).expect("legacy JSON must parse");
    cfg.post_deserialize();

    assert_eq!(cfg.workspaces.len(), 1);
    assert_eq!(cfg.workspaces[0].id, "ws-home");
    assert_eq!(cfg.workspaces[0].apps.len(), 1);
    assert_eq!(cfg.workspaces[0].apps[0].id, "app-1");
    assert_eq!(
        cfg.extra.get("custom_unknown_flag").and_then(|v| v.as_str()),
        Some("keep-me")
    );
    // Notch defaults safely initialized (disabled by default on fresh/legacy configs without notch field)
    assert!(!cfg.notch.enabled);
    assert!(cfg.notch.use_24h);
    assert!(cfg.notch.alarms.is_empty());
    assert!(cfg.notch.active_timer.is_none());
}

#[test]
fn test_dynamic_notch_timer_and_alarm_engine() {
    use grid_launcher::config::NotchConfig;
    use grid_launcher::notch_quick::{
        QuickInfoEngine, format_alarm_time, format_countdown, format_repeat_days, now_epoch_ms,
        query_battery_status, stop_alert_sound, timer_remaining_secs,
    };

    let mut cfg = NotchConfig::default();
    let mut engine = QuickInfoEngine::default();

    // 1. Timer start, remaining, pause, resume, reset, cancel (multi-timer API)
    let focus = engine.start_timer(&mut cfg, 120, "Focus".to_string());
    assert_eq!(cfg.timers.len(), 1);
    assert!(cfg.timers[0].running);
    assert_eq!(cfg.timers[0].id, focus);
    let rem = timer_remaining_secs(&cfg.timers[0]);
    assert!((118..=120).contains(&rem));

    engine.toggle_timer(&mut cfg, &focus);
    assert!(!cfg.timers[0].running);
    engine.toggle_timer(&mut cfg, &focus);
    assert!(cfg.timers[0].running);
    engine.reset_timer(&mut cfg, &focus);
    assert_eq!(timer_remaining_secs(&cfg.timers[0]), 120);
    engine.cancel_timer(&mut cfg, &focus);
    assert!(cfg.timers.is_empty());
    assert!(cfg.active_timer.is_none());

    // Concurrent timers stay independent.
    let first = engine.start_timer(&mut cfg, 90, "First".to_string());
    let second = engine.start_timer(&mut cfg, 45, "Second".to_string());
    assert_eq!(cfg.timers.len(), 2);
    engine.cancel_timer(&mut cfg, &first);
    assert_eq!(cfg.timers.len(), 1);
    assert_eq!(cfg.timers[0].id, second);
    engine.cancel_timer(&mut cfg, &second);

    // 2. Startup recovery: timer overdue by 30s -> rings; overdue by 2 hours -> cleared
    let short = engine.start_timer(&mut cfg, 60, "Short".to_string());
    cfg.timers
        .iter_mut()
        .find(|t| t.id == short)
        .unwrap()
        .target_epoch_ms = Some(now_epoch_ms().saturating_sub(30_000));
    assert!(engine.recover_on_startup(&mut cfg));
    assert!(engine.ringing.is_some());
    engine.stop_ringing(&mut cfg);
    assert!(engine.ringing.is_none());
    assert!(cfg.timers.iter().all(|t| t.id != short));
    stop_alert_sound();

    let stale = engine.start_timer(&mut cfg, 60, "Stale".to_string());
    cfg.timers
        .iter_mut()
        .find(|t| t.id == stale)
        .unwrap()
        .target_epoch_ms = Some(now_epoch_ms().saturating_sub(7_200_000));
    assert!(engine.recover_on_startup(&mut cfg));
    assert!(engine.ringing.is_none());
    assert!(cfg.timers.iter().all(|t| t.id != stale));

    // 3. Alarms CRUD & formatting
    let id = engine.add_alarm(&mut cfg, 8, 30, "Standup".to_string(), vec![1, 2, 3, 4, 5], None);
    assert_eq!(cfg.alarms.len(), 1);
    assert_eq!(format_alarm_time(8, 30, true), "08:30");
    assert_eq!(format_alarm_time(14, 5, false), "2:05 PM");
    assert_eq!(format_repeat_days(&[1, 2, 3, 4, 5], None), "Weekdays");
    assert_eq!(format_countdown(3665), "1:01:05");

    engine.toggle_alarm(&mut cfg, &id);
    assert!(!cfg.alarms[0].enabled);
    engine.delete_alarm(&mut cfg, &id);
    assert!(cfg.alarms.is_empty());

    // 4. Battery query safety (must never panic; if present, 0..=100)
    if let Some(bat) = query_battery_status() {
        assert!((0..=100).contains(&bat.percent));
    }
}

#[test]
fn test_dynamic_notch_lyrics_lrc_parser_and_priority() {
    use grid_launcher::config::NotchConfig;
    use grid_launcher::music::MediaTrackInfo;
    use grid_launcher::notch::{NotchController, NotchTab, NotchVisualMode};
    use grid_launcher::notch_lyrics::{active_lyric_index, parse_lrc};
    use grid_launcher::notch_quick::RingingAlert;

    // 1. Synchronized LRC parsing & active index tracking
    let lrc = "[00:05.00] First line\n[00:12.50] Second line\n[01:02.00] Third line\n";
    let parsed = parse_lrc(lrc);
    assert_eq!(parsed.len(), 3);
    assert_eq!(parsed[0].text, "First line");
    assert_eq!(active_lyric_index(&parsed, 2.0), -1);
    assert_eq!(active_lyric_index(&parsed, 5.1), 0);
    assert_eq!(active_lyric_index(&parsed, 15.0), 1);
    assert_eq!(active_lyric_index(&parsed, 65.0), 2);

    // 2. Priority manager: active alarm holds Attention state & cannot be downgraded by music
    let mut cfg = NotchConfig::default();
    let mut ctrl = NotchController::default();
    let mut track = MediaTrackInfo::default();
    track.has_media = true;
    track.title = "Song A".to_string();
    track.artist = "Artist A".to_string();

    let (mode1, _) = ctrl.update(&mut cfg, &track);
    assert_eq!(mode1, NotchVisualMode::Compact);

    // Track change triggers temporary Activity expansion on Music tab
    track.title = "Song B".to_string();
    let (mode2, _) = ctrl.update(&mut cfg, &track);
    assert_eq!(mode2, NotchVisualMode::Activity);
    assert_eq!(ctrl.active_tab, NotchTab::Music);

    // Higher-priority ringing alarm overrides Music activity and stays in Attention
    ctrl.quick.ringing = Some(RingingAlert {
        is_timer: false,
        id: "a1".to_string(),
        label: "Wake Up".to_string(),
        subtitle: "07:00".to_string(),
    });
    let (mode3, _) = ctrl.update(&mut cfg, &track);
    assert_eq!(mode3, NotchVisualMode::Attention);
    assert_eq!(ctrl.active_tab, NotchTab::Quick);

    // Another track change while alarm is ringing MUST NOT replace Attention
    track.title = "Song C".to_string();
    let (mode4, _) = ctrl.update(&mut cfg, &track);
    assert_eq!(mode4, NotchVisualMode::Attention);
    assert_eq!(ctrl.active_tab, NotchTab::Quick);
}


#[test]
fn test_dynamic_notch_vertical_swipes_and_screenshot_stack() {
    use grid_launcher::config::NotchConfig;
    use grid_launcher::music::MediaTrackInfo;
    use grid_launcher::notch::{NotchController, NotchVisualMode};
    use grid_launcher::notch_quick::RingingAlert;
    use grid_launcher::notch_screenshot::square_crop_thumbnail;

    let mut cfg = NotchConfig::default();
    let mut ctrl = NotchController::default();
    let track = MediaTrackInfo::default();

    // 1. Default -> Compact
    assert_eq!(ctrl.update(&mut cfg, &track).0, NotchVisualMode::Compact);

    // 2. Compact -> Swipe Down -> Expanded
    ctrl.swipe_vertical(1, false);
    assert_eq!(ctrl.update(&mut cfg, &track).0, NotchVisualMode::Expanded);

    // 3. Expanded -> Swipe Up -> Compact
    ctrl.swipe_vertical(-1, true);
    assert_eq!(ctrl.update(&mut cfg, &track).0, NotchVisualMode::Compact);

    // 4. Compact -> Swipe Up -> Hidden
    ctrl.swipe_vertical(-1, false);
    assert_eq!(ctrl.update(&mut cfg, &track).0, NotchVisualMode::Hidden);
    assert_eq!(ctrl.desired_logical_size(NotchVisualMode::Hidden, false), (124, 12));

    // 5. High-priority alarm automatically unhides a Hidden notch into Attention
    ctrl.quick.ringing = Some(RingingAlert {
        is_timer: false,
        id: "al-1".to_string(),
        label: "Alarm".to_string(),
        subtitle: "08:00".to_string(),
    });
    assert_eq!(ctrl.update(&mut cfg, &track).0, NotchVisualMode::Attention);
    assert!(!ctrl.hidden);

    // 6. Square crop thumbnail for stacked screenshot cards
    let sample = vec![128u8; 320 * 180 * 4];
    let thumb = square_crop_thumbnail(&sample, 320, 180, 140);
    assert_eq!(thumb.width, 140);
    assert_eq!(thumb.height, 140);
    assert_eq!(thumb.rgba.len(), 140 * 140 * 4);
}
