use std::{
    env, fmt, fs, io,
    net::{Ipv4Addr, TcpListener, UdpSocket},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
};

use serde::{Deserialize, Serialize};

use super::{cache_dir, find_binary, stop_child};

#[cfg(all(test, unix))]
mod forwarded_stream;

const BINARY: &str = if cfg!(windows) {
    "easytier-core.exe"
} else {
    "easytier-core"
};
const BINARY_ENV: &str = "KFR_EASYTIER_BIN";
const APOLLO_PORTS: [(Protocol, u16); 6] = [
    (Protocol::Tcp, 47984),
    (Protocol::Tcp, 47989),
    (Protocol::Tcp, 48010),
    (Protocol::Udp, 47998),
    (Protocol::Udp, 47999),
    (Protocol::Udp, 48000),
];

#[derive(Clone, Deserialize, PartialEq)]
pub struct MeshConfig {
    pub network_name: String,
    pub network_secret: String,
    pub mesh_ipv4: Ipv4Addr,
    pub peers: Vec<String>,
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub enum Protocol {
    Tcp,
    Udp,
}

pub struct PortForwardRule {
    pub protocol: Protocol,
    pub local_port: u16,
    pub remote_mesh_ip: Ipv4Addr,
    pub remote_port: u16,
}

impl PortForwardRule {
    pub fn apollo_with_offset(remote_mesh_ip: Ipv4Addr, offset: u16) -> [Self; 6] {
        APOLLO_PORTS.map(|(protocol, port)| Self {
            protocol,
            local_port: port + offset,
            remote_mesh_ip,
            remote_port: port,
        })
    }
}

pub fn allocate_apollo_forward_offset() -> io::Result<u16> {
    'candidate: for offset in (10_000..=16_900).step_by(100) {
        let mut tcp = Vec::with_capacity(3);
        let mut udp = Vec::with_capacity(3);
        for (protocol, port) in APOLLO_PORTS {
            let address = (Ipv4Addr::LOCALHOST, port + offset);
            let bound = match protocol {
                Protocol::Tcp => TcpListener::bind(address).map(|socket| tcp.push(socket)),
                Protocol::Udp => UdpSocket::bind(address).map(|socket| udp.push(socket)),
            };
            if let Err(error) = bound {
                if matches!(
                    error.kind(),
                    io::ErrorKind::AddrInUse | io::ErrorKind::PermissionDenied
                ) {
                    continue 'candidate;
                }
                return Err(error);
            }
        }
        return Ok(offset);
    }
    Err(io::Error::new(
        io::ErrorKind::AddrInUse,
        "No free EasyTier Apollo port family",
    ))
}

pub struct EasyTierArgs(Vec<String>);

impl EasyTierArgs {
    pub fn as_slice(&self) -> &[String] {
        &self.0
    }
}

impl fmt::Debug for EasyTierArgs {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("EasyTierArgs([redacted])")
    }
}

pub fn build_args(config: &MeshConfig, rules: &[PortForwardRule]) -> EasyTierArgs {
    let mut args = [
        "--no-tun",
        "--secure-mode",
        "--network-name",
        config.network_name.as_str(),
        "--ipv4",
        &format!("{}/16", config.mesh_ipv4),
        "--listeners",
        "tcp://0.0.0.0:0",
        "udp://0.0.0.0:0",
        "--disable-ipv6=false",
        &format!("--relay-network-whitelist={}", config.network_name),
    ]
    .map(str::to_owned)
    .to_vec();
    // no-TUN 会把发往本机 Mesh 地址的连接转发到本机回环端口。
    for (flag, protocol) in [
        ("--tcp-whitelist", Protocol::Tcp),
        ("--udp-whitelist", Protocol::Udp),
    ] {
        args.push(flag.into());
        args.extend(
            APOLLO_PORTS
                .iter()
                .filter(|(kind, _)| *kind == protocol)
                .map(|(_, port)| port.to_string()),
        );
    }
    args.push(if config.peers.is_empty() {
        "--peers".into()
    } else {
        // 将引导节点作为同一个选项的值传入，避免节点内容被识别为其他启动选项。
        format!("--peers={}", config.peers.join(","))
    });
    if !rules.is_empty() {
        args.push("--port-forward".into());
        args.extend(rules.iter().map(|rule| {
            let protocol = match rule.protocol {
                Protocol::Tcp => "tcp",
                Protocol::Udp => "udp",
            };
            format!(
                "{protocol}://127.0.0.1:{}/{}:{}",
                rule.local_port, rule.remote_mesh_ip, rule.remote_port
            )
        }));
    }
    EasyTierArgs(args)
}

#[derive(Serialize)]
pub struct EasyTierStatus {
    pub available: bool,
    pub running: bool,
    pub binary_path: Option<String>,
    pub mesh_ipv4: Option<Ipv4Addr>,
    pub peer_count: usize,
    pub last_error: Option<String>,
}

