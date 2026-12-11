use hbb_common::config::APP_NAME;

fn main() {
    *APP_NAME.write().unwrap() = "KenFutRemote".to_owned();
    let args: Vec<String> = std::env::args().collect();
    let mode = args.get(1).map(String::as_str).unwrap_or("--service");

    match mode {
        "--service" => {
            hbb_common::init_log(false, "service");
            librustdesk::start_os_service();
        }
        "--server" => {
            #[cfg(target_os = "macos")]
            configure_macos_app_dir();
            hbb_common::init_log(false, "server");
            librustdesk::start_server(true, false);
        }
        "--check-hwcodec-config" => {
            #[cfg(windows)]
            {
                let cfg = scrap::hwcodec::check_available_hwcodec();
                scrap::hwcodec::HwCodecConfig::set(cfg);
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
fn install_os_service() -> Result<(), String> {
    use std::{path::PathBuf, process::Command};

    const SERVICE_NAME: &str = "KenFutRemote";

    // 将服务二进制固定到仅管理员可写的 Program Files 目录，避免从下载目录直接注册 LocalSystem 服务。
    let current = std::env::current_exe().map_err(|e| e.to_string())?;
    let program_files = std::env::var_os("ProgramFiles")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Program Files"));
    let install_dir = program_files.join("KenFutRemote");
    let target_exe = install_dir.join("kfr-service.exe");
    std::fs::create_dir_all(&install_dir).map_err(|e| e.to_string())?;

    let _ = Command::new("sc.exe").args(["stop", SERVICE_NAME]).status();
    let _ = Command::new("sc.exe").args(["delete", SERVICE_NAME]).status();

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
    use std::{os::unix::fs::PermissionsExt, path::Path, process::Command};

    const HELPER_DIR: &str = "/Library/PrivilegedHelperTools";
    const HELPER_BIN: &str = "/Library/PrivilegedHelperTools/com.iskenkenya.kfremote.service";
    const DAEMON_LABEL: &str = "com.iskenkenya.kfremote.service";
    const DAEMON_PLIST: &str = "/Library/LaunchDaemons/com.iskenkenya.kfremote.service.plist";
    const AGENT_LABEL: &str = "com.iskenkenya.kfremote.server";
    const AGENT_PLIST: &str = "/Library/LaunchAgents/com.iskenkenya.kfremote.server.plist";

    // 复制到仅 root 可写的 PrivilegedHelperTools，既消除用户目录提权风险也消除路径 XML 转义问题。
    let current = std::env::current_exe().map_err(|e| e.to_string())?;
    std::fs::create_dir_all(HELPER_DIR).map_err(|e| e.to_string())?;
    let _ = Command::new("launchctl")
        .args(["bootout", "system", DAEMON_PLIST])
        .status();
    std::fs::copy(&current, HELPER_BIN).map_err(|e| e.to_string())?;
    std::fs::set_permissions(HELPER_BIN, std::fs::Permissions::from_mode(0o755))
        .map_err(|e| e.to_string())?;

    let daemon_xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>{DAEMON_LABEL}</string>
    <key>ProgramArguments</key>
    <array>
        <string>{HELPER_BIN}</string>
        <string>--service</string>
    </array>
    <key>RunAtLoad</key>
    <true/>
    <key>KeepAlive</key>
    <true/>
</dict>
</plist>
"#
    );
    let agent_xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>{AGENT_LABEL}</string>
    <key>ProgramArguments</key>
    <array>
        <string>{HELPER_BIN}</string>
        <string>--server</string>
    </array>
    <key>LimitLoadToSessionType</key>
    <array>
        <string>Aqua</string>
        <string>LoginWindow</string>
    </array>
    <key>RunAtLoad</key>
    <true/>
    <key>KeepAlive</key>
    <true/>
</dict>
</plist>
"#
    );

    std::fs::write(DAEMON_PLIST, daemon_xml).map_err(|e| e.to_string())?;
    std::fs::set_permissions(DAEMON_PLIST, std::fs::Permissions::from_mode(0o644))
        .map_err(|e| e.to_string())?;
    std::fs::write(AGENT_PLIST, agent_xml).map_err(|e| e.to_string())?;
    std::fs::set_permissions(AGENT_PLIST, std::fs::Permissions::from_mode(0o644))
        .map_err(|e| e.to_string())?;

    let status = Command::new("launchctl")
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
    Ok(())
}

#[cfg(target_os = "macos")]
fn uninstall_os_service() -> Result<(), String> {
    use std::{path::Path, process::Command};

    const HELPER_BIN: &str = "/Library/PrivilegedHelperTools/com.iskenkenya.kfremote.service";
    const DAEMON_PLIST: &str = "/Library/LaunchDaemons/com.iskenkenya.kfremote.service.plist";
    const AGENT_PLIST: &str = "/Library/LaunchAgents/com.iskenkenya.kfremote.server.plist";

    let _ = Command::new("launchctl")
        .args(["bootout", "system", DAEMON_PLIST])
        .status();
    let _ = Command::new("pkill")
        .args(["-f", "com.iskenkenya.kfremote.service --server"])
        .status();
    for path in [DAEMON_PLIST, AGENT_PLIST, HELPER_BIN] {
        if Path::new(path).exists() {
            std::fs::remove_file(path).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn configure_macos_app_dir() {
    if let Ok(home) = std::env::var("HOME") {
        if !home.is_empty() && home != "/var/root" {
            let dir = format!("{home}/Library/Application Support/KenFutRemote");
            let _ = std::fs::create_dir_all(&dir);
            *hbb_common::config::APP_DIR.write().unwrap() = dir;
        }
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
fn install_os_service() -> Result<(), String> {
    Err("service installation is only supported on Windows and macOS".to_owned())
}

#[cfg(not(any(windows, target_os = "macos")))]
fn uninstall_os_service() -> Result<(), String> {
    Err("service uninstallation is only supported on Windows and macOS".to_owned())
}
