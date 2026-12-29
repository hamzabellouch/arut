/*
 * Copyright (C) 2017 Tkno
 *
 * Licensed under the Apache License, Version 2.0 (the "License");
 * you may not use this file except in compliance with the License.
 * You may obtain a copy of the License at
 *
 *     http://www.apache.org/licenses/LICENSE-2.0
 *
 * Unless required by applicable law or agreed to in writing, software
 * distributed under the License is distributed on an "AS IS" BASIS,
 * WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
 * See the License for the specific language governing permissions and
 * limitations under the License.
 */

extern crate chrono;
extern crate ctrlc;
#[macro_use]
extern crate log;
extern crate relaylib;

mod adb_monitor;
mod cli_args;
mod execution_error;
mod logger;

use crate::adb_monitor::{AdbMonitor, AdbMonitorCallback};
use crate::cli_args::CommandLineArguments;
use crate::execution_error::{Cmd, CommandExecutionError, ProcessIoError, ProcessStatusError};
use std::env;
use std::process::{self, exit};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

const TAG: &str = "Main";
const REQUIRED_APK_VERSION_CODE: &str = "11";
const VERSION: &str = env!("CARGO_PKG_VERSION");

static ACTIVE_STATS: OnceLock<Arc<relaylib::RelayStats>> = OnceLock::new();

#[inline]
fn exe_dir() -> Option<std::path::PathBuf> {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(std::path::Path::to_path_buf))
}

#[inline]
fn get_adb_path() -> String {
    if let Some(env_adb) = std::env::var_os("ADB") {
        env_adb.into_string().expect("invalid ADB value")
    } else if std::path::Path::new("adb.exe").exists() {
        "adb.exe".to_string()
    } else if std::path::Path::new("adb").exists() {
        "./adb".to_string()
    } else if let Some(dir) = exe_dir() {
        let win = dir.join("adb.exe");
        if win.exists() {
            return win.to_string_lossy().into_owned();
        }
        let unix = dir.join("adb");
        if unix.exists() {
            return unix.to_string_lossy().into_owned();
        }
        "adb".to_string()
    } else {
        "adb".to_string()
    }
}

#[inline]
fn get_apk_path() -> String {
    if let Some(env_apk) = std::env::var_os("ARUT_APK")
        .or_else(|| std::env::var_os("ARE_APK"))
        .or_else(|| std::env::var_os("GNIREHTET_APK"))
    {
        env_apk.into_string().expect("invalid APK path value")
    } else if std::path::Path::new("arut.apk").exists() {
        "arut.apk".to_string()
    } else if std::path::Path::new("app/build/outputs/apk/debug/arut-debug.apk").exists() {
        "app/build/outputs/apk/debug/arut-debug.apk".to_string()
    } else if let Some(dir) = exe_dir() {
        let bundled = dir.join("arut.apk");
        if bundled.exists() {
            return bundled.to_string_lossy().into_owned();
        }
        "arut.apk".to_string()
    } else {
        "arut.apk".to_string()
    }
}

const COMMANDS: &[&dyn Command] = &[
    &InstallCommand,
    &UninstallCommand,
    &ReinstallCommand,
    &RunCommand,
    &AutorunCommand,
    &StartCommand,
    &AutostartCommand,
    &StopCommand,
    &RestartCommand,
    &TunnelCommand,
    &RelayCommand,
];

trait Command {
    fn command(&self) -> &'static str;
    fn accepted_parameters(&self) -> u8;
    fn description(&self) -> &'static str;
    fn execute(&self, args: &CommandLineArguments) -> Result<(), CommandExecutionError>;
}

struct InstallCommand;
struct UninstallCommand;
struct ReinstallCommand;
struct RunCommand;
struct AutorunCommand;
struct StartCommand;
struct AutostartCommand;
struct StopCommand;
struct RestartCommand;
struct TunnelCommand;
struct RelayCommand;

