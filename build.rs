//! Windows gives the main thread a 1 MB stack, where the CLI's async
//! code (large futures, more so in a debug build) can overflow it; Linux
//! and macOS give 8 MB. Ask for the same 8 MB on Windows.

fn main() {
    let target = std::env::var("TARGET").unwrap_or_default();
    if target.contains("windows") {
        if target.ends_with("-msvc") {
            println!("cargo:rustc-link-arg-bins=/STACK:8388608");
        } else {
            // MinGW (GNU ld).
            println!("cargo:rustc-link-arg-bins=-Wl,--stack,8388608");
        }
    }
    println!("cargo:rerun-if-changed=build.rs");
}
