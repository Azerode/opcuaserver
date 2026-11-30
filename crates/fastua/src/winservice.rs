//! Windows service mode: `fastua service install|uninstall|start|stop|status`
//! manage the service through the Service Control Manager, and
//! `fastua service run` is the command line the SCM starts.
//!
//! The service runs the same server as the console mode, with the options
//! given at install time. Its working directory is the folder of
//! `fastua.exe`, so relative paths (`config\machines`, `pki`, the log file)
//! resolve there, and it logs to `logs\fastua.log` unless `--log-file` is
//! given (a service has no console).

use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::Duration;
use windows_service::service::{
    ServiceAccess, ServiceAction, ServiceActionType, ServiceControl, ServiceControlAccept, ServiceErrorControl,
    ServiceExitCode, ServiceFailureActions, ServiceFailureResetPeriod, ServiceInfo, ServiceStartType, ServiceState,
    ServiceStatus, ServiceType,
};
use windows_service::service_control_handler::{self, ServiceControlHandlerResult, ServiceStatusHandle};
use windows_service::service_manager::{ServiceManager, ServiceManagerAccess};
use windows_service::{define_windows_service, service_dispatcher};

const DEFAULT_NAME: &str = "fastua";
const DISPLAY_NAME: &str = "fastua OPC UA server";
const DESCRIPTION: &str = "Ultra-light, ultra-fast OPC UA server (opc.tcp, default port 4840).";
/// Default log file of the service, relative to the folder of fastua.exe.
const DEFAULT_LOG: &str = r"logs\fastua.log";

const USAGE: &str = r"usage: fastua service <command> [--service-name NAME] [server options]

  install [server options]   register the service (automatic start, restarted on failure);
                             the server options are checked and stored in the service command line
  uninstall                  stop and remove the service
  start | stop | status      control or query the service
  --service-name NAME        service name (default: fastua), to install several instances

Run from an elevated (administrator) prompt. Relative paths in the server
options resolve against the folder of fastua.exe.";

fn fail(msg: String) -> ! {
    super::fail(msg)
}

/// Entry point of `fastua service ...`.
pub fn command(args: Vec<String>) {
    let mut it = args.into_iter();
    let Some(cmd) = it.next() else { fail(USAGE.into()) };
    let mut name = DEFAULT_NAME.to_string();
    let mut options = Vec::new();
    while let Some(a) = it.next() {
        if a == "--service-name" {
            name = it.next().unwrap_or_else(|| fail(format!("missing value for --service-name\n\n{USAGE}")));
        } else {
            options.push(a);
        }
    }
    if cmd != "install" && cmd != "run" && !options.is_empty() {
        fail(format!("'service {cmd}' takes no server options\n\n{USAGE}"));
    }
    let r = match cmd.as_str() {
        "install" => install(&name, options),
        "uninstall" => uninstall(&name),
        "start" => start(&name),
        "stop" => stop(&name),
        "status" => status(&name),
        "run" => run(name.clone(), options),
        "-h" | "--help" | "help" => {
            println!("{USAGE}");
            Ok(())
        }
        other => fail(format!("unknown service command '{other}'\n\n{USAGE}")),
    };
    if let Err(e) = r {
        fail(format!("service {cmd} {name}: {}", describe(&e)));
    }
}

fn describe(e: &windows_service::Error) -> String {
    match e {
        windows_service::Error::Winapi(io) => match io.raw_os_error() {
            Some(5) => format!("{io} (run from an elevated prompt)"),
            Some(1060) => "the service is not installed".into(),
            Some(1073) => "the service is already installed".into(),
            _ => io.to_string(),
        },
        other => other.to_string(),
    }
}

fn install(name: &str, options: Vec<String>) -> windows_service::Result<()> {
    // Same parser as the console mode: a typo fails now, not at boot.
    super::run(options.clone(), true);
    let exe = std::env::current_exe().map_err(windows_service::Error::Winapi)?;
    let mut launch: Vec<OsString> = vec!["service".into(), "run".into(), "--service-name".into(), name.into()];
    launch.extend(options.into_iter().map(OsString::from));
    let display_name = if name == DEFAULT_NAME { DISPLAY_NAME.to_string() } else { format!("{DISPLAY_NAME} ({name})") };
    let info = ServiceInfo {
        name: name.into(),
        display_name: display_name.into(),
        service_type: ServiceType::OWN_PROCESS,
        start_type: ServiceStartType::AutoStart,
        error_control: ServiceErrorControl::Normal,
        executable_path: exe,
        launch_arguments: launch,
        dependencies: vec![],
        account_name: None, // LocalSystem
        account_password: None,
    };
    let manager = ServiceManager::local_computer(
        None::<&str>,
        ServiceManagerAccess::CONNECT | ServiceManagerAccess::CREATE_SERVICE,
    )?;
    let service = manager.create_service(&info, ServiceAccess::CHANGE_CONFIG | ServiceAccess::START)?;
    service.set_description(DESCRIPTION)?;
    // Restart after 5 s, then 30 s, then every minute; the count resets
    // after a day without failure.
    let restart = |s| ServiceAction { action_type: ServiceActionType::Restart, delay: Duration::from_secs(s) };
    service.update_failure_actions(ServiceFailureActions {
        reset_period: ServiceFailureResetPeriod::After(Duration::from_secs(24 * 3600)),
        reboot_msg: None,
        command: None,
        actions: Some(vec![restart(5), restart(30), restart(60)]),
    })?;
    // Also restart when the server exits with an error (bad configuration
    // after an update, port taken...), not only on a crash.
    service.set_failure_actions_on_non_crash_failures(true)?;
    println!("service '{name}' installed (automatic start); start it with: fastua service start");
    Ok(())
}

