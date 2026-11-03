// Tests for Application Management, Grouping, Persistence, and Icon Extraction

#[test]
fn test_config_crud() {
    let mut cfg = grid_launcher::config::LauncherConfig {
        version: 2,
        apps: Vec::new(),
        groups: Vec::new(),
        order: Vec::new(),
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
    let mut cfg = grid_launcher::config::LauncherConfig {
        version: 2,
        apps: Vec::new(),
        groups: Vec::new(),
        order: Vec::new(),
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
fn test_add_from_path() {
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
