//! User-initiated updates. Nothing runs in the background: clicking the
//! tray's Update item checks the official GitHub release, and with
//! confirmation downloads `batterylog-setup.exe` and launches it with
//! elevation (UAC). The installer handles stopping the old tray, updating
//! the service/files and restarting the tray for the logged-in user.

use semver::Version;
use serde::Deserialize;
use std::cmp::Ordering;

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    name: Option<String>,
    target_commitish: Option<String>,
    draft: bool,
    prerelease: bool,
}

#[derive(Debug, PartialEq, Eq)]
enum UpdateStatus {
    Available(Version),
    DifferentBuild(Version),
    UpToDate(Version),
    InstalledNewer(Version),
    SameVersionUnknown(Version),
}

fn valid_sha(sha: &str) -> bool {
    sha.len() == 40 && sha.bytes().all(|b| b.is_ascii_hexdigit())
}

/// The release workflow uses a rolling `latest` tag and puts the actual
/// version in its title. Accept ordinary v-prefixed releases as well.
fn compare_release(
    body: &[u8],
    installed: &str,
    build_sha: Option<&str>,
) -> Result<UpdateStatus, String> {
    let release: Release = serde_json::from_slice(body)
        .map_err(|_| "GitHub returned an invalid release response.".to_string())?;
    if release.draft || release.prerelease {
        return Err("GitHub did not return a stable published release.".into());
    }
    let version = if release.tag_name == "latest" {
        release
            .name
            .as_deref()
            .and_then(|name| name.strip_prefix("BatteryLog latest (v"))
            .and_then(|name| name.split_once(" @ ").map(|(version, _)| version))
            .ok_or_else(|| "The rolling release does not identify its version.".to_string())?
    } else {
        release
            .tag_name
            .strip_prefix('v')
            .unwrap_or(&release.tag_name)
    };
    let published = Version::parse(version)
        .map_err(|_| "The published release has an invalid version.".to_string())?;
    if !published.pre.is_empty() {
        return Err("GitHub did not return a stable published release.".into());
    }
    let current = Version::parse(installed)
        .map_err(|_| "This installation has an invalid version.".to_string())?;
    Ok(match published.cmp(&current) {
        Ordering::Greater => UpdateStatus::Available(published),
        Ordering::Less => UpdateStatus::InstalledNewer(published),
        Ordering::Equal => match (build_sha, release.target_commitish.as_deref()) {
            (Some(local), Some(remote)) if valid_sha(local) && valid_sha(remote) => {
                if local.eq_ignore_ascii_case(remote) {
                    UpdateStatus::UpToDate(published)
                } else {
                    // Different hashes do not prove either build is newer.
                    UpdateStatus::DifferentBuild(published)
                }
            }
            _ => UpdateStatus::SameVersionUnknown(published),
        },
    })
}