impl Command for InstallCommand {
    fn command(&self) -> &'static str {
        "install"
    }

    fn accepted_parameters(&self) -> u8 {
        cli_args::PARAM_SERIAL
    }

    fn description(&self) -> &'static str {
        "Install the client on the Android device and exit.\n\
         If several devices are connected via adb, then serial must be\n\
         specified."
    }

    fn execute(&self, args: &CommandLineArguments) -> Result<(), CommandExecutionError> {
        cmd_install(args.serial())
    }
}

impl Command for UninstallCommand {
    fn command(&self) -> &'static str {
        "uninstall"
    }

    fn accepted_parameters(&self) -> u8 {
        cli_args::PARAM_SERIAL
    }

    fn description(&self) -> &'static str {
        "Uninstall the client from the Android device and exit.\n\
         If several devices are connected via adb, then serial must be\n\
         specified."
    }

    fn execute(&self, args: &CommandLineArguments) -> Result<(), CommandExecutionError> {
        cmd_uninstall(args.serial())
    }
}

impl Command for ReinstallCommand {
    fn command(&self) -> &'static str {
        "reinstall"
    }

    fn accepted_parameters(&self) -> u8 {
        cli_args::PARAM_SERIAL
    }

    fn description(&self) -> &'static str {
        "Uninstall then install."
    }

    fn execute(&self, args: &CommandLineArguments) -> Result<(), CommandExecutionError> {
        cmd_reinstall(args.serial())
    }
}

impl Command for RunCommand {
    fn command(&self) -> &'static str {
        "run"
    }

    fn accepted_parameters(&self) -> u8 {
        cli_args::PARAM_SERIAL
            | cli_args::PARAM_DNS_SERVERS
            | cli_args::PARAM_ROUTES
            | cli_args::PARAM_PORT
    }

    fn description(&self) -> &'static str {
        "Enable reverse tethering for exactly one device:\n  \
         - install the client if necessary;\n  \
         - start the client;\n  \
         - start the relay server;\n  \
         - on Ctrl+C, stop both the relay server and the client."
    }

    fn execute(&self, args: &CommandLineArguments) -> Result<(), CommandExecutionError> {
        cmd_run(
            args.serial(),
            args.dns_servers(),
            args.routes(),
            args.port(),
        )
    }
}

impl Command for AutorunCommand {
    fn command(&self) -> &'static str {
        "autorun"
    }

    fn accepted_parameters(&self) -> u8 {
        cli_args::PARAM_DNS_SERVERS | cli_args::PARAM_ROUTES | cli_args::PARAM_PORT
    }

    fn description(&self) -> &'static str {
        "Enable reverse tethering for all devices:\n  \
         - monitor devices and start clients (autostart);\n  \
         - start the relay server."
    }

    fn execute(&self, args: &CommandLineArguments) -> Result<(), CommandExecutionError> {
        cmd_autorun(args.dns_servers(), args.routes(), args.port())
    }
}

impl Command for StartCommand {
    fn command(&self) -> &'static str {
        "start"
    }

    fn accepted_parameters(&self) -> u8 {
        cli_args::PARAM_SERIAL
            | cli_args::PARAM_DNS_SERVERS
            | cli_args::PARAM_ROUTES
            | cli_args::PARAM_PORT
    }

    fn description(&self) -> &'static str {
        "Start a client on the Android device and exit.\n\
         If several devices are connected via adb, then serial must be\n\
         specified.\n\
         If -d is given, then make the Android device use the specified\n\
         DNS server(s). Otherwise, use 8.8.8.8 (Google public DNS).\n\
         If -r is given, then only reverse tether the specified routes.\n\
         Otherwise, use 0.0.0.0/0 (redirect the whole traffic).\n\
         If -p is given, then make the relay server listen on the specified\n\
         port. Otherwise, use port 26074.\n\
         If the client is already started, then do nothing, and ignore\n\
         the other parameters.\n\
         10.0.2.2 is mapped to the host 'localhost'."
    }

    fn execute(&self, args: &CommandLineArguments) -> Result<(), CommandExecutionError> {
        cmd_start(
            args.serial(),
            args.dns_servers(),
            args.routes(),
            args.port(),
        )
    }
}

