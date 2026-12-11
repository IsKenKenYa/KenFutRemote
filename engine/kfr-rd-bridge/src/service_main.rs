use hbb_common::config::APP_NAME;

#[cfg(target_os = "macos")]
use std::path::Path;

#[cfg(target_os = "macos")]
use kfr_rd_bridge::{MACOS_AGENT_LABEL as AGENT_LABEL, MACOS_AGENT_PLIST as AGENT_PLIST};
#[cfg(target_os = "macos")]
use librustdesk::platform::KFR_BUNDLED_SERVER_ENV;

#[cfg(target_os = "macos")]
const HELPER_BIN: &str = "/Library/PrivilegedHelperTools/com.iskenkenya.kfremote.service";
#[cfg(target_os = "macos")]
const DAEMON_LABEL: &str = "com.iskenkenya.kfremote.service";
#[cfg(target_os = "macos")]
const DAEMON_PLIST: &str = "/Library/LaunchDaemons/com.iskenkenya.kfremote.service.plist";

fn main() {
    if let Ok(mut name) = APP_NAME.write() {
        *name = "KenFutRemote".to_owned();
    } else {
        eprintln!("failed to initialize KenFutRemote service name");
        std::process::exit(1);
    }
    let args: Vec<String> = std::env::args().collect();
    let mode = args.get(1).map(String::as_str).unwrap_or("--service");

    #[cfg(windows)]
    if matches!(mode, "--service" | "--server") {
        if let Err(err) = configure_windows_app_dir(mode == "--service") {
            eprintln!("failed to initialize KenFutRemote service directory: {err}");
            std::process::exit(1);
        }
    }
    match mode {
        "--service" => {
            hbb_common::init_log(false, "service");
            librustdesk::start_os_service();
        }
        "--server" => {
            #[cfg(target_os = "macos")]
            if let Err(err) = configure_macos_app_dir() {
                eprintln!("failed to initialize KenFutRemote config directory: {err}");
                std::process::exit(1);
            }
            hbb_common::init_log(false, "server");
            if let Err(err) = kfr_rd_bridge::initialize_host() {
                eprintln!("failed to initialize KenFutRemote host: {err}");
                std::process::exit(1);
            }
            librustdesk::start_server(true, false);
        }
        "--check-hwcodec-config" => {
            #[cfg(any(windows, target_os = "macos"))]
            {
                if scrap::codec::enable_hwcodec_option() {
                    let cfg = scrap::hwcodec::check_available_hwcodec();
                    scrap::hwcodec::HwCodecConfig::set(cfg);
                    scrap::codec::Encoder::update(scrap::codec::EncodingUpdate::Check);
                }
            }
        }
        "--install-service" => {
            if let Err(err) = install_os_service() {
                eprintln!("failed to install KenFutRemote system service: {err}");
                std::process::exit(1);
            }
        }
        "--uninstall-service" => {
            if let Err(err) = uninstall_os_service() {
                eprintln!("failed to uninstall KenFutRemote system service: {err}");
                std::process::exit(1);
            }
        }
        "--tray" | "--cm" => {}
        other => {
            eprintln!(
                "usage: kfr-service [--service|--server|--check-hwcodec-config|--install-service|--uninstall-service] (unknown: {other})"
            );
            std::process::exit(2);
        }
    }
}

#[cfg(windows)]
fn configure_windows_app_dir(scm_process: bool) -> Result<(), String> {
    use std::path::PathBuf;

    let path = if scm_process || librustdesk::platform::is_installed_daemon() {
        librustdesk::platform::kfr_shared_app_dir(false).map_err(|e| e.to_string())?
    } else {
        let local = std::env::var_os("LOCALAPPDATA").ok_or("LocalAppData is unavailable")?;
        PathBuf::from(local).join("KenFutRemote")
    };
    if !path.is_absolute() {
        return Err("The host configuration directory must be an absolute path".into());
    }
    std::fs::create_dir_all(&path).map_err(|e| e.to_string())?;
    let path = path
        .to_str()
        .ok_or("Invalid KenFutRemote service directory")?;
    *hbb_common::config::APP_DIR
        .write()
        .map_err(|e| e.to_string())? = path.to_owned();
    Ok(())
}

