#[cfg(any(windows, target_os = "macos"))]
use std::sync::Mutex;
use std::{
    path::{Path, PathBuf},
    time::Duration,
};

use hbb_common::{
    config::{Config, reload_runtime_config, store_path},
    password_security, tokio,
};
use librustdesk::RendezvousMediator;
use serde::{Deserialize, Serialize};

use crate::{api, config::ServerConfig};

#[cfg(target_os = "macos")]
#[path = "service/macos.rs"]
mod platform;
#[cfg(windows)]
#[path = "service/windows.rs"]
mod platform;

#[cfg(target_os = "macos")]
pub use platform::{MACOS_AGENT_LABEL, MACOS_AGENT_PLIST};

#[derive(Clone, Copy, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Action {
    ReloadConfig,
    Start,
    Stop,
    Restart,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum State {
    NotInstalled,
    Stopped,
    #[cfg(any(windows, target_os = "macos"))]
    Starting,
    Running,
    #[cfg(any(windows, target_os = "macos"))]
    Stopping,
    #[cfg(any(windows, target_os = "macos"))]
    Unknown,
}

#[derive(Serialize)]
pub(crate) struct Status {
    installed: bool,
    running: bool,
    state: State,
    backend: &'static str,
}

impl Status {
    fn new(state: State, backend: &'static str) -> Self {
        Self {
            installed: state != State::NotInstalled,
            running: state == State::Running,
            state,
            backend,
        }
    }
}

const RELOAD_INTERVAL: Duration = Duration::from_millis(200);
const RELOAD_FILE: &str = "service-reload.toml";

pub(crate) fn status() -> Result<Status, String> {
    let mut status = native_status()?;
    if !status.installed {
        status.backend = "in_process";
        if crate::config::STATE.lock().unwrap().is_some() {
            status.running = !hbb_common::config::is_outgoing_only();
            status.state = if status.running {
                State::Running
            } else {
                State::Stopped
            };
        }
    }
    Ok(status)
}

pub(crate) fn control(action: Action) -> Result<State, String> {
    if action == Action::ReloadConfig {
        #[cfg(windows)]
        ensure_shared_directory()?;
        reload_host()?;
        notify_reload()?;
        return Ok(status()?.state);
    }
    #[cfg(any(windows, target_os = "macos"))]
    return platform::control(action);
    #[cfg(not(any(windows, target_os = "macos")))]
    Err("OS service controls require Windows or macOS".into())
}

#[cfg(target_os = "macos")]
pub(crate) fn managed_host_installed() -> Result<bool, String> {
    Ok(native_status()?.installed)
}

fn native_status() -> Result<Status, String> {
    #[cfg(any(windows, target_os = "macos"))]
    return platform::status();
    #[cfg(not(any(windows, target_os = "macos")))]
    Ok(Status::new(State::NotInstalled, "in_process"))
}

pub(crate) fn notify_reload() -> Result<(), String> {
    #[cfg(windows)]
    ensure_shared_directory()?;
    publish_reload(&Config::path(RELOAD_FILE))
}

pub(crate) fn temporary_password(rotate: bool) -> Result<String, String> {
    #[cfg(windows)]
    ensure_shared_directory()?;
    let value =
        password_security::temporary_password_checked(rotate).map_err(|error| error.to_string())?;
    if rotate {
        notify_reload()?;
    }
    Ok(value)
}

#[cfg(windows)]
fn ensure_shared_directory() -> Result<(), String> {
    if native_status()?.installed {
        let shared =
            librustdesk::platform::kfr_shared_app_dir(false).map_err(|error| error.to_string())?;
        let shared = shared.canonicalize().map_err(|error| error.to_string())?;
        let current = Config::path("")
            .canonicalize()
            .map_err(|error| error.to_string())?;
        if current != shared {
            return Err(
                "Reopen KenFutRemote to use the installed service's configuration directory".into(),
            );
        }
    }
    Ok(())
}

pub fn initialize_host() -> Result<(), String> {
    let mut watcher = ReloadWatcher::new(Config::path(RELOAD_FILE))?;
    if Config::get_id().is_empty() {
        return Err("The shared device ID is unavailable".into());
    }
    temporary_password(false)?;
    api::sync_same_account_secret()?;
    probe_hwcodec()?;
    let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().worker_threads(1)
        .thread_name("kfr-host-signal").build().map_err(|error| error.to_string())?;
    crate::multiproto::ws_signal_client::start_process(runtime.handle(), true, None);
    std::thread::Builder::new()
        .name("kfr-config-reload".into())
        .spawn(move || {
            let _runtime = runtime;
            loop {
                std::thread::sleep(RELOAD_INTERVAL);
                if let Err(error) = watcher.poll(reload_host) {
                    hbb_common::throttled_log!(
                        Duration::from_secs(15),
                        error,
                        "Service configuration reload failed: {error}"
                    );
                }
            }
        })
        .map_err(|error| format!("Could not start the service configuration watcher: {error}"))?;
    Ok(())
}

pub(crate) fn probe_hwcodec() -> Result<(), String> {
    #[cfg(any(windows, target_os = "macos"))]
    if scrap::codec::enable_hwcodec_option() {
        static PROBE: Mutex<bool> = Mutex::new(false);
        let mut started = PROBE.lock().unwrap();
        if !*started && !scrap::hwcodec::HwCodecConfig::already_set() {
            std::thread::Builder::new()
                .name("kfr-hwcodec-probe".into())
                .spawn(|| {
                    let config = scrap::hwcodec::check_available_hwcodec();
                    scrap::hwcodec::HwCodecConfig::set(config);
                    scrap::codec::Encoder::update(scrap::codec::EncodingUpdate::Check);
                })
                .map_err(|error| format!("Could not start the hardware codec probe: {error}"))?;
            *started = true;
        }
    }
    Ok(())
}