fn open(name: &str, access: ServiceAccess) -> windows_service::Result<windows_service::service::Service> {
    let manager = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT)?;
    manager.open_service(name, access)
}

/// Waits up to 30 s for the service to reach `state`.
fn wait_for(service: &windows_service::service::Service, state: ServiceState) -> windows_service::Result<bool> {
    for _ in 0..300 {
        if service.query_status()?.current_state == state {
            return Ok(true);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Ok(false)
}

fn uninstall(name: &str) -> windows_service::Result<()> {
    let service = open(name, ServiceAccess::QUERY_STATUS | ServiceAccess::STOP | ServiceAccess::DELETE)?;
    if service.query_status()?.current_state != ServiceState::Stopped {
        service.stop()?;
        wait_for(&service, ServiceState::Stopped)?;
    }
    service.delete()?;
    println!("service '{name}' removed");
    Ok(())
}

fn start(name: &str) -> windows_service::Result<()> {
    let service = open(name, ServiceAccess::QUERY_STATUS | ServiceAccess::START)?;
    service.start::<&str>(&[])?;
    if wait_for(&service, ServiceState::Running)? {
        println!("service '{name}' running");
    } else {
        println!("service '{name}' did not report running within 30 s: see its log file");
    }
    Ok(())
}

fn stop(name: &str) -> windows_service::Result<()> {
    let service = open(name, ServiceAccess::QUERY_STATUS | ServiceAccess::STOP)?;
    service.stop()?;
    wait_for(&service, ServiceState::Stopped)?;
    println!("service '{name}' stopped");
    Ok(())
}

fn status(name: &str) -> windows_service::Result<()> {
    let service = open(name, ServiceAccess::QUERY_STATUS)?;
    let s = service.query_status()?;
    let state = match s.current_state {
        ServiceState::Stopped => "stopped",
        ServiceState::StartPending => "starting",
        ServiceState::StopPending => "stopping",
        ServiceState::Running => "running",
        ServiceState::ContinuePending => "resuming",
        ServiceState::PausePending => "pausing",
        ServiceState::Paused => "paused",
    };
    match s.process_id {
        Some(pid) => println!("{name}: {state} (pid {pid})"),
        None => println!("{name}: {state}"),
    }
    Ok(())
}

/// Server options of `service run`, handed from the dispatcher thread to the
/// service main function.
static OPTIONS: OnceLock<(String, Vec<String>)> = OnceLock::new();
static STATUS: OnceLock<ServiceStatusHandle> = OnceLock::new();

define_windows_service!(ffi_service_main, service_main);

/// `fastua service run`: the command line registered in the SCM.
fn run(name: String, options: Vec<String>) -> windows_service::Result<()> {
    // A service starts in C:\Windows\System32: work beside the executable.
    if let Some(dir) = std::env::current_exe().ok().and_then(|p| p.parent().map(PathBuf::from)) {
        let _ = std::env::set_current_dir(dir);
    }
    // Open the log before anything can fail (`run` opening it again is a
    // no-op).
    let log = options.iter().position(|o| o == "--log-file").and_then(|i| options.get(i + 1));
    let log = PathBuf::from(log.map_or(DEFAULT_LOG, String::as_str));
    if let Err(e) = fastua::logging::to_file(&log) {
        fail(format!("cannot open log file {}: {e}", log.display()));
    }
    let _ = OPTIONS.set((name.clone(), options));
    // Blocks until the service stops; fails when not started by the SCM.
    service_dispatcher::start(&name, ffi_service_main)
}

fn report(state: ServiceState, exit: u32) {
    let Some(h) = STATUS.get() else { return };
    let _ = h.set_service_status(ServiceStatus {
        service_type: ServiceType::OWN_PROCESS,
        current_state: state,
        controls_accepted: if state == ServiceState::Running {
            ServiceControlAccept::STOP | ServiceControlAccept::SHUTDOWN
        } else {
            ServiceControlAccept::empty()
        },
        exit_code: ServiceExitCode::Win32(exit),
        checkpoint: 0,
        wait_hint: Duration::from_secs(5),
        process_id: None,
    });
}

fn service_main(_start_args: Vec<OsString>) {
    let Some((name, options)) = OPTIONS.get() else { return };
    // The handler must return promptly (the SCM waits for its answer): it
    // only signals this thread, which reports the stop.
    let (stop_tx, stop_rx) = std::sync::mpsc::channel();
    let handler = move |control| match control {
        ServiceControl::Stop | ServiceControl::Shutdown => {
            let _ = stop_tx.send(());
            ServiceControlHandlerResult::NoError
        }
        ServiceControl::Interrogate => ServiceControlHandlerResult::NoError,
        _ => ServiceControlHandlerResult::NotImplemented,
    };
    let Ok(h) = service_control_handler::register(name, handler) else { return };
    let _ = STATUS.set(h);
    // panic = "abort" in release: log the message before the process dies,
    // the service has no stderr.
    std::panic::set_hook(Box::new(|p| fastua::log!("panic: {p}")));
    report(ServiceState::Running, 0);
    fastua::log!("service '{name}' starting");
    // The server never returns; on a fatal error it exits with code 2 and
    // the SCM applies the restart policy set at install time.
    let options = options.clone();
    std::thread::spawn(move || super::run(options, false));
    let _ = stop_rx.recv();
    fastua::log!("stopping (service control request)");
    report(ServiceState::StopPending, 0);
    report(ServiceState::Stopped, 0);
    // Returning ends the dispatcher, then main: the process exits with the
    // server threads.
}
