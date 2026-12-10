fn main() {
    #[cfg(target_os = "macos")]
    {
        println!("cargo:rerun-if-changed=native/vision_ocr.m");
        cc::Build::new()
            .file("native/vision_ocr.m")
            .flag("-fobjc-arc")
            .compile("fgo_vision_ocr");
        println!("cargo:rustc-link-lib=framework=Foundation");
        println!("cargo:rustc-link-lib=framework=CoreGraphics");
        println!("cargo:rustc-link-lib=framework=Vision");
    }
}