fn reload_host() -> Result<(), String> {
    use librustdesk::audio_service::{self, AUDIO_INPUT_OPTION};

    let previous = ServerConfig::get();
    let previous_audio = Config::get_option(AUDIO_INPUT_OPTION);
    reload_runtime_config().map_err(|error| error.to_string())?;
    if previous_audio != Config::get_option(AUDIO_INPUT_OPTION) {
        audio_service::restart();
    }
    api::sync_same_account_secret()?;
    crate::multiproto::ws_signal_client::refresh();
    if previous != ServerConfig::get() {
        Config::reset_online();
        RendezvousMediator::restart();
    }
    Ok(())
}

#[derive(Serialize)]
struct ReloadRequest {
    generation: String,
}

fn publish_reload(path: &Path) -> Result<(), String> {
    store_path(
        path.to_owned(),
        ReloadRequest {
            generation: Config::get_auto_password(24),
        },
    )
    .map_err(|_| "Could not notify the host to reload configuration".into())
}

struct ReloadWatcher {
    path: PathBuf,
    generation: Option<String>,
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use hbb_common::config::{APP_DIR, APP_NAME, LocalConfig};
    use std::{process::Command, thread, time::Instant};

    const CHILD_DIR: &str = "KFR_SHARED_CONFIG_TEST_DIR";
    const READY: &str = "test-host-ready";
    const API_SERVER: &str = "https://reload.example.test";

    fn wait_for(mut ready: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(8);
        while !ready() {
            assert!(Instant::now() < deadline, "shared state was not updated");
            thread::sleep(Duration::from_millis(10));
        }
    }

    pub(crate) fn verify_cross_process(directory: &Path) {
        let prior = ServerConfig::get();
        let api = serde_json::to_value(&prior).unwrap();
        let initial_otp = temporary_password(false).unwrap();
        let mut host = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "service::tests::host_observes_gui_changes"])
            .env(CHILD_DIR, directory)
            .spawn()
            .unwrap();
        wait_for(|| directory.join(READY).exists());

        let mutate = |method, parameters: serde_json::Value| {
            crate::rpc::call(method, &parameters.to_string()).unwrap()
        };
        let mut configuration = api.clone();
        configuration["api_server"] = API_SERVER.into();
        mutate("set_server_config", configuration);
        mutate(
            "set_permanent_password",
            serde_json::json!({"password": "TEST_PASSWORD"}),
        );
        LocalConfig::update_options(|options, _| {
            options.insert("access_token".into(), "TEST_TOKEN".into());
            options.insert("kfr-account-server".into(), format!("{API_SERVER}/"));
            options.insert("kfr-account-id-server".into(), prior.id_server.clone());
            options.insert("kfr-account-username".into(), "example-user".into());
            options.insert("kfr-account-ab-guid".into(), "example-book".into());
        })
        .unwrap();
        mutate(
            "set_allow_same_account",
            serde_json::json!({"enabled": true}),
        );
        let refreshed = mutate("refresh_one_time_password", serde_json::json!({}));
        assert_ne!(refreshed["one_time_password"], initial_otp);

        assert!(host.wait().unwrap().success());
        // 子进程使用服务端认证读取的同一个入口轮换口令。
        assert_ne!(
            temporary_password(false).unwrap(),
            refreshed["one_time_password"]
        );

        LocalConfig::update_options(|options, _| {
            for name in [
                "access_token",
                "kfr-account-server",
                "kfr-account-id-server",
                "kfr-account-username",
                "kfr-account-ab-guid",
            ] {
                options.remove(name);
            }
        })
        .unwrap();
        mutate(
            "set_permanent_password",
            serde_json::json!({"password": ""}),
        );
        mutate("set_server_config", api);
    }

    #[test]
    fn host_observes_gui_changes() {
        let Some(directory) = std::env::var_os(CHILD_DIR) else {
            return;
        };
        let directory = PathBuf::from(directory);
        *APP_NAME.write().unwrap() = "KenFutRemote".into();
        *APP_DIR.write().unwrap() = directory.to_str().unwrap().into();
        let mut watcher = ReloadWatcher::new(directory.join(RELOAD_FILE)).unwrap();
        assert!(!Config::has_permanent_password());
        let initial_otp = password_security::temporary_password();
        std::fs::write(directory.join(READY), []).unwrap();
        wait_for(|| {
            watcher.poll(reload_host).unwrap();
            ServerConfig::get().api_server == API_SERVER
                && Config::has_permanent_password()
                && librustdesk::embedded_cm::same_account_secret().is_some()
                && password_security::temporary_password() != initial_otp
        });
        password_security::update_temporary_password();
    }
}

impl ReloadWatcher {
    fn new(path: PathBuf) -> Result<Self, String> {
        let generation = Self::read(&path)?;
        Ok(Self { path, generation })
    }

    fn poll(&mut self, reload: impl FnOnce() -> Result<(), String>) -> Result<(), String> {
        let generation = Self::read(&self.path)?;
        if generation.is_some() && generation != self.generation {
            reload()?;
            self.generation = generation;
        }
        Ok(())
    }

    fn read(path: &Path) -> Result<Option<String>, String> {
        match std::fs::read_to_string(path) {
            Ok(generation) => Ok(Some(generation)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(format!(
                "Could not read service configuration generation: {error}"
            )),
        }
    }
}
