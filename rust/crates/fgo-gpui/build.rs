fn main() {
    #[cfg(target_os = "macos")]
    {
        println!("cargo:rerun-if-changed=native/dock_icon.m");
        cc::Build::new()
            .file("native/dock_icon.m")
            .flag("-fobjc-arc")
            .compile("fgo_gpui_dock_icon");
        println!("cargo:rustc-link-lib=framework=AppKit");
    }
}