impl Command for AutostartCommand {
    fn command(&self) -> &'static str {
        "autostart"
    }

    fn accepted_parameters(&self) -> u8 {
        cli_args::PARAM_DNS_SERVERS | cli_args::PARAM_ROUTES | cli_args::PARAM_PORT
    }

    fn description(&self) -> &'static str {
        "Listen for device connexions and start a client on every detected\n\
         device.\n\
         Accept the same parameters as the start command (excluding the\n\
         serial, which will be taken from the detected device)."
    }

    fn execute(&self, args: &CommandLineArguments) -> Result<(), CommandExecutionError> {
        cmd_autostart(args.dns_servers(), args.routes(), args.port())
    }
}

impl Command for StopCommand {
    fn command(&self) -> &'static str {
        "stop"
    }

    fn accepted_parameters(&self) -> u8 {
        cli_args::PARAM_SERIAL
    }

    fn description(&self) -> &'static str {
        "Stop the client on the Android device and exit.\n\
         If several devices are connected via adb, then serial must be\n\
         specified."
    }

    fn execute(&self, args: &CommandLineArguments) -> Result<(), CommandExecutionError> {
        cmd_stop(args.serial())
    }
}

impl Command for RestartCommand {
    fn command(&self) -> &'static str {
        "restart"
    }

    fn accepted_parameters(&self) -> u8 {
        cli_args::PARAM_SERIAL
            | cli_args::PARAM_DNS_SERVERS
            | cli_args::PARAM_ROUTES
            | cli_args::PARAM_PORT
    }

    fn description(&self) -> &'static str {
        "Stop then start."
    }

    fn execute(&self, args: &CommandLineArguments) -> Result<(), CommandExecutionError> {
        cmd_stop(args.serial())?;
        cmd_start(
            args.serial(),
            args.dns_servers(),
            args.routes(),
            args.port(),
        )?;
        Ok(())
    }
}

impl Command for TunnelCommand {
    fn command(&self) -> &'static str {
        "tunnel"
    }

    fn accepted_parameters(&self) -> u8 {
        cli_args::PARAM_SERIAL | cli_args::PARAM_PORT
    }

    fn description(&self) -> &'static str {
        "Set up the 'adb reverse' tunnel.\n\
         If a device is unplugged then plugged back while ARUT is\n\
         active, resetting the tunnel is sufficient to get the\n\
         connection back."
    }

    fn execute(&self, args: &CommandLineArguments) -> Result<(), CommandExecutionError> {
        cmd_tunnel(args.serial(), args.port())
    }
}

impl Command for RelayCommand {
    fn command(&self) -> &'static str {
        "relay"
    }

    fn accepted_parameters(&self) -> u8 {
        cli_args::PARAM_NONE | cli_args::PARAM_PORT
    }

    fn description(&self) -> &'static str {
        "Start the relay server in the current terminal."
    }

    fn execute(&self, args: &CommandLineArguments) -> Result<(), CommandExecutionError> {
        cmd_relay(args.port())?;
        Ok(())
    }
}

fn is_incompatible_install_error(output: &str) -> bool {
    output.contains("INSTALL_FAILED_UPDATE_INCOMPATIBLE")
        || output.contains("INSTALL_FAILED_VERSION_DOWNGRADE")
        || output.contains("INSTALL_FAILED_SHARED_USER_INCOMPATIBLE")
        || output.contains("INSTALL_FAILED_DUPLICATE_PERMISSION")
}

