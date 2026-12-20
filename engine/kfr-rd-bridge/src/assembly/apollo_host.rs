use std::{
    env, fs,
    future::Future,
    io,
    io::Write,
    net::{Ipv4Addr, TcpListener},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::Arc,
};

use hbb_common::{
    base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD},
    rand::{RngCore, rngs::OsRng},
    sha2::{Digest, Sha256},
};
use serde::Serialize;
use serde_json::json;

use super::{cache_dir, find_binary, stop_child};

mod http;

pub use http::submit_local_pin;
pub(crate) use http::{PIN_REJECTED, probe, validate_pair};

pub const HTTP_PORT: u16 = 47989;
pub const HTTPS_PORT: u16 = HTTP_PORT - 5;
pub const ADMIN_PORT: u16 = HTTP_PORT + 1;
const ADMIN_USER: &str = "kfr-assembly";
const CONFIG: &str = "kfr-apollo.conf";
const BIN_ENV: &str = "KFR_APOLLO_BIN";

#[derive(Serialize)]
pub struct ApolloHostStatus {
    pub available: bool,
    pub running: bool,
    pub binary_path: Option<PathBuf>,
    pub https_port: u16,
    pub http_port: u16,
    pub admin_port: u16,
    pub supports_virtual_display: bool,
    pub supports_hdr: bool,
    pub last_error: Option<String>,
}

pub struct ApolloHostSidecar {
    config_dir: PathBuf,
    binary_path: Option<PathBuf>,
    running: Option<Running>,
    virtual_display: bool,
    last_error: Option<String>,
    pin_submission: Arc<hbb_common::tokio::sync::Mutex<()>>,
}

struct ManagedInstall {
    home: PathBuf,
    config: PathBuf,
    password: String,
}

struct Running {
    child: Child,
    password: String,
    hdr: bool,
}

impl ApolloHostSidecar {
    pub fn new(config_dir: PathBuf, virtual_display: bool) -> Self {
        Self {
            config_dir,
            binary_path: discover_binary(),
            running: None,
            virtual_display,
            last_error: None,
            pin_submission: Arc::default(),
        }
    }

    pub fn start(&mut self) -> io::Result<()> {
        if self.status().running {
            return Ok(());
        }
        self.refresh_binary();
        let result = self.spawn();
        self.last_error = result.as_ref().err().map(ToString::to_string);
        self.running = Some(result?);
        Ok(())
    }

    pub(crate) fn refresh_binary(&mut self) {
        if self.binary_path.is_none() {
            self.binary_path = discover_binary();
        }
    }

    pub(crate) fn set_enabled(&mut self, enabled: bool, virtual_display: bool) -> io::Result<()> {
        if !enabled {
            return self.stop();
        }
        if self.virtual_display != virtual_display {
            self.stop()?;
            self.virtual_display = virtual_display;
        }
        self.start()
    }

    pub fn stop(&mut self) -> io::Result<()> {
        let Some(running) = self.running.as_mut() else {
            return Ok(());
        };
        let result = stop_child(&mut running.child);
        self.last_error = result.as_ref().err().map(ToString::to_string);
        if result.is_ok() {
            self.running = None;
        }
        result
    }

    pub fn status(&mut self) -> ApolloHostStatus {
        if let Some(running) = &mut self.running {
            match running.child.try_wait() {
                Ok(Some(exit)) => {
                    self.running = None;
                    self.last_error = Some(format!("Apollo exited ({exit})"));
                }
                Ok(None) => {}
                Err(error) => self.last_error = Some(error.to_string()),
            }
        }
        ApolloHostStatus {
            available: self.binary_path.is_some(),
            running: self.running.is_some(),
            binary_path: self.binary_path.clone(),
            https_port: HTTPS_PORT,
            http_port: HTTP_PORT,
            admin_port: ADMIN_PORT,
            supports_virtual_display: self.supports_virtual_display(),
            supports_hdr: self.running.as_ref().is_some_and(|running| running.hdr),
            last_error: self.last_error.clone(),
        }
    }

    pub fn submit_pin(
        &mut self,
        pin: String,
        client_name: String,
    ) -> impl Future<Output = Result<(), String>> + use<> {
        self.status();
        let password = self
            .running
            .as_ref()
            .map(|running| running.password.clone());
        let client = password.as_ref().map(|_| {
            http::managed_client(&app_data(&self.config_dir.join("apollo-host")).join("host.crt"))
        });
        let pin_submission = self.pin_submission.clone();
        async move {
            let password = password.ok_or("Managed Apollo host is not running")?;
            let client = client.ok_or("Managed Apollo host is not running")??;
            // Apollo 的新登录会使上次登录的 Cookie 失效。
            let _submission = pin_submission.lock().await;
            http::submit(
                client,
                ADMIN_PORT,
                ADMIN_USER,
                &password,
                &pin,
                &client_name,
            )
            .await
        }
    }

    pub(crate) fn running_pid(&mut self) -> Option<u32> {
        self.status();
        self.running.as_ref().map(|running| running.child.id())
    }

