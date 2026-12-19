//! User-initiated release checks. The logger and tray make no update
//! requests in the background; the installer is never downloaded or run.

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
    use std::ptr::{null, null_mut};
    use std::sync::atomic::{AtomicBool, Ordering};
    use windows::core::{w, Error, HSTRING, PCWSTR};
    use windows::Win32::Networking::WinHttp::{
        WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest, WinHttpQueryHeaders,
        WinHttpReadData, WinHttpReceiveResponse, WinHttpSendRequest, WinHttpSetOption,
        WinHttpSetTimeouts, WINHTTP_ACCESS_TYPE_DEFAULT_PROXY, WINHTTP_FLAG_SECURE,
        WINHTTP_OPTION_REDIRECT_POLICY, WINHTTP_OPTION_REDIRECT_POLICY_NEVER,
        WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE,
    };
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::{
        MessageBoxW, IDYES, MB_ICONERROR, MB_ICONINFORMATION, MB_SETFOREGROUND, MB_YESNO, SW_SHOW,
    };

    const MAX_RESPONSE_BYTES: usize = 64 * 1024;
    static CHECKING: AtomicBool = AtomicBool::new(false);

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

    /// WinHTTP uses Windows' TLS verification and proxy configuration.
    /// Redirects are disabled: the request must stay on api.github.com.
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
            let headers: Vec<u16> = "Accept: application/vnd.github+json\r\n"
                .encode_utf16()
                .collect();
            WinHttpSendRequest(request.0, Some(&headers), None, 0, 0, 0)
                .and_then(|_| WinHttpReceiveResponse(request.0, null_mut()))
                .map_err(|e| format!("Could not reach GitHub: {e}"))?;
            let mut status = 0u32;
            let mut len = std::mem::size_of::<u32>() as u32;
            WinHttpQueryHeaders(
                request.0,
                WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                PCWSTR::null(),
                Some((&mut status as *mut u32).cast()),
                &mut len,
                null_mut(),
            )
            .map_err(|e| format!("Could not read GitHub's response: {e}"))?;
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
                if body.len() + read as usize > MAX_RESPONSE_BYTES {
                    return Err("GitHub's release response was too large.".into());
                }
                body.extend_from_slice(&buffer[..read as usize]);
            }
            Ok(body)
        }
    }

    fn show_result(result: Result<UpdateStatus, String>) {
        let failed = result.is_err();
        let (message, offer_download) = match result {
            Ok(UpdateStatus::Available(version)) => (
                format!("BatteryLog v{version} is available. You have v{}.\n\nOpen the official download page?", env!("CARGO_PKG_VERSION")), true),
            Ok(UpdateStatus::DifferentBuild(version)) => (
                format!("A different build of BatteryLog v{version} is published on GitHub.\n\nOpen the official download page?"), true),
            Ok(UpdateStatus::SameVersionUnknown(version)) => (
                format!("The published version is v{version}, the same as this installation. This build does not contain a comparable release revision, so it may differ from the published build.\n\nOpen the official download page?"), true),
            Ok(UpdateStatus::UpToDate(version)) => (format!("BatteryLog v{version} is up to date."), false),
            Ok(UpdateStatus::InstalledNewer(version)) => (
                format!("The published version is v{version}. Your installed version, v{}, is newer.", env!("CARGO_PKG_VERSION")), false),
            Err(error) => (format!("Could not check for updates.\n\n{error}"), false),
        };
        let title = w!("BatteryLog updates");
        let text = HSTRING::from(message);
        let icon = if failed {
            MB_ICONERROR
        } else {
            MB_ICONINFORMATION
        };
        let flags = MB_SETFOREGROUND
            | icon
            | if offer_download {
                MB_YESNO
            } else {
                Default::default()
            };
        let choice = unsafe { MessageBoxW(None, &text, title, flags) };
        if offer_download && choice == IDYES {
            let opened = unsafe {
                ShellExecuteW(
                    None,
                    w!("open"),
                    w!("https://github.com/AzaContrib/batterylog/releases/latest"),
                    PCWSTR::null(),
                    PCWSTR::null(),
                    SW_SHOW,
                )
            };
            if opened.0 as usize <= 32 {
                unsafe {
                    MessageBoxW(None, w!("Could not open the browser. Visit https://github.com/AzaContrib/batterylog/releases/latest"), title, MB_SETFOREGROUND | MB_ICONERROR);
                }
            }
        }
    }

    pub fn is_checking() -> bool {
        CHECKING.load(Ordering::Acquire)
    }

    pub fn check_in_background() {
        if CHECKING.swap(true, Ordering::AcqRel) {
            return;
        }
        std::thread::spawn(|| {
            let result = fetch_release().and_then(|body| {
                compare_release(
                    &body,
                    env!("CARGO_PKG_VERSION"),
                    option_env!("BATTERYLOG_BUILD_SHA"),
                )
            });
            show_result(result);
            CHECKING.store(false, Ordering::Release);
        });
    }
}

#[cfg(all(windows, feature = "desktop"))]
pub use windows::{check_in_background, is_checking};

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