fn cmd_install(serial: Option<&str>) -> Result<(), CommandExecutionError> {
    info!(target: TAG, "Installing ARUT client...");
    let apk_path = get_apk_path();
    let args = create_adb_args(serial, vec!["install".into(), "-r".into(), apk_path.clone()]);
    let adb = get_adb_path();
    debug!(target: TAG, "Execute: {:?} {:?}", adb, args);
    match process::Command::new(&adb).args(&args[..]).output() {
        Ok(output) => {
            if logger::is_verbose() {
                use std::io::Write;
                let _ = std::io::stdout().write_all(&output.stdout);
                let _ = std::io::stderr().write_all(&output.stderr);
            }
            if output.status.success() {
                return Ok(());
            }
            let combined = format!(
                "{}\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            if !logger::is_verbose() && !combined.trim().is_empty() {
                warn!(target: TAG, "{}", combined.trim());
            }
            if is_incompatible_install_error(&combined) {
                warn!(
                    target: TAG,
                    "Existing ARUT client is incompatible (signature mismatch or downgrade); uninstalling and reinstalling..."
                );
                cmd_uninstall(serial)?;
                return exec_adb(serial, vec!["install".into(), "-r".into(), apk_path]);
            }
            let cmd = Cmd::new(adb, args);
            Err(ProcessStatusError::new(cmd, output.status).into())
        }
        Err(err) => {
            let cmd = Cmd::new(adb, args);
            Err(ProcessIoError::new(cmd, err).into())
        }
    }
}

fn cmd_uninstall(serial: Option<&str>) -> Result<(), CommandExecutionError> {
    info!(target: TAG, "Uninstalling ARUT client...");
    exec_adb(serial, vec!["uninstall", "com.tkno.arut"])
}

fn cmd_reinstall(serial: Option<&str>) -> Result<(), CommandExecutionError> {
    cmd_uninstall(serial)?;
    cmd_install(serial)?;
    Ok(())
}

struct RunDeviceWatcher {
    target_serial: Option<String>,
    active_serial: Mutex<Option<String>>,
    saw_initial: Mutex<bool>,
    dns_servers: Option<String>,
    routes: Option<String>,
    port: u16,
}

impl AdbMonitorCallback for RunDeviceWatcher {
    fn on_new_device_connected(&self, serial: &str) {
        let should_start = if let Some(ref target) = self.target_serial {
            serial == target
        } else {
            let mut active = self.active_serial.lock().unwrap();
            if active.is_none() {
                *active = Some(serial.to_string());
                true
            } else {
                false
            }
        };
        if !should_start {
            return;
        }
        let mut saw_initial = self.saw_initial.lock().unwrap();
        if let Some(stats) = ACTIVE_STATS.get() {
            stats.set_device(Some(serial.to_string()));
            if *saw_initial {
                stats.set_phase(relaylib::StatusPhase::Reconnecting);
            }
        }
        if *saw_initial {
            info!(
                target: TAG,
                "Device {} reconnected; restoring tunnel and client...",
                serial
            );
        } else {
            *saw_initial = true;
        }
        async_start(
            Some(serial),
            self.dns_servers.as_deref(),
            self.routes.as_deref(),
            self.port,
        );
    }

    fn on_device_disconnected(&self, serial: &str) {
        let mut active = self.active_serial.lock().unwrap();
        if active.as_deref() == Some(serial) {
            *active = None;
        }
    }
}