    pub(crate) fn set_hdr(&mut self, pid: u32, hdr: bool) {
        if let Some(running) = &mut self.running
            && running.child.id() == pid
        {
            running.hdr = hdr;
        }
    }

    fn supports_virtual_display(&self) -> bool {
        cfg!(windows) && self.binary_path.as_ref().is_some_and(|path| {
            path.file_stem().is_some_and(|name| name.eq_ignore_ascii_case("Apollo"))
                || path.parent().is_some_and(|dir| {
                    dir.file_name().is_some_and(|name| name.eq_ignore_ascii_case("Apollo"))
                        && !dir.parent().and_then(Path::file_name).is_some_and(|name| {
                            name.eq_ignore_ascii_case("sidecars") || name.eq_ignore_ascii_case("bin")
                        })
                })
        })
    }

    fn spawn(&self) -> io::Result<Running> {
        let binary = self.binary_path.as_ref().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                "Apollo/Sunshine binary is unavailable",
            )
        })?;
        // 已运行的个人 Sunshine 可能使用同一组端口。
        for port in [HTTP_PORT, HTTPS_PORT, ADMIN_PORT] {
            TcpListener::bind((Ipv4Addr::LOCALHOST, port)).map_err(|error| {
                io::Error::new(error.kind(), format!("Apollo port {port}: {error}"))
            })?;
        }
        let managed = self.prepare()?;
        #[cfg(windows)]
        let binary = stage_windows_runtime(binary, &managed.home)?;
        let directory = binary.parent().ok_or(io::ErrorKind::InvalidInput)?;
        let log_dir = self.config_dir.join("logs");
        let stderr_stdio = fs::create_dir_all(&log_dir)
            .ok()
            .and_then(|()| {
                fs::OpenOptions::new()
                    .create(true)
                    .write(true)
                    .truncate(true)
                    .open(log_dir.join("apollo-stderr.log"))
                    .ok()
            })
            .map(Stdio::from)
            .unwrap_or_else(Stdio::null);
        let mut command = Command::new(&binary);
        command
            .current_dir(directory)
            .arg(&managed.config)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(stderr_stdio);
        #[cfg(unix)]
        command
            .env("HOME", &managed.home)
            .env_remove("CONFIGURATION_DIRECTORY")
            .env_remove("SUNSHINE_MIGRATE_CONFIG")
            .env("XDG_CONFIG_HOME", managed.home.join(".config"))
            .env("XDG_DATA_HOME", managed.home.join(".local/share"))
            .env("XDG_CACHE_HOME", managed.home.join(".cache"));
        #[cfg(windows)]
        command.env(
            "PATH",
            env::join_paths(
                std::iter::once(directory.to_path_buf())
                    .chain(env::split_paths(&env::var_os("PATH").unwrap_or_default())),
            )
            .map_err(io::Error::other)?,
        );
        Ok(Running {
            child: command.spawn()?,
            password: managed.password,
            hdr: false,
        })
    }

    fn prepare(&self) -> io::Result<ManagedInstall> {
        fs::create_dir_all(&self.config_dir)?;
        let config_dir = self.config_dir.canonicalize()?;
        let home = config_dir.join("apollo-host");
        let app_data = app_data(&home);
        fs::create_dir_all(&app_data)?;
        let password = load_or_create_password(&home.join("admin-password"))?;
        let hash = Sha256::digest([password.as_bytes(), ADMIN_USER.as_bytes()].concat());
        // Sunshine 将 SHA-256 字节倒序编码为大写十六进制。
        let digest: String = hash
            .iter()
            .rev()
            .map(|byte| format!("{byte:02X}"))
            .collect();
        let credentials = json!({"username": ADMIN_USER, "password": digest, "salt": ADMIN_USER});
        private_write(
            &app_data.join("admin.json"),
            credentials.to_string().as_bytes(),
            false,
        )?;

        let mut desktop = json!({"name":"Desktop"});
        if self.supports_virtual_display() {
            desktop["virtual-display"] = json!(self.virtual_display);
        }
        let apps = json!({"env":{},"apps":[desktop]});
        private_write(&app_data.join("apps.json"), apps.to_string().as_bytes(), false)?;
        let mut settings = format!(
            "origin_web_ui_allowed = pc\nupnp = disabled\nport = {HTTP_PORT}\n\
             fec_percentage = 20\nhevc_mode = 3\nav1_mode = 3\nmin_threads = 2\n\
             file_state = pairings.json\ncredentials_file = admin.json\nfile_apps = apps.json\n\
             cert = host.crt\npkey = host.key\nlog_path = host.log\nmin_log_level = warning\n"
        );
        if cfg!(windows) && self.virtual_display {
            settings.push_str("always_use_virtual_display = enabled\n");
        }
        let config = config_dir.join(CONFIG);
        private_write(&config, settings.as_bytes(), false)?;
        Ok(ManagedInstall {
            home,
            config,
            password,
        })
    }
}

impl Drop for ApolloHostSidecar {
    fn drop(&mut self) {
        if let Err(error) = self.stop() {
            hbb_common::log::error!("Could not stop Apollo: {error}");
        }
    }
}