#[cfg(windows)]
fn install_os_service() -> Result<(), String> {
    use std::{path::PathBuf, process::Command};

    const SERVICE_NAME: &str = "KenFutRemote";

    librustdesk::platform::kfr_shared_app_dir(true).map_err(|e| e.to_string())?;

    // 将服务二进制固定到仅管理员可写的 Program Files 目录，避免从下载目录直接注册 LocalSystem 服务。
    let current = std::env::current_exe().map_err(|e| e.to_string())?;
    let program_files = std::env::var_os("ProgramFiles")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Program Files"));
    let install_dir = program_files.join("KenFutRemote");
    let target_exe = install_dir.join("kfr-service.exe");
    std::fs::create_dir_all(&install_dir).map_err(|e| e.to_string())?;

    let _ = Command::new("sc.exe").args(["stop", SERVICE_NAME]).status();
    let _ = Command::new("sc.exe")
        .args(["delete", SERVICE_NAME])
        .status();

    let same_file = std::fs::canonicalize(&current)
        .ok()
        .zip(std::fs::canonicalize(&target_exe).ok())
        .is_some_and(|(a, b)| a == b);
    if !same_file {
        std::fs::copy(&current, &target_exe).map_err(|e| e.to_string())?;
    }

    let bin_path = format!("\"{}\" --service", target_exe.display());
    let created = Command::new("sc.exe")
        .args([
            "create",
            SERVICE_NAME,
            "binPath=",
            &bin_path,
            "start=",
            "auto",
            "DisplayName=",
            "KenFutRemote System Service",
        ])
        .status()
        .map_err(|e| e.to_string())?;
    if !created.success() {
        return Err(format!("sc.exe create exited with {created}"));
    }
    let started = Command::new("sc.exe")
        .args(["start", SERVICE_NAME])
        .status()
        .map_err(|e| e.to_string())?;
    if !started.success() {
        return Err(format!("sc.exe start exited with {started}"));
    }
    Ok(())
}

