fn main() {
    #[cfg(target_os = "macos")]
    {
        println!("cargo:rerun-if-changed=native/dock_icon.m");
        println!("cargo:rerun-if-changed=native/visibility.m");
        cc::Build::new()
            .file("native/dock_icon.m")
            .file("native/visibility.m")
            .flag("-fobjc-arc")
            .compile("fgo_gpui_dock_icon");
        println!("cargo:rustc-link-lib=framework=AppKit");
    }
}
