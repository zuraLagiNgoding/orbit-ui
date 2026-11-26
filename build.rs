use std::path::PathBuf;
use std::process::Command;

fn find_rc_exe() -> Option<PathBuf> {
    // 1. Check if rc.exe is in PATH
    if Command::new("rc.exe").arg("/?").output().is_ok() {
        return Some(PathBuf::from("rc.exe"));
    }
    // 2. Search Windows Kits paths
    let roots = [
        r"C:\Program Files (x86)\Windows Kits\10\bin",
        r"C:\Program Files\Windows Kits\10\bin",
    ];
    for root in roots {
        if let Ok(entries) = std::fs::read_dir(root) {
            for entry in entries.flatten() {
                let x64_rc = entry.path().join("x64").join("rc.exe");
                if x64_rc.exists() {
                    return Some(x64_rc);
                }
            }
        }
    }
    None
}

fn main() {
    slint_build::compile("ui/launcher.slint").expect("failed to compile Slint UI");

    // Embed the Win32 Common Controls v6 manifest so native Windows dialogs and controls
    // use genuine themed Windows desktop behavior
    let manifest_path = std::env::current_dir()
        .unwrap()
        .join("assets")
        .join("app.manifest");
    println!("cargo:rerun-if-changed=assets/app.manifest");
    println!("cargo:rerun-if-changed=assets/app.rc");
    println!("cargo:rerun-if-changed=assets/orbit.ico");
    println!("cargo:rustc-link-arg-bins=/MANIFEST:EMBED");
    println!(
        "cargo:rustc-link-arg-bins=/MANIFESTINPUT:{}",
        manifest_path.display()
    );

    // Compile and link Windows PE resources (Application icon & VERSIONINFO)
    let res_path = std::env::current_dir().unwrap().join("assets").join("app.res");
    let rc_path = std::env::current_dir().unwrap().join("assets").join("app.rc");
    if let Some(rc_exe) = find_rc_exe() {
        let _ = Command::new(rc_exe)
            .arg("/fo")
            .arg(&res_path)
            .arg(&rc_path)
            .status();
    }

    if res_path.exists() {
        println!("cargo:rustc-link-arg-bins={}", res_path.display());
    }
}