fn cmd_run(
    serial: Option<&str>,
    dns_servers: Option<&str>,
    routes: Option<&str>,
    port: u16,
) -> Result<(), CommandExecutionError> {
    let target_serial = serial.map(String::from);
    let watch_dns_servers = dns_servers.map(String::from);
    let watch_routes = routes.map(String::from);
    let adb_path = get_adb_path();
    let stats = ACTIVE_STATS
        .get_or_init(|| Arc::new(relaylib::RelayStats::new(port)))
        .clone();
    if let Some(s) = serial {
        stats.set_device(Some(s.to_string()));
    }
    let _ = logger::enable_status_display();

    // Monitor device connect/disconnect so unplugging and replugging USB automatically
    // re-establishes the adb reverse tunnel and restarts the client if needed.
    thread::spawn(move || {
        let watcher = RunDeviceWatcher {
            target_serial,
            active_serial: Mutex::new(None),
            saw_initial: Mutex::new(false),
            dns_servers: watch_dns_servers,
            routes: watch_routes,
            port,
        };
        let mut adb_monitor = AdbMonitor::new(adb_path, Box::new(watcher));
        adb_monitor.monitor();
    });

    let ctrlc_serial = serial.map(String::from);
    ctrlc::set_handler(move || {
        logger::finish_status();
        info!(target: TAG, "Interrupted");

        let serial = ctrlc_serial.as_deref();
        if let Err(err) = cmd_stop(serial) {
            error!(target: TAG, "Cannot stop client: {}", err);
        }

        exit(0);
    })
    .expect("Error setting Ctrl-C handler");

    cmd_relay(port)
}

fn cmd_autorun(
    dns_servers: Option<&str>,
    routes: Option<&str>,
    port: u16,
) -> Result<(), CommandExecutionError> {
    {
        let autostart_dns_servers = dns_servers.map(String::from);
        let autostart_routes = routes.map(String::from);
        thread::spawn(move || {
            let dns_servers = autostart_dns_servers.as_ref().map(String::as_ref);
            let routes = autostart_routes.as_ref().map(String::as_ref);
            if let Err(err) = cmd_autostart(dns_servers, routes, port) {
                error!(target: TAG, "Cannot auto start clients: {}", err);
            }
        });
    }

    cmd_relay(port)
}

fn cmd_start(
    serial: Option<&str>,
    dns_servers: Option<&str>,
    routes: Option<&str>,
    port: u16,
) -> Result<(), CommandExecutionError> {
    if let Some(stats) = ACTIVE_STATS.get() {
        stats.set_phase(relaylib::StatusPhase::Checking);
    }
    if must_install_client(serial)? {
        if let Some(stats) = ACTIVE_STATS.get() {
            stats.set_phase(relaylib::StatusPhase::Installing);
        }
        cmd_install(serial)?;
        // wait a bit after the app is installed so that intent actions are correctly
        // registered
        thread::sleep(Duration::from_millis(500));
    }

    if let Some(stats) = ACTIVE_STATS.get() {
        if stats.connected_clients() == 0 {
            stats.set_phase(relaylib::StatusPhase::Starting);
        }
    }
    info!(target: TAG, "Starting client...");
    let tunnel_res = cmd_tunnel(serial, port);
    if let Err(err) = tunnel_res {
        if let Some(stats) = ACTIVE_STATS.get() {
            stats.set_phase(relaylib::StatusPhase::Idle);
        }
        return Err(err);
    }

    let mut adb_args = vec![
        "shell",
        "am",
        "start",
        "-a",
        "com.tkno.arut.START",
        "-n",
        "com.tkno.arut/.ArutActivity",
    ];
    if let Some(dns_servers) = dns_servers {
        adb_args.append(&mut vec!["--esa", "dnsServers", dns_servers]);
    }
    if let Some(routes) = routes {
        adb_args.append(&mut vec!["--esa", "routes", routes]);
    }
    let res = exec_adb(serial, adb_args);
    if res.is_err() {
        if let Some(stats) = ACTIVE_STATS.get() {
            stats.set_phase(relaylib::StatusPhase::Idle);
        }
    }
    res
}

fn cmd_autostart(
    dns_servers: Option<&str>,
    routes: Option<&str>,
    port: u16,
) -> Result<(), CommandExecutionError> {
    let start_dns_servers = dns_servers.map(String::from);
    let start_routes = routes.map(String::from);
    let mut adb_monitor = AdbMonitor::new(
        get_adb_path(),
        Box::new(move |serial: &str| {
            let dns_servers = start_dns_servers.as_ref().map(String::as_ref);
            let routes = start_routes.as_ref().map(String::as_ref);
            async_start(Some(serial), dns_servers, routes, port)
        }),
    );
    adb_monitor.monitor();
    Ok(())
}