fn app_data(home: &Path) -> PathBuf {
    home.join(if cfg!(windows) {
        "config"
    } else {
        ".config/sunshine"
    })
}

fn load_or_create_password(path: &Path) -> io::Result<String> {
    if !path.try_exists()? {
        let mut bytes = [0_u8; 32];
        OsRng
            .try_fill_bytes(&mut bytes)
            .map_err(|error| io::Error::other(error.to_string()))?;
        let password = URL_SAFE_NO_PAD.encode(bytes);
        match private_write(path, password.as_bytes(), true) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
    let metadata = path.symlink_metadata()?;
    if !metadata.is_file() {
        return Err(io::Error::other("Invalid Apollo admin credential file"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if metadata.permissions().mode() & 0o777 != 0o600 {
            return Err(io::Error::other(
                "Apollo admin credential file must have mode 0600",
            ));
        }
    }
    let password = fs::read_to_string(path)?;
    if URL_SAFE_NO_PAD
        .decode(&password)
        .is_ok_and(|bytes| bytes.len() == 32)
    {
        Ok(password)
    } else {
        Err(io::Error::other("Invalid Apollo admin credential file"))
    }
}

fn private_write(path: &Path, bytes: &[u8], create: bool) -> io::Result<()> {
    let directory = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    let mut file = tempfile::NamedTempFile::new_in(directory)?;
    file.write_all(bytes)?;
    if create {
        file.persist_noclobber(path)?;
    } else {
        file.persist(path)?;
    }
    Ok(())
}

#[cfg(any(windows, test))]
fn stage_windows_runtime(binary: &Path, home: &Path) -> io::Result<PathBuf> {
    // Windows Sunshine 在可执行文件旁读资源和 DLL，并在 config 中保存显示状态。
    let source_dir = binary.parent().ok_or(io::ErrorKind::InvalidInput)?;
    for name in ["assets", "tools", "scripts"] {
        let source = source_dir.join(name);
        if source.try_exists()? {
            copy_runtime_dir(&source, &home.join(name))?;
        }
    }
    for entry in fs::read_dir(source_dir)? {
        let source = entry?.path();
        if source.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("dll"))
            && let Some(name) = source.file_name()
        {
            stage_windows_file(&source, &home.join(name))?;
        }
    }
    let path = home.join("sunshine.exe");
    stage_windows_file(binary, &path)?;
    Ok(path)
}

#[cfg(any(windows, test))]
fn stage_windows_file(source: &Path, target: &Path) -> io::Result<()> {
    let directory = target.parent().ok_or(io::ErrorKind::InvalidInput)?;
    let mut staged = tempfile::NamedTempFile::new_in(directory)?;
    io::copy(&mut fs::File::open(source)?, &mut staged)?;
    staged.persist(target)?;
    Ok(())
}

#[cfg(any(windows, test))]
fn copy_runtime_dir(source: &Path, target: &Path) -> io::Result<()> {
    fs::create_dir_all(target)?;
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        let target = target.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_runtime_dir(&entry.path(), &target)?;
        } else {
            stage_windows_file(&entry.path(), &target)?;
        }
    }
    Ok(())
}

fn discover_binary() -> Option<PathBuf> {
    const NAMES: &[&str] = if cfg!(windows) {
        &["apollo/apollo.exe", "apollo/sunshine.exe", "apollo.exe", "sunshine.exe"]
    } else {
        &[
            "apollo/Sunshine.app/Contents/MacOS/Sunshine",
            "apollo/Sunshine.app/Contents/MacOS/sunshine",
            "apollo/sunshine",
            "apollo",
            "sunshine",
        ]
    };
    if let Some(path) = env::var_os(BIN_ENV).filter(|value| !value.is_empty()) {
        return executable(Path::new(&path));
    }
    let exe = env::current_exe().ok();
    if let Some(binary) = find_binary(exe.as_deref().and_then(Path::parent), cache_dir().as_deref(), NAMES, executable) {
        return Some(binary);
    }
    if cfg!(windows) {
        let program_files = env::var_os("ProgramFiles")
            .map_or_else(|| PathBuf::from(r"C:\Program Files"), PathBuf::from);
        return ["Apollo/sunshine.exe", "Sunshine/sunshine.exe"]
            .iter()
            .find_map(|name| executable(&program_files.join(name)));
    }
    let standard: &[&str] = if cfg!(target_os = "macos") {
        &[
            "/Applications/Sunshine.app/Contents/MacOS/Sunshine",
            "/Applications/Sunshine.app/Contents/MacOS/sunshine",
            "/opt/homebrew/bin/sunshine",
            "/usr/local/bin/sunshine",
        ]
    } else {
        &["/usr/local/bin/sunshine", "/usr/bin/sunshine"]
    };
    standard.iter().find_map(|path| executable(Path::new(path)))
}

fn executable(path: &Path) -> Option<PathBuf> {
    let path = path.canonicalize().ok()?;
    let metadata = path.metadata().ok()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if metadata.permissions().mode() & 0o111 == 0 {
            return None;
        }
    }
    metadata.is_file().then_some(path)
}

#[cfg(test)]
mod tests;
