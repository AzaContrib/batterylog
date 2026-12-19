//! Windows service host (compiled only on Windows).
//!
//! The worker loop parks on a condvar between samples -- one
//! `wait_timeout(interval)` per minute, zero CPU, and stop/resume
//! notifications wake it instantly instead of a polling loop.

use crate::config::Config;
use crate::{run_loop, StopSignal};
use std::ffi::OsString;
use std::sync::Arc;
use std::time::Duration;
use windows_service::{
    define_windows_service,
    service::{
        ServiceAccess, ServiceControl, ServiceControlAccept, ServiceErrorControl, ServiceExitCode,
        ServiceInfo, ServiceStartType, ServiceState, ServiceStatus, ServiceType,
    },
    service_control_handler::{self, ServiceControlHandlerResult},
    service_dispatcher,
    service_manager::{ServiceManager, ServiceManagerAccess},
    Result as SvcResult,
};

pub const SERVICE_NAME: &str = "BatteryLog";
const SERVICE_TYPE: ServiceType = ServiceType::OWN_PROCESS;

define_windows_service!(ffi_service_main, service_main);

/// Blocking entry point, called when the binary is launched by the
/// Service Control Manager with the `__service` argument.
pub fn entry() -> SvcResult<()> {
    service_dispatcher::start(SERVICE_NAME, ffi_service_main)
}

fn service_main(_arguments: Vec<OsString>) {
    if let Err(e) = run_service() {
        crate::log_error_to_default(&format!("service failed: {e:?}"));
    }
}

fn set_status(
    handle: &service_control_handler::ServiceStatusHandle,
    state: ServiceState,
    controls: ServiceControlAccept,
    exit_code: ServiceExitCode,
    checkpoint: u32,
    wait_hint: Duration,
) -> SvcResult<()> {
    handle.set_service_status(ServiceStatus {
        service_type: SERVICE_TYPE,
        current_state: state,
        controls_accepted: controls,
        exit_code,
        checkpoint,
        wait_hint,
        process_id: None,
    })
}

fn run_service() -> SvcResult<()> {
    let stop = Arc::new(StopSignal::new());
    let stop_for_handler = Arc::clone(&stop);
    let event_handler = move |event| -> ServiceControlHandlerResult {
        use windows_service::service::PowerEventParam;
        match event {
            ServiceControl::Stop | ServiceControl::Shutdown => {
                stop_for_handler.stop();
            }
            // Wake immediately to log the AC/power transition and to
            // roll/seal days crossed while suspended.
            ServiceControl::PowerEvent(
                PowerEventParam::ResumeAutomatic
                | PowerEventParam::ResumeSuspend
                | PowerEventParam::ResumeCritical
                | PowerEventParam::PowerStatusChange,
            ) => stop_for_handler.wake(),
            _ => {}
        }
        ServiceControlHandlerResult::NoError
    };
    let status_handle = service_control_handler::register(SERVICE_NAME, event_handler)?;
    set_status(
        &status_handle,
        ServiceState::StartPending,
        ServiceControlAccept::empty(),
        ServiceExitCode::Win32(0),
        1,
        Duration::from_secs(5),
    )?;

    let cfg = match Config::load(None) {
        Ok(c) => c,
        Err(e) => {
            crate::log_error_to_default(&format!("bad configuration: {e}"));
            let _ = set_status(
                &status_handle,
                ServiceState::Stopped,
                ServiceControlAccept::empty(),
                ServiceExitCode::Win32(1),
                0,
                Duration::default(),
            );
            return Ok(());
        }
    };

    set_status(
        &status_handle,
        ServiceState::Running,
        ServiceControlAccept::STOP
            | ServiceControlAccept::SHUTDOWN
            | ServiceControlAccept::POWER_EVENT,
        ServiceExitCode::Win32(0),
        0,
        Duration::from_secs(cfg.interval_secs.min(30)),
    )?;

    run_loop(&cfg, &stop);

    set_status(
        &status_handle,
        ServiceState::Stopped,
        ServiceControlAccept::empty(),
        ServiceExitCode::Win32(0),
        0,
        Duration::default(),
    )
}

// --- Install / control commands (invoked from an elevated shell) ---

fn manager(access: ServiceManagerAccess) -> Result<ServiceManager, String> {
    ServiceManager::local_computer(None::<&str>, access).map_err(|e| e.to_string())
}

