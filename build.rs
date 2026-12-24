// Embed the cardboard box application icon on Windows when `rc.exe` is available.
fn main() {
    #[cfg(target_os = "windows")]
    {
        println!("cargo:rerun-if-changed=assets/allgetgpui.ico");
        println!("cargo:rerun-if-changed=assets/app.rc");
        let status = std::process::Command::new("rc.exe")
            .args([
                "/nologo",
                "/fo",
                &format!("{}/app.res", std::env::var("OUT_DIR").unwrap_or_default()),
                "assets/app.rc",
            ])
            .status();
        if let Ok(st) = status
            && st.success()
        {
            println!(
                "cargo:rustc-link-arg-bins={}/app.res",
                std::env::var("OUT_DIR").unwrap_or_default()
            );
        }
    }
}