#[cfg(all(windows, feature = "desktop"))]
mod windows {
    use super::{compare_release, UpdateStatus};
    use std::ffi::c_void;
    use std::fs::File;
    use std::io::{BufWriter, Read, Write};
    use std::os::windows::ffi::OsStrExt;
    use std::path::{Path, PathBuf};
    use std::ptr::{null, null_mut};
    use std::sync::atomic::{AtomicU8, Ordering};
    use windows::core::{w, Error, HSTRING, PCWSTR};
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::Networking::WinHttp::{
        WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest, WinHttpQueryHeaders,
        WinHttpReadData, WinHttpReceiveResponse, WinHttpSendRequest, WinHttpSetOption,
        WinHttpSetTimeouts, WINHTTP_ACCESS_TYPE_DEFAULT_PROXY, WINHTTP_FLAG_SECURE,
        WINHTTP_OPTION_REDIRECT_POLICY, WINHTTP_OPTION_REDIRECT_POLICY_DISALLOW_HTTPS_TO_HTTP,
        WINHTTP_OPTION_REDIRECT_POLICY_NEVER, WINHTTP_QUERY_FLAG_NUMBER,
        WINHTTP_QUERY_STATUS_CODE,
    };
    use windows::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject, INFINITE};
    use windows::Win32::UI::Shell::{
        ShellExecuteExW, SHELLEXECUTEINFOW, SEE_MASK_NOCLOSEPROCESS,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        MessageBoxW, IDYES, MB_ICONERROR, MB_ICONINFORMATION, MB_ICONQUESTION, MB_SETFOREGROUND,
        MB_TOPMOST, MB_YESNO, MESSAGEBOX_STYLE, SW_HIDE,
    };

    const MAX_RELEASE_BYTES: usize = 64 * 1024;
    const MAX_INSTALLER_BYTES: u64 = 64 * 1024 * 1024;
    const MIN_INSTALLER_BYTES: u64 = 100_000;
    const STATE_IDLE: u8 = 0;
    const STATE_CHECKING: u8 = 1;
    const STATE_DOWNLOADING: u8 = 2;
    const STATE_INSTALLING: u8 = 3;
    static STATE: AtomicU8 = AtomicU8::new(STATE_IDLE);

    struct HttpHandle(*mut c_void);
    impl HttpHandle {
        fn new(raw: *mut c_void) -> Result<Self, String> {
            if raw.is_null() {
                Err(format!("Windows network error: {}", Error::from_win32()))
            } else {
                Ok(Self(raw))
            }
        }
    }
    impl Drop for HttpHandle {
        fn drop(&mut self) {
            unsafe {
                let _ = WinHttpCloseHandle(self.0);
            }
        }
    }

    fn show_message(message: &str, flags: MESSAGEBOX_STYLE) {
        let text = HSTRING::from(message);
        unsafe {
            MessageBoxW(None, &text, w!("BatteryLog updates"), flags);
        }
    }

    fn show_error(message: &str) {
        show_message(message, MB_SETFOREGROUND | MB_TOPMOST | MB_ICONERROR);
    }

    fn show_info(message: &str) {
        show_message(message, MB_SETFOREGROUND | MB_TOPMOST | MB_ICONINFORMATION);
    }

    fn response_status(request: &HttpHandle) -> Result<u32, String> {
        let mut status = 0u32;
        let mut length = std::mem::size_of::<u32>() as u32;
        unsafe {
            WinHttpQueryHeaders(
                request.0,
                WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                PCWSTR::null(),
                Some((&mut status as *mut u32).cast()),
                &mut length,
                null_mut(),
            )
            .map_err(|e| format!("Could not read GitHub's response: {e}"))?;
        }
        Ok(status)
    }

    /// WinHTTP uses Windows' TLS verification and proxy configuration.
    /// Redirects are disabled here: the API request must stay on api.github.com.
    fn fetch_release() -> Result<Vec<u8>, String> {
        unsafe {
            let session = HttpHandle::new(WinHttpOpen(
                w!("BatteryLog update check"),
                WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
                PCWSTR::null(),
                PCWSTR::null(),
                0,
            ))?;
            WinHttpSetTimeouts(session.0, 5_000, 5_000, 5_000, 5_000)
                .map_err(|e| format!("Could not configure network timeouts: {e}"))?;
            let connection =
                HttpHandle::new(WinHttpConnect(session.0, w!("api.github.com"), 443, 0))?;
            let request = HttpHandle::new(WinHttpOpenRequest(
                connection.0,
                w!("GET"),
                w!("/repos/AzaContrib/batterylog/releases/latest"),
                PCWSTR::null(),
                PCWSTR::null(),
                null(),
                WINHTTP_FLAG_SECURE,
            ))?;
            WinHttpSetOption(
                Some(request.0),
                WINHTTP_OPTION_REDIRECT_POLICY,
                Some(&WINHTTP_OPTION_REDIRECT_POLICY_NEVER.to_ne_bytes()),
            )
            .map_err(|e| format!("Could not configure the request: {e}"))?;
            let headers: Vec<u16> =
                "Accept: application/vnd.github+json\r\n".encode_utf16().collect();
            WinHttpSendRequest(request.0, Some(&headers), None, 0, 0, 0)
                .and_then(|_| WinHttpReceiveResponse(request.0, null_mut()))
                .map_err(|e| format!("Could not reach GitHub: {e}"))?;
            let status = response_status(&request)?;
            if status != 200 {
                return Err(format!(
                    "GitHub returned HTTP {status}. Please try again later."
                ));
            }
            let mut body = Vec::new();
            let mut buffer = [0u8; 4096];
            loop {
                let mut read = 0;
                WinHttpReadData(
                    request.0,
                    buffer.as_mut_ptr().cast(),
                    buffer.len() as u32,
                    &mut read,
                )
                .map_err(|e| format!("Could not read GitHub's response: {e}"))?;
                if read == 0 {
                    break;
                }
                if body.len() + read as usize > MAX_RELEASE_BYTES {
                    return Err("GitHub's release response was too large.".into());
                }
                body.extend_from_slice(&buffer[..read as usize]);
            }
            Ok(body)
        }
    }

    /// Download the dual-architecture installer from the rolling latest
    /// release. The URL redirects to GitHub's release-asset CDN; WinHTTP
    /// follows that over HTTPS while keeping normal certificate checks.
    fn download_installer() -> Result<PathBuf, String> {
        let directory = std::env::temp_dir().join("BatteryLog");
        std::fs::create_dir_all(&directory)
            .map_err(|e| format!("Could not create temporary directory: {e}"))?;
        let path = directory.join("batterylog-setup.exe");
        let _ = std::fs::remove_file(&path);
        let mut output = BufWriter::new(
            File::create(&path).map_err(|e| format!("Could not create temp file: {e}"))?,
        );
        let downloaded = (|| -> Result<u64, String> {
            unsafe {
                let session = HttpHandle::new(WinHttpOpen(
                    w!("BatteryLog updater"),
                    WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
                    PCWSTR::null(),
                    PCWSTR::null(),
                    0,
                ))?;
                WinHttpSetTimeouts(session.0, 5_000, 5_000, 5_000, 30_000)
                    .map_err(|e| format!("Could not configure network timeouts: {e}"))?;
                let connection =
                    HttpHandle::new(WinHttpConnect(session.0, w!("github.com"), 443, 0))?;
                let request = HttpHandle::new(WinHttpOpenRequest(
                    connection.0,
                    w!("GET"),
                    w!("/AzaContrib/batterylog/releases/latest/download/batterylog-setup.exe"),
                    PCWSTR::null(),
                    PCWSTR::null(),
                    null(),
                    WINHTTP_FLAG_SECURE,
                ))?;
                WinHttpSetOption(
                    Some(request.0),
                    WINHTTP_OPTION_REDIRECT_POLICY,
                    Some(&WINHTTP_OPTION_REDIRECT_POLICY_DISALLOW_HTTPS_TO_HTTP.to_ne_bytes()),
                )
                .map_err(|e| format!("Could not configure the request: {e}"))?;
                let headers: Vec<u16> = "Accept: application/octet-stream\r\n"
                    .encode_utf16()
                    .collect();
                WinHttpSendRequest(request.0, Some(&headers), None, 0, 0, 0)
                    .and_then(|_| WinHttpReceiveResponse(request.0, null_mut()))
                    .map_err(|e| format!("Could not reach GitHub: {e}"))?;
                let status = response_status(&request)?;
                if status != 200 {
                    return Err(format!("GitHub returned HTTP {status} for the installer."));
                }
                let mut buffer = [0u8; 64 * 1024];
                let mut total = 0u64;
                loop {
                    let mut read = 0u32;
                    WinHttpReadData(
                        request.0,
                        buffer.as_mut_ptr().cast(),
                        buffer.len() as u32,
                        &mut read,
                    )
                    .map_err(|e| format!("Installer download interrupted: {e}"))?;
                    if read == 0 {
                        break;
                    }
                    total += u64::from(read);
                    if total > MAX_INSTALLER_BYTES {
                        return Err("The downloaded installer is unexpectedly large.".into());
                    }
                    output
                        .write_all(&buffer[..read as usize])
                        .map_err(|e| format!("Could not write the installer: {e}"))?;
                }
                output
                    .flush()
                    .map_err(|e| format!("Could not finish writing the installer: {e}"))?;
                Ok(total)
            }
        })();
        let total = match downloaded {
            Ok(total) => total,
            Err(error) => {
                drop(output);
                let _ = std::fs::remove_file(&path);
                return Err(error);
            }
        };
        drop(output);
        let mut magic = [0u8; 2];
        let valid = total >= MIN_INSTALLER_BYTES
            && File::open(&path)
                .and_then(|mut f| f.read_exact(&mut magic))
                .is_ok()
            && &magic == b"MZ";
        if !valid {
            let _ = std::fs::remove_file(&path);
            return Err("The downloaded file is not a valid BatteryLog installer.".into());
        }
        Ok(path)
    }

    enum LaunchError {
        Cancelled,
        Failed(String),
    }

    /// Start the downloaded setup elevated (`runas`, silent `/S`) and wait
    /// for it. When setup runs normally it kills this old tray process and
    /// relaunches the new tray for the signed-in user. If the user cancels
    /// UAC or setup fails before replacing us, we return so the old tray
    /// can show the error and continue running.
    fn launch_installer(installer: &Path) -> Result<(), LaunchError> {
        let path_w: Vec<u16> = installer
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let mut info: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
        info.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
        info.fMask = SEE_MASK_NOCLOSEPROCESS;
        info.lpVerb = w!("runas");
        info.lpFile = PCWSTR(path_w.as_ptr());
        info.lpParameters = w!("/S");
        info.nShow = SW_HIDE.0;
        if let Err(error) = unsafe { ShellExecuteExW(&mut info) } {
            let code = error.code().0 as u32;
            if code & 0xFFFF == 1223 {
                return Err(LaunchError::Cancelled); // ERROR_CANCELLED (UAC declined)
            }
            return Err(LaunchError::Failed(format!(
                "Could not start the installer: {error}"
            )));
        }
        if info.hProcess.is_invalid() {
            return Err(LaunchError::Failed(
                "The installer did not start.".to_string(),
            ));
        }
        unsafe {
            WaitForSingleObject(info.hProcess, INFINITE);
            let mut code = 0u32;
            let exit_result = GetExitCodeProcess(info.hProcess, &mut code);
            let _ = CloseHandle(info.hProcess);
            exit_result
                .map_err(|e| LaunchError::Failed(format!("Could not read installer status: {e}")))?;
            if code != 0 {
                return Err(LaunchError::Failed(format!(
                    "The installer exited with code {code}."
                )));
            }
        }
        Ok(())
    }

    fn offer_install(message: &str) {
        let text = HSTRING::from(message);
        let answer = unsafe {
            MessageBoxW(
                None,
                &text,
                w!("BatteryLog updates"),
                MB_SETFOREGROUND | MB_TOPMOST | MB_ICONQUESTION | MB_YESNO,
            )
        };
        if answer != IDYES {
            return;
        }
        STATE.store(STATE_DOWNLOADING, Ordering::Release);
        let installer = match download_installer() {
            Ok(path) => path,
            Err(error) => {
                STATE.store(STATE_IDLE, Ordering::Release);
                show_error(&format!(
                    "Update failed.\n\nCould not download the installer:\n{error}"
                ));
                return;
            }
        };
        STATE.store(STATE_INSTALLING, Ordering::Release);
        match launch_installer(&installer) {
            Ok(()) => {}
            Err(LaunchError::Cancelled) => {}
            Err(LaunchError::Failed(error)) => {
                show_error(&format!("Update failed.\n\n{error}"));
            }
        }
    }

    fn run_update() {
        let result = fetch_release().and_then(|body| {
            compare_release(
                &body,
                env!("CARGO_PKG_VERSION"),
                option_env!("BATTERYLOG_BUILD_SHA"),
            )
        });
        match result {
            Ok(UpdateStatus::UpToDate(version)) => {
                show_info(&format!("BatteryLog v{version} is up to date."));
            }
            Ok(UpdateStatus::InstalledNewer(version)) => {
                show_info(&format!(
                    "The published version is v{version}. Your installed version, v{}, is newer.",
                    env!("CARGO_PKG_VERSION")
                ));
            }
            Ok(UpdateStatus::Available(version)) => offer_install(&format!(
                "BatteryLog v{version} is available (installed v{}).\n\nDownload and install it now? Windows will ask for administrator permission.",
                env!("CARGO_PKG_VERSION")
            )),
            Ok(UpdateStatus::DifferentBuild(version)) => offer_install(&format!(
                "A newer build of BatteryLog v{version} is published (this installation's build revision differs).\n\nDownload and install it now? Windows will ask for administrator permission."
            )),
            Ok(UpdateStatus::SameVersionUnknown(version)) => offer_install(&format!(
                "BatteryLog v{version} is published on GitHub. This build does not contain comparable release revision metadata, so the published build may differ.\n\nDownload and install it now? Windows will ask for administrator permission."
            )),
            Err(error) => show_error(&format!("Could not check for updates.\n\n{error}")),
        }
    }

    pub fn busy_label() -> Option<&'static str> {
        match STATE.load(Ordering::Acquire) {
            STATE_CHECKING => Some("Checking for updates…"),
            STATE_DOWNLOADING => Some("Downloading update…"),
            STATE_INSTALLING => Some("Installing update…"),
            _ => None,
        }
    }

    pub fn check_in_background() {
        if STATE
            .compare_exchange(
                STATE_IDLE,
                STATE_CHECKING,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_err()
        {
            return;
        }
        std::thread::spawn(|| {
            // ShellExecuteExW "runas" wants COM initialized on its caller.
            let com = unsafe { windows::Win32::System::Ole::OleInitialize(None) }.is_ok();
            run_update();
            if com {
                unsafe { windows::Win32::System::Ole::OleUninitialize() };
            }
            // Reached only when no installer took over (up to date, error,
            // declined prompt/UAC, or installer returned without killing us).
            STATE.store(STATE_IDLE, Ordering::Release);
        });
    }
}