pub struct EasyTierSidecar {
    binary_path: Option<PathBuf>,
    log_dir: Option<PathBuf>,
    running: Option<Running>,
    last_error: Option<String>,
}

struct Running {
    child: Child,
    mesh_ipv4: Ipv4Addr,
    peer_count: usize,
    args: Vec<String>,
    network_secret: String,
}

impl Default for EasyTierSidecar {
    fn default() -> Self {
        Self {
            binary_path: discover_binary(),
            log_dir: None,
            running: None,
            last_error: None,
        }
    }
}

impl EasyTierSidecar {
    pub(crate) fn with_log_dir(log_dir: PathBuf) -> Self {
        let mut sidecar = Self::default();
        sidecar.log_dir = Some(log_dir);
        sidecar
    }

    pub(crate) fn refresh_binary(&mut self) {
        if self.binary_path.is_none() {
            self.binary_path = discover_binary();
        }
    }

    pub fn start(&mut self, config: &MeshConfig, rules: &[PortForwardRule]) -> io::Result<()> {
        let next_args = build_args(config, rules);
        if let Some(running) = self.running.as_mut()
            && running.child.try_wait()?.is_none()
            && running.args == next_args.as_slice()
            && running.network_secret == config.network_secret
        {
            return Ok(());
        }
        self.stop()?;
        let result = self.spawn(config, &next_args);
        self.last_error = result.as_ref().err().map(ToString::to_string);
        self.running = Some(Running {
            child: result?,
            mesh_ipv4: config.mesh_ipv4,
            peer_count: config.peers.len(),
            args: next_args.0,
            network_secret: config.network_secret.clone(),
        });
        Ok(())
    }

    pub fn stop(&mut self) -> io::Result<()> {
        let Some(running) = self.running.as_mut() else {
            return Ok(());
        };
        let result = stop_child(&mut running.child);
        if let Err(error) = &result {
            self.last_error = Some(error.to_string());
        } else {
            self.running = None;
        }
        result
    }

    pub fn status(&mut self) -> EasyTierStatus {
        if let Some(running) = &mut self.running {
            match running.child.try_wait() {
                Ok(Some(exit)) => {
                    self.running = None;
                    self.last_error = Some(format!("EasyTier exited ({exit})"));
                }
                Ok(None) => {}
                Err(error) => self.last_error = Some(error.to_string()),
            }
        }
        EasyTierStatus {
            available: self.binary_path.is_some(),
            running: self.running.is_some(),
            binary_path: self
                .binary_path
                .as_ref()
                .map(|path| path.display().to_string()),
            mesh_ipv4: self.running.as_ref().map(|running| running.mesh_ipv4),
            peer_count: self
                .running
                .as_ref()
                .map_or(0, |running| running.peer_count),
            last_error: self.last_error.clone(),
        }
    }

    fn spawn(&self, config: &MeshConfig, args: &EasyTierArgs) -> io::Result<Child> {
        let binary = self.binary_path.as_ref().ok_or_else(|| {
            io::Error::new(io::ErrorKind::NotFound, "EasyTier binary is unavailable")
        })?;
        let stderr_stdio = self
            .log_dir
            .as_deref()
            .and_then(|dir| open_sidecar_log(dir, "easytier.log"))
            .map(Stdio::from)
            .unwrap_or_else(Stdio::null);
        let mut command = Command::new(binary);
        command
            .args(args.as_slice())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(stderr_stdio);
        // EasyTier 启动时会打印配置。禁止从父进程继承 EasyTier 的配置与文件日志选项。
        for (key, _) in env::vars_os() {
            if key
                .to_string_lossy()
                .to_ascii_uppercase()
                .starts_with("ET_")
            {
                command.env_remove(key);
            }
        }
        command.env("ET_NETWORK_SECRET", &config.network_secret).spawn()
    }
}

impl Drop for EasyTierSidecar {
    fn drop(&mut self) {
        if let Err(error) = self.stop() {
            hbb_common::log::error!("Could not stop EasyTier: {error}");
        }
    }
}

fn open_sidecar_log(dir: &Path, filename: &str) -> Option<fs::File> {
    fs::create_dir_all(dir).ok()?;
    fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(dir.join(filename))
        .ok()
}

fn discover_binary() -> Option<PathBuf> {
    if let Some(path) = env::var_os(BINARY_ENV).filter(|value| !value.is_empty()) {
        return executable(Path::new(&path));
    }
    let exe = env::current_exe().ok();
    find_binary(
        exe.as_deref().and_then(Path::parent),
        cache_dir().as_deref(),
        &[BINARY],
        executable,
    )
        .or_else(|| {
            if cfg!(windows) {
                let program_files = env::var_os("ProgramFiles")
                    .map_or_else(|| PathBuf::from(r"C:\Program Files"), PathBuf::from);
                return executable(&program_files.join("EasyTier").join(BINARY));
            }
            ["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin"]
                .iter()
                .find_map(|dir| executable(&Path::new(dir).join(BINARY)))
        })
        .or_else(|| {
            env::var_os("PATH").and_then(|paths| {
                env::split_paths(&paths)
                    .filter(|dir| dir.is_absolute())
                    .find_map(|dir| executable(&dir.join(BINARY)))
            })
        })
}

