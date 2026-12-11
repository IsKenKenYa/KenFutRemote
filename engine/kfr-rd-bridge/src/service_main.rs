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
    use std::process::Command;

    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let bin_path = format!("\"{}\" --service", exe.display());
    // 若已存在旧服务则先停止并更新路径，确保指向当前 kfr-service.exe。
    let _ = Command::new("sc.exe")
        .args(["stop", "KenFutRemoteService"])
        .status();
    let _ = Command::new("sc.exe")
        .args(["delete", "KenFutRemoteService"])
        .status();
    let created = Command::new("sc.exe")
        .args([
            "create",
            "KenFutRemoteService",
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
        .args(["start", "KenFutRemoteService"])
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

    let _ = Command::new("sc.exe")
        .args(["stop", "KenFutRemoteService"])
        .status();
    let deleted = Command::new("sc.exe")
        .args(["delete", "KenFutRemoteService"])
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

    const LABEL: &str = "com.iskenkenya.kfremote.service";
    const PLIST_PATH: &str = "/Library/LaunchDaemons/com.iskenkenya.kfremote.service.plist";

    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let exe_str = exe.to_str().ok_or("non-utf8 executable path")?;
    let plist = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>{LABEL}</string>
    <key>ProgramArguments</key>
    <array>
        <string>{exe_str}</string>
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
    let _ = Command::new("launchctl")
        .args(["bootout", "system", PLIST_PATH])
        .status();
    std::fs::write(PLIST_PATH, plist).map_err(|e| e.to_string())?;
    std::fs::set_permissions(PLIST_PATH, std::fs::Permissions::from_mode(0o644))
        .map_err(|e| e.to_string())?;
    let status = Command::new("launchctl")
        .args(["bootstrap", "system", PLIST_PATH])
        .status()
        .map_err(|e| e.to_string())?;
    if !status.success() {
        return Err(format!("launchctl bootstrap exited with {status}"));
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn uninstall_os_service() -> Result<(), String> {
    use std::process::Command;

    const PLIST_PATH: &str = "/Library/LaunchDaemons/com.iskenkenya.kfremote.service.plist";
    let _ = Command::new("launchctl")
        .args(["bootout", "system", PLIST_PATH])
        .status();
    if std::path::Path::new(PLIST_PATH).exists() {
        std::fs::remove_file(PLIST_PATH).map_err(|e| e.to_string())?;
    }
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