#[cfg(all(windows, feature = "desktop"))]
pub use windows::{busy_label, check_in_background};

#[cfg(test)]
mod tests {
    use super::*;
    const LOCAL: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const OTHER: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

    fn rolling(version: &str, sha: &str) -> Vec<u8> {
        serde_json::json!({"tag_name":"latest", "name":format!("BatteryLog latest (v{version} @ {})", &sha[..7]), "target_commitish":sha, "draft":false, "prerelease":false}).to_string().into_bytes()
    }

    #[test]
    fn compares_published_versions_and_revisions() {
        assert_eq!(
            compare_release(&rolling("0.3.0", OTHER), "0.2.0", Some(LOCAL)).unwrap(),
            UpdateStatus::Available(Version::parse("0.3.0").unwrap())
        );
        assert_eq!(
            compare_release(&rolling("0.1.0", OTHER), "0.2.0", Some(LOCAL)).unwrap(),
            UpdateStatus::InstalledNewer(Version::parse("0.1.0").unwrap())
        );
        assert_eq!(
            compare_release(&rolling("0.2.0", LOCAL), "0.2.0", Some(LOCAL)).unwrap(),
            UpdateStatus::UpToDate(Version::parse("0.2.0").unwrap())
        );
        assert_eq!(
            compare_release(&rolling("0.2.0", OTHER), "0.2.0", Some(LOCAL)).unwrap(),
            UpdateStatus::DifferentBuild(Version::parse("0.2.0").unwrap())
        );
        assert_eq!(
            compare_release(&rolling("0.2.0", OTHER), "0.2.0", None).unwrap(),
            UpdateStatus::SameVersionUnknown(Version::parse("0.2.0").unwrap())
        );
    }

    #[test]
    fn handles_tags_bad_metadata_and_prereleases() {
        let tagged = br#"{"tag_name":"v1.2.3","name":null,"target_commitish":"main","draft":false,"prerelease":false}"#;
        assert_eq!(
            compare_release(tagged, "0.2.0", None).unwrap(),
            UpdateStatus::Available(Version::parse("1.2.3").unwrap())
        );
        assert!(compare_release(b"not json", "0.2.0", None).is_err());
        assert!(compare_release(
            br#"{"tag_name":"latest","name":"latest","draft":false,"prerelease":false}"#,
            "0.2.0",
            None
        )
        .is_err());
        assert!(compare_release(
            br#"{"tag_name":"v1.0.0-beta.1","draft":false,"prerelease":true}"#,
            "0.2.0",
            None
        )
        .is_err());
        assert_eq!(
            compare_release(
                &rolling("0.2.0", "main000000000000000000000000000000000000"),
                "0.2.0",
                Some(LOCAL)
            )
            .unwrap(),
            UpdateStatus::SameVersionUnknown(Version::parse("0.2.0").unwrap())
        );
    }
}