fn cmd_stop(serial: Option<&str>) -> Result<(), CommandExecutionError> {
    info!(target: TAG, "Stopping client...");
    exec_adb(
        serial,
        vec![
            "shell",
            "am",
            "start",
            "-a",
            "com.tkno.arut.STOP",
            "-n",
            "com.tkno.arut/.ArutActivity",
        ],
    )
}

fn cmd_tunnel(serial: Option<&str>, port: u16) -> Result<(), CommandExecutionError> {
    exec_adb(
        serial,
        vec![
            "reverse",
            "localabstract:arut",
            format!("tcp:{}", port).as_str(),
        ],
    )
}

fn cmd_relay(port: u16) -> Result<(), CommandExecutionError> {
    info!(target: TAG, "Starting relay server on port {}...", port);
    let stats = ACTIVE_STATS
        .get_or_init(|| Arc::new(relaylib::RelayStats::new(port)))
        .clone();
    let status_enabled = logger::enable_status_display();
    if status_enabled {
        let mut last_speed_sample: Option<(Instant, u64, u64)> = None;
        let mut cached_dl_bps = 0.0f64;
        let mut cached_ul_bps = 0.0f64;
        let on_tick = move |s: &relaylib::RelayStats| {
            let now = Instant::now();
            let curr = s.snapshot();
            match last_speed_sample {
                Some((t, prev_rx, prev_tx)) => {
                    let elapsed = now.duration_since(t).as_secs_f64();
                    if elapsed >= 0.95 {
                        cached_dl_bps = curr.rx_bytes.saturating_sub(prev_rx) as f64 / elapsed;
                        cached_ul_bps = curr.tx_bytes.saturating_sub(prev_tx) as f64 / elapsed;
                        last_speed_sample = Some((now, curr.rx_bytes, curr.tx_bytes));
                    }
                }
                None => {
                    last_speed_sample = Some((now, curr.rx_bytes, curr.tx_bytes));
                }
            }
            if curr.connected_clients == 0 {
                cached_dl_bps = 0.0;
                cached_ul_bps = 0.0;
            }
            let lines = relaylib::RelayStats::format_lines(
                VERSION,
                &curr,
                cached_dl_bps,
                cached_ul_bps,
            );
            logger::update_status(lines);
        };
        let res = relaylib::relay_with_stats(port, stats, Some(on_tick));
        logger::finish_status();
        res?;
    } else {
        relaylib::relay_with_stats::<fn(&relaylib::RelayStats)>(port, stats, None)?;
    }
    Ok(())
}

fn async_start(serial: Option<&str>, dns_servers: Option<&str>, routes: Option<&str>, port: u16) {
    let start_serial = serial.map(String::from);
    let start_dns_servers = dns_servers.map(String::from);
    let start_routes = routes.map(String::from);
    thread::spawn(move || {
        let serial = start_serial.as_ref().map(String::as_ref);
        let dns_servers = start_dns_servers.as_ref().map(String::as_ref);
        let routes = start_routes.as_ref().map(String::as_ref);
        if let Err(err) = cmd_start(serial, dns_servers, routes, port) {
            if let Some(stats) = ACTIVE_STATS.get() {
                stats.set_phase(relaylib::StatusPhase::Idle);
            }
            error!(target: TAG, "Cannot start client: {}", err);
        }
    });
}

fn create_adb_args<S: Into<String>>(serial: Option<&str>, args: Vec<S>) -> Vec<String> {
    let mut command = Vec::<String>::new();
    if let Some(serial) = serial {
        command.push("-s".into());
        command.push(serial.to_string());
    }
    for arg in args {
        command.push(arg.into());
    }
    command
}