#[cfg(windows)]
fn uninstall_os_service() -> Result<(), String> {
    use std::process::Command;

    const SERVICE_NAME: &str = "KenFutRemote";
    let _ = Command::new("sc.exe").args(["stop", SERVICE_NAME]).status();
    let deleted = Command::new("sc.exe")
        .args(["delete", SERVICE_NAME])
        .status()
        .map_err(|e| e.to_string())?;
    if !deleted.success() {
        return Err(format!("sc.exe delete exited with {deleted}"));
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn install_os_service() -> Result<(), String> {
    use std::{os::unix::fs::PermissionsExt, process::Command};

    let current = std::env::current_exe()
        .and_then(std::fs::canonicalize)
        .map_err(|e| e.to_string())?;
    let agent_path = launch_agent_program(&current);
    let agent_bin = agent_path.to_str().ok_or("Invalid LaunchAgent path")?;
    let mut daemon = launch_job(DAEMON_LABEL, HELPER_BIN, "--service");
    if agent_path == current {
        let mut environment = plist::Dictionary::new();
        environment.insert(KFR_BUNDLED_SERVER_ENV.into(), agent_bin.into());
        daemon.insert("EnvironmentVariables".into(), environment.into());
    }
    let agent = launch_agent_job(agent_bin, agent_path == current);

    std::fs::create_dir_all("/Library/PrivilegedHelperTools").map_err(|e| e.to_string())?;
    bootout_job(&format!("system/{DAEMON_LABEL}"))?;
    if current != Path::new(HELPER_BIN) {
        std::fs::copy(&current, HELPER_BIN).map_err(|e| e.to_string())?;
    }
    std::fs::set_permissions(HELPER_BIN, std::fs::Permissions::from_mode(0o755))
        .map_err(|e| e.to_string())?;

    plist::to_file_xml(DAEMON_PLIST, &daemon).map_err(|e| e.to_string())?;
    std::fs::set_permissions(DAEMON_PLIST, std::fs::Permissions::from_mode(0o644))
        .map_err(|e| e.to_string())?;
    plist::to_file_xml(AGENT_PLIST, &agent).map_err(|e| e.to_string())?;
    std::fs::set_permissions(AGENT_PLIST, std::fs::Permissions::from_mode(0o644))
        .map_err(|e| e.to_string())?;

    let status = Command::new("/bin/launchctl")
        .args(["bootstrap", "system", DAEMON_PLIST])
        .status()
        .map_err(|e| e.to_string())?;
    if !status.success() {
        let _ = std::fs::remove_file(DAEMON_PLIST);
        let _ = std::fs::remove_file(AGENT_PLIST);
        if Path::new(HELPER_BIN).exists() {
            let _ = std::fs::remove_file(HELPER_BIN);
        }
        return Err(format!("launchctl bootstrap exited with {status}"));
    }
    for domain in launch_agent_domains()? {
        bootout_job(&format!("{domain}/{AGENT_LABEL}"))?;
        let status = Command::new("/bin/launchctl")
            .args(["bootstrap", &domain, AGENT_PLIST])
            .status()
            .map_err(|e| e.to_string())?;
        if !status.success() {
            return Err(format!("launchctl bootstrap {domain} exited with {status}"));
        }
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn launch_agent_program(current: &Path) -> &Path {
    let bundle_path = current.parent().is_some_and(|macos| {
        macos.ends_with("Contents/MacOS")
            && macos
                .ancestors()
                .nth(2)
                .and_then(Path::extension)
                .is_some_and(|ext| ext == "app")
    });
    if bundle_path {
        current
    } else {
        Path::new(HELPER_BIN)
    }
}

#[cfg(target_os = "macos")]
fn launch_job(label: &str, binary: &str, mode: &str) -> plist::Dictionary {
    let mut job = plist::Dictionary::new();
    job.insert("Label".into(), label.into());
    job.insert(
        "ProgramArguments".into(),
        plist::Value::Array(vec![binary.into(), mode.into()]),
    );
    job.insert("RunAtLoad".into(), true.into());
    job.insert("KeepAlive".into(), true.into());
    job
}

#[cfg(target_os = "macos")]
fn launch_agent_job(binary: &str, bundled: bool) -> plist::Dictionary {
    let mut job = launch_job(AGENT_LABEL, binary, "--server");
    job.insert(
        "LimitLoadToSessionType".into(),
        plist::Value::Array(vec!["Aqua".into(), "LoginWindow".into()]),
    );
    if bundled {
        job.insert(
            "AssociatedBundleIdentifiers".into(),
            "com.iskenkenya.kfremote".into(),
        );
    }
    job
}

#[cfg(target_os = "macos")]
fn launch_agent_domains() -> Result<Vec<String>, String> {
    use std::process::Command;

    let mut domains = Vec::new();
    for uid in librustdesk::platform::get_logged_in_uids() {
        if uid != 0 {
            domains.push(format!("gui/{uid}"));
            continue;
        }
        // LoginWindow 的 bootstrap domain 使用 audit session ID。
        let root = Command::new("/bin/launchctl")
            .args(["print", "user/0"])
            .output()
            .map_err(|e| e.to_string())?;
        if root.status.success()
            && let Some(asid) = String::from_utf8_lossy(&root.stdout)
                .lines()
                .find_map(|line| line.trim().strip_prefix("asid = ")?.parse::<u32>().ok())
        {
            domains.push(format!("login/{asid}"));
        }
    }
    Ok(domains)
}

#[cfg(target_os = "macos")]
fn bootout_job(target: &str) -> Result<(), String> {
    use std::process::Command;

    let status = Command::new("/bin/launchctl")
        .args(["print", target])
        .output()
        .map_err(|e| e.to_string())?
        .status;
    if status.success() {
        let status = Command::new("/bin/launchctl")
            .args(["bootout", target])
            .status()
            .map_err(|e| e.to_string())?;
        if !status.success() {
            return Err(format!("launchctl bootout {target} exited with {status}"));
        }
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn uninstall_os_service() -> Result<(), String> {
    for domain in launch_agent_domains()? {
        bootout_job(&format!("{domain}/{AGENT_LABEL}"))?;
    }
    bootout_job(&format!("system/{DAEMON_LABEL}"))?;
    for path in [DAEMON_PLIST, AGENT_PLIST, HELPER_BIN] {
        if Path::new(path).exists() {
            std::fs::remove_file(path).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn configure_macos_app_dir() -> Result<(), String> {
    let home = std::env::var("HOME").map_err(|_| "The host home directory is unavailable")?;
    if !Path::new(&home).is_absolute() {
        return Err("The host home directory must be an absolute path".into());
    }
    let dir = format!("{home}/Library/Application Support/KenFutRemote");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    *hbb_common::config::APP_DIR
        .write()
        .map_err(|e| e.to_string())? = dir;
    Ok(())
}

#[cfg(not(any(windows, target_os = "macos")))]
fn install_os_service() -> Result<(), String> {
    Err("service installation is only supported on Windows and macOS".to_owned())
}

#[cfg(not(any(windows, target_os = "macos")))]
fn uninstall_os_service() -> Result<(), String> {
    Err("service uninstallation is only supported on Windows and macOS".to_owned())
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;

    #[test]
    fn launch_agent_preserves_the_bundled_executable_in_its_plist() {
        let executable = "/Applications/Remote & Control.app/Contents/MacOS/kfr-service";
        let agent = launch_agent_program(Path::new(executable))
            .to_str()
            .unwrap();
        let mut xml = Vec::new();
        plist::to_writer_xml(&mut xml, &launch_agent_job(agent, true)).unwrap();
        let job: plist::Dictionary = plist::from_bytes(&xml).unwrap();
        assert_eq!(
            job["ProgramArguments"],
            plist::Value::Array(vec![executable.into(), "--server".into()])
        );
        assert_eq!(
            job["LimitLoadToSessionType"],
            plist::Value::Array(vec!["Aqua".into(), "LoginWindow".into()])
        );
        assert_eq!(
            launch_job(DAEMON_LABEL, HELPER_BIN, "--service")["ProgramArguments"],
            plist::Value::Array(vec![HELPER_BIN.into(), "--service".into()])
        );
    }

    #[test]
    fn screen_capture_kit_rejects_empty_frame_dimensions() {
        use std::{ffi::c_void, ptr};

        unsafe extern "C" {
            fn scrap_sck_start(
                display_id: u32,
                width: usize,
                height: usize,
                cursor: bool,
                letterbox: bool,
                throttle: f64,
                queue_depth: i8,
                handle: *mut *mut c_void,
            ) -> i32;
        }
        let mut handle = ptr::null_mut();
        let status = unsafe { scrap_sck_start(0, 0, 1080, false, true, 0.0, 3, &mut handle) };
        assert_eq!(status, 4);
        assert!(handle.is_null());
    }
}
