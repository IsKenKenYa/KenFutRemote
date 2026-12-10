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
            #[cfg(any(windows, target_os = "macos"))]
            {
                if !librustdesk::platform::install_service() {
                    eprintln!("failed to install KenFutRemote system service");
                    std::process::exit(1);
                }
            }
        }
        "--uninstall-service" => {
            #[cfg(any(windows, target_os = "macos"))]
            {
                if !librustdesk::platform::uninstall_service(false, true) {
                    eprintln!("failed to uninstall KenFutRemote system service");
                    std::process::exit(1);
                }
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