fn exec_adb<S: Into<String>>(
    serial: Option<&str>,
    args: Vec<S>,
) -> Result<(), CommandExecutionError> {
    let adb_args = create_adb_args(serial, args);
    let adb = get_adb_path();
    debug!(target: TAG, "Execute: {:?} {:?}", adb, adb_args);
    if logger::is_verbose() {
        match process::Command::new(&adb).args(&adb_args[..]).status() {
            Ok(exit_status) => {
                if exit_status.success() {
                    Ok(())
                } else {
                    let cmd = Cmd::new(adb, adb_args);
                    Err(ProcessStatusError::new(cmd, exit_status).into())
                }
            }
            Err(err) => {
                let cmd = Cmd::new(adb, adb_args);
                Err(ProcessIoError::new(cmd, err).into())
            }
        }
    } else {
        match process::Command::new(&adb).args(&adb_args[..]).output() {
            Ok(output) => {
                if output.status.success() {
                    Ok(())
                } else {
                    let combined = format!(
                        "{}\n{}",
                        String::from_utf8_lossy(&output.stdout),
                        String::from_utf8_lossy(&output.stderr)
                    );
                    if !combined.trim().is_empty() {
                        error!(target: TAG, "{}", combined.trim());
                    }
                    let cmd = Cmd::new(adb, adb_args);
                    Err(ProcessStatusError::new(cmd, output.status).into())
                }
            }
            Err(err) => {
                let cmd = Cmd::new(adb, adb_args);
                Err(ProcessIoError::new(cmd, err).into())
            }
        }
    }
}

fn must_install_client(serial: Option<&str>) -> Result<bool, CommandExecutionError> {
    info!(target: TAG, "Checking ARUT client...");
    let args = create_adb_args(
        serial,
        vec!["shell", "dumpsys", "package", "com.tkno.arut"],
    );
    let adb = get_adb_path();
    debug!(target: TAG, "Execute: {:?} {:?}", adb, args);
    match process::Command::new(&adb).args(&args[..]).output() {
        Ok(output) => {
            if output.status.success() {
                // the "regex" crate makes the binary far bigger, so just parse the versionCode
                // manually
                let dumpsys = String::from_utf8_lossy(&output.stdout[..]);
                // read the versionCode of the installed package
                if let Some(index) = dumpsys.find("    versionCode=") {
                    let start = index + "    versionCode=".len();
                    let rest = &dumpsys[start..];
                    let end = rest.find(|c: char| c.is_whitespace()).unwrap_or(rest.len());
                    let installed_version_code = &rest[..end];
                    Ok(installed_version_code != REQUIRED_APK_VERSION_CODE)
                } else {
                    // versionCode not found
                    Ok(true)
                }
            } else {
                let cmd = Cmd::new(adb, args);
                Err(ProcessStatusError::new(cmd, output.status).into())
            }
        }
        Err(err) => {
            let cmd = Cmd::new(adb, args);
            Err(ProcessIoError::new(cmd, err).into())
        }
    }
}

fn print_usage() {
    let mut msg = "Syntax: arut (".to_string();
    msg.push_str(COMMANDS[0].command());
    for command in &COMMANDS[1..] {
        msg.push('|');
        msg.push_str(command.command());
    }
    msg.push_str(") ...\n");
    msg.push_str("Global options:\n  -v, --verbose\n      Show detailed raw logs and disable the live status lines.\n");
    for &command in COMMANDS {
        msg.push('\n');
        append_command_usage(&mut msg, command);
    }
    eprint!("{}", msg);
}

fn append_command_usage(msg: &mut String, command: &dyn Command) {
    msg.push_str("  arut ");
    msg.push_str(command.command());
    let accepted_parameters = command.accepted_parameters();
    if (accepted_parameters & cli_args::PARAM_SERIAL) != 0 {
        msg.push_str(" [serial]");
    }
    if (accepted_parameters & cli_args::PARAM_DNS_SERVERS) != 0 {
        msg.push_str(" [-d DNS[,DNS2,...]]");
    }
    if (accepted_parameters & cli_args::PARAM_PORT) != 0 {
        msg.push_str(" [-p PORT]");
    }
    if (accepted_parameters & cli_args::PARAM_ROUTES) != 0 {
        msg.push_str(" [-r ROUTE[,ROUTE2,...]]");
    }
    msg.push('\n');
    for desc_line in command.description().split('\n') {
        msg.push_str("      ");
        msg.push_str(desc_line);
        msg.push('\n');
    }
}

