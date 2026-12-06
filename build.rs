//! Windows gives the main thread a 1 MB stack, where the CLI's async
//! code (large futures, more so in a debug build) can overflow it; Linux
//! and macOS give 8 MB. Ask for the same 8 MB on Windows.

fn main() {
    let var = |k| std::env::var(k).unwrap_or_default();
    if var("CARGO_CFG_TARGET_OS") == "windows" {
        if var("CARGO_CFG_TARGET_ENV") == "msvc" {
            println!("cargo:rustc-link-arg-bins=/STACK:8388608");
        } else {
            // MinGW (GNU ld).
            println!("cargo:rustc-link-arg-bins=-Wl,--stack,8388608");
        }
    }
    println!("cargo:rerun-if-changed=build.rs");
}