pub fn install() -> Result<String, String> {
    // Pre-create the data dir + a sample config so the service
    // (LocalSystem) never has to create files in a user-owned path
    // and the user has a config file to edit.
    let data_dir = crate::config::default_data_dir();
    let _ = std::fs::create_dir_all(&data_dir);
    let sample = data_dir.join("batterylog.toml");
    if !sample.exists() {
        let _ = std::fs::write(&sample, crate::config::SAMPLE_CONFIG);
    }
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let mgr = manager(
        ServiceManagerAccess::CONNECT | ServiceManagerAccess::CREATE_SERVICE,
    )?;
    let info = ServiceInfo {
        name: OsString::from(SERVICE_NAME),
        display_name: OsString::from("BatteryLog (battery history logger)"),
        service_type: SERVICE_TYPE,
        start_type: ServiceStartType::AutoStart,
        error_control: ServiceErrorControl::Normal,
        executable_path: exe,
        launch_arguments: vec![OsString::from("__service")],
        dependencies: vec![],
        account_name: None, // LocalSystem
        account_password: None,
    };
    let service = mgr.create_service(&info, ServiceAccess::CHANGE_CONFIG).map_err(|e| {
        let detail = match &e {
            windows_service::Error::Winapi(ioe) => format!(
                "OS error {} ({ioe})",
                ioe.raw_os_error().map(|c| c.to_string()).unwrap_or_else(|| "?".into())
            ),
            other => other.to_string(),
        };
        format!(
            "create_service failed (run elevated?): {detail}. \
             If a previous BatteryLog service is still being removed, \
             wait a few seconds (or reboot) and retry."
        )
    })?;
    service
        .set_description("Logs battery level to daily CSV in %ProgramData%\\BatteryLog, sealing each finished UTC day as .csv.zst. One ADC-free API sample per minute; no polling.")
        .map_err(|e| e.to_string())?;
    Ok(format!(
        "service {SERVICE_NAME} installed (auto-start, LocalSystem)"
    ))
}

pub fn uninstall() -> Result<String, String> {
    let mgr = manager(ServiceManagerAccess::CONNECT)?;
    let service = mgr
        .open_service(
            SERVICE_NAME,
            ServiceAccess::QUERY_STATUS | ServiceAccess::STOP | ServiceAccess::DELETE,
        )
        .map_err(|e| e.to_string())?;
    // Stop first and wait for the service to actually stop, *then*
    // delete. Deleting a still-running service only marks it for
    // deletion: the name stays taken (ERROR_SERVICE_MARKED_FOR_DELETE
    // for any immediate re-create, e.g. installer upgrades) until
    // the process exits and every handle closes.
    let _ = service.stop();
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        match service.query_status() {
            Ok(s) if s.current_state == ServiceState::Stopped => break,
            Ok(_) if std::time::Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(200));
            }
            _ => break, // stopped, gone, or timed out: delete best-effort below
        }
    }
    service.delete().map_err(|e| e.to_string())?;
    Ok(format!(
        "service {SERVICE_NAME} deleted (logs in the data directory are kept)"
    ))
}

pub fn start() -> Result<String, String> {
    let mgr = manager(ServiceManagerAccess::CONNECT)?;
    let service = mgr
        .open_service(SERVICE_NAME, ServiceAccess::START | ServiceAccess::QUERY_STATUS)
        .map_err(|e| e.to_string())?;
    let no_args: Vec<OsString> = Vec::new();
    service.start(&no_args).map_err(|e| e.to_string())?;
    Ok(format!("service {SERVICE_NAME} started"))
}

pub fn stop() -> Result<String, String> {
    let mgr = manager(ServiceManagerAccess::CONNECT)?;
    let service = mgr
        .open_service(SERVICE_NAME, ServiceAccess::STOP | ServiceAccess::QUERY_STATUS)
        .map_err(|e| e.to_string())?;
    service.stop().map_err(|e| e.to_string())?;
    Ok(format!("service {SERVICE_NAME} stopped"))
}

pub fn state() -> Result<ServiceState, String> {
    let mgr = manager(ServiceManagerAccess::CONNECT)?;
    let service = mgr
        .open_service(SERVICE_NAME, ServiceAccess::QUERY_STATUS)
        .map_err(|e| e.to_string())?;
    service
        .query_status()
        .map(|s| s.current_state)
        .map_err(|e| e.to_string())
}

pub fn status() -> Result<String, String> {
    let mgr = manager(ServiceManagerAccess::CONNECT)?;
    let service = mgr
        .open_service(SERVICE_NAME, ServiceAccess::QUERY_STATUS)
        .map_err(|e| format!("{SERVICE_NAME} not installed or not queryable: {e}"))?;
    let s = service.query_status().map_err(|e| e.to_string())?;
    Ok(format!(
        "{SERVICE_NAME}: state={:?} checkpoint={} wait_hint={:?}",
        s.current_state, s.checkpoint, s.wait_hint
    ))
}