fn print_command_usage(command: &dyn Command) {
    let mut msg = String::new();
    append_command_usage(&mut msg, command);
    eprint!("{}", msg);
}

fn extract_verbose_flag(raw_args: impl Iterator<Item = String>) -> (bool, Vec<String>) {
    let mut verbose = false;
    let mut filtered = Vec::new();
    for arg in raw_args {
        if arg == "-v" || arg == "--verbose" {
            verbose = true;
        } else {
            filtered.push(arg);
        }
    }
    (verbose, filtered)
}

fn main() {
    let (verbose, args) = extract_verbose_flag(env::args().skip(1));
    logger::init(verbose).unwrap();
    let mut args = args.into_iter();
    if let Some(command_name) = args.next() {
        if command_name == "-h" || command_name == "--help" {
            print_usage();
            return;
        }
        let command = COMMANDS
            .iter()
            .find(|&&command| command.command() == command_name);
        match command {
            Some(&command) => {
                // args now contains only the command parameters
                let remaining: Vec<String> = args.collect();
                if remaining.iter().any(|a| a == "-h" || a == "--help") {
                    print_command_usage(command);
                    return;
                }
                let arguments = CommandLineArguments::parse(command.accepted_parameters(), remaining);
                match arguments {
                    Ok(arguments) => {
                        if let Err(err) = command.execute(&arguments) {
                            error!(target: TAG, "Execution error: {}", err);
                            exit(3);
                        }
                    }
                    Err(err) => {
                        error!(target: TAG, "{}", err);
                        print_command_usage(command);
                        exit(2);
                    }
                }
            }
            None => {
                if command_name == "rt" {
                    error!(
                        target: TAG,
                        "The 'rt' command has been renamed to 'run'. Try 'arut run' instead."
                    );
                    print_command_usage(&RunCommand);
                } else {
                    error!(target: TAG, "Unknown command: {}", command_name);
                    print_usage();
                }
                exit(1);
            }
        }
    } else {
        print_usage();
    }
}

#[cfg(test)]
mod tests {
    use super::{extract_verbose_flag, is_incompatible_install_error};

    #[test]
    fn extracts_verbose_flag_anywhere() {
        let (v, args) = extract_verbose_flag(
            ["run", "--verbose", "R9HN604R2VJ"]
                .iter()
                .map(|s| s.to_string()),
        );
        assert!(v);
        assert_eq!(args, vec!["run", "R9HN604R2VJ"]);

        let (v2, args2) = extract_verbose_flag(["-v", "relay"].iter().map(|s| s.to_string()));
        assert!(v2);
        assert_eq!(args2, vec!["relay"]);

        let (v3, args3) = extract_verbose_flag(["run"].iter().map(|s| s.to_string()));
        assert!(!v3);
        assert_eq!(args3, vec!["run"]);
    }

    #[test]
    fn detects_incompatible_install_errors() {
        assert!(is_incompatible_install_error(
            "Failure [INSTALL_FAILED_UPDATE_INCOMPATIBLE: signatures do not match]"
        ));
        assert!(is_incompatible_install_error(
            "Failure [INSTALL_FAILED_VERSION_DOWNGRADE]"
        ));
        assert!(is_incompatible_install_error(
            "Failure [INSTALL_FAILED_SHARED_USER_INCOMPATIBLE]"
        ));
        assert!(is_incompatible_install_error(
            "Failure [INSTALL_FAILED_DUPLICATE_PERMISSION]"
        ));
        assert!(!is_incompatible_install_error(
            "Failure [INSTALL_FAILED_INSUFFICIENT_STORAGE]"
        ));
    }
}
