//! Windows: embed the app icon and version info into the executables.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=assets/windows/frontierscan.rc");
    println!("cargo:rerun-if-changed=assets/icon.ico");
    // `embed-resource` is a build-dependency on Windows hosts only, which is
    // where Windows builds happen (GPUI needs the Windows SDK's fxc.exe).
    #[cfg(windows)]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        embed_resource::compile("assets/windows/frontierscan.rc", embed_resource::NONE)
            .manifest_optional()
            .expect("compiling Windows resources");
    }
}
