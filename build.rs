fn main() {
    println!("cargo:rerun-if-env-changed=GITHUB_SHA");
    if let Ok(sha) = std::env::var("GITHUB_SHA") {
        if sha.len() == 40 && sha.bytes().all(|b| b.is_ascii_hexdigit()) {
            println!("cargo:rustc-env=BATTERYLOG_BUILD_SHA={sha}");
        }
    }
    #[cfg(feature = "desktop")]
    tauri_build::build();
}
