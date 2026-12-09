fn main() {
    #[cfg(target_os = "macos")]
    {
        println!("cargo:rerun-if-changed=native/vt_decoder.m");
        cc::Build::new()
            .file("native/vt_decoder.m")
            .flag("-fobjc-arc")
            .compile("fgo_vt_decoder");
        // ObjC literals (`@{}`, `@(...)`, `@YES`) in `vt_decoder.m` reference Foundation
        // classes such as `NSConstantIntegerNumber`; link Foundation so test binaries and
        // release builds resolve them.
        println!("cargo:rustc-link-lib=framework=Foundation");
        println!("cargo:rustc-link-lib=framework=CoreFoundation");
        println!("cargo:rustc-link-lib=framework=CoreMedia");
        println!("cargo:rustc-link-lib=framework=CoreVideo");
        println!("cargo:rustc-link-lib=framework=VideoToolbox");
        println!("cargo:rustc-link-lib=framework=Accelerate");
    }
}
