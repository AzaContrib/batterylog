//! Embed the application icon + version info into the Windows exe.
//!
//! Build scripts run on the *host*, so gate on the TARGET env var,
//! not cfg(windows). `winresource` shells out to `windres`
//! (`$WINDRES`, set for MinGW cross builds in .cargo/config.toml).

fn main() {
    println!("cargo:rerun-if-changed=assets/battery.ico");
    println!("cargo:rerun-if-changed=build.rs");
    // The resource compiler differs per target (see
    // installer/build.sh); without these, switching WINDRES/TARGET
    // would reuse a stale "failed to embed" build-script result.
    println!("cargo:rerun-if-env-changed=WINDRES");
    println!("cargo:rerun-if-env-changed=TARGET");

    let target = std::env::var("TARGET").unwrap_or_default();
    if !target.contains("windows") {
        return;
    }

    let manifest_dir = std::env::var("CARGO_MANIFEST_DIR").unwrap_or_default();
    let version = std::env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "0.1.0".into());
    let mut parts = version.split('.').map(|p| p.parse::<u64>().unwrap_or(0));
    let (maj, min, patch) = (
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
    );
    let ver64 = (maj << 48) | (min << 32) | (patch << 16);

    let mut res = winresource::WindowsResource::new();
    res.set_icon(&format!("{manifest_dir}/assets/battery.ico"))
        .set("ProductName", "BatteryLog")
        .set("FileDescription", "BatteryLog - battery history service, tray and dashboard")
        .set("CompanyName", "BatteryLog")
        .set("LegalCopyright", "MIT")
        .set_version_info(winresource::VersionInfo::FILEVERSION, ver64)
        .set_version_info(winresource::VersionInfo::PRODUCTVERSION, ver64)
        .set_version_info(winresource::VersionInfo::FILEOS, 0x40004)
        .set_version_info(winresource::VersionInfo::FILETYPE, 1);
    if let Err(e) = res.compile() {
        println!("cargo:warning=failed to embed Windows resources: {e}");
    }
}
