fn main() {
    match std::env::var("CARGO_CFG_TARGET_OS").as_deref() {
        Ok("linux") => println!("cargo:rustc-link-arg-bin=golden-web-helper=-Wl,-rpath,$ORIGIN"),
        // cef-dll-sys supplies the static CEF loader and C API wrapper.
        Ok("macos") => println!("cargo:rustc-link-lib=c++"),
        _ => {}
    }
}
