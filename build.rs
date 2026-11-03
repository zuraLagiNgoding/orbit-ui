fn main() {
    slint_build::compile("ui/launcher.slint").expect("failed to compile Slint UI");

    // Embed the Win32 Common Controls v6 manifest so native Windows dialogs and controls
    // (Edit, Button, ComboBox, SysListView32) use genuine themed Windows desktop behavior
    // including built-in Ctrl+A, cue banners, and standard visual styles.
    let manifest_path = std::env::current_dir()
        .unwrap()
        .join("assets")
        .join("app.manifest");
    println!("cargo:rerun-if-changed=assets/app.manifest");
    println!("cargo:rustc-link-arg-bins=/MANIFEST:EMBED");
    println!(
        "cargo:rustc-link-arg-bins=/MANIFESTINPUT:{}",
        manifest_path.display()
    );
}
