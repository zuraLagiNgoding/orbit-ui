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

    assert_eq!(cfg.version, 3);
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