fn executable(path: &Path) -> Option<PathBuf> {
    let path = fs::canonicalize(path).ok()?;
    let metadata = path.metadata().ok()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if metadata.permissions().mode() & 0o111 == 0 {
            return None;
        }
    }
    if cfg!(windows) && !path.with_file_name("Packet.dll").is_file() {
        return None;
    }
    metadata.is_file().then_some(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> MeshConfig {
        MeshConfig {
            network_name: "kfr-u-test".into(),
            network_secret: "TEST_TOKEN".into(),
            mesh_ipv4: Ipv4Addr::new(10, 144, 2, 3),
            peers: vec!["tcp://example.test:11010".into()],
        }
    }

    #[test]
    fn apollo_uses_loopback_forwarding_and_no_tun() {
        let args = build_args(
            &config(),
            &PortForwardRule::apollo_with_offset(Ipv4Addr::new(10, 144, 4, 5), 10_000),
        );
        assert_eq!(
            args.as_slice(),
            [
                "--no-tun",
                "--secure-mode",
                "--network-name",
                "kfr-u-test",
                "--ipv4",
                "10.144.2.3/16",
                "--listeners",
                "tcp://0.0.0.0:0",
                "udp://0.0.0.0:0",
                "--disable-ipv6=false",
                "--relay-network-whitelist=kfr-u-test",
                "--tcp-whitelist",
                "47984",
                "47989",
                "48010",
                "--udp-whitelist",
                "47998",
                "47999",
                "48000",
                "--peers=tcp://example.test:11010",
                "--port-forward",
                "tcp://127.0.0.1:57984/10.144.4.5:47984",
                "tcp://127.0.0.1:57989/10.144.4.5:47989",
                "tcp://127.0.0.1:58010/10.144.4.5:48010",
                "udp://127.0.0.1:57998/10.144.4.5:47998",
                "udp://127.0.0.1:57999/10.144.4.5:47999",
                "udp://127.0.0.1:58000/10.144.4.5:48000",
            ],
        );
        assert!(!format!("{args:?}").contains("TEST_TOKEN"));
    }

    #[test]
    fn peer_entries_cannot_introduce_another_command_option() {
        let mut config = config();
        config.peers.push("--file-log-level".into());
        let args = build_args(&config, &[]);
        assert!(!args.as_slice().iter().any(|arg| arg == "--file-log-level"));
        assert_eq!(
            args.as_slice().last().unwrap(),
            "--peers=tcp://example.test:11010,--file-log-level"
        );
        config.peers.clear();
        assert_eq!(
            build_args(&config, &[]).as_slice().last().unwrap(),
            "--peers"
        );
    }

    #[test]
    fn bundled_binary_wins_over_legacy_and_cached_binaries() {
        let root = tempfile::tempdir_in(".").unwrap();
        let cache = root.path().join("cache");
        let (directory, sidecars) = if cfg!(target_os = "macos") {
            (
                root.path().join("Example.app/Contents/MacOS"),
                root.path().join("Example.app/Contents/Resources/sidecars"),
            )
        } else {
            (root.path().join("app"), root.path().join("app/sidecars"))
        };
        for dir in [&cache, &directory, &sidecars] {
            fs::create_dir_all(dir).unwrap();
            let path = dir.join(BINARY);
            fs::write(&path, "test executable").unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
            }
            #[cfg(windows)]
            fs::write(dir.join("Packet.dll"), "test companion file").unwrap();
        }
        assert_eq!(
            find_binary(Some(&directory), Some(&cache), &[BINARY], executable),
            Some(sidecars.join(BINARY).canonicalize().unwrap())
        );
    }

    #[test]
    fn missing_binary_is_unavailable_and_reports_a_safe_error() {
        let directory = tempfile::tempdir_in(".").unwrap();
        let mut sidecar = EasyTierSidecar {
            binary_path: executable(&directory.path().join(BINARY)),
            log_dir: None,
            running: None,
            last_error: None,
        };
        assert_eq!(
            sidecar.start(&config(), &[]).unwrap_err().kind(),
            io::ErrorKind::NotFound
        );
        let status = serde_json::to_value(sidecar.status()).unwrap();
        assert_eq!(status["available"], false);
        assert_eq!(status["running"], false);
        assert_eq!(status["last_error"], "EasyTier binary is unavailable");
        assert!(!status.to_string().contains("TEST_TOKEN"));
        sidecar.stop().unwrap();
    }
}
