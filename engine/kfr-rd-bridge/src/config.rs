use std::{
    collections::{HashMap, HashSet},
    ffi::CString,
    path::PathBuf,
    sync::{Arc, Mutex, RwLock},
    time::Duration,
};

use hbb_common::{
    config::{self, APP_DIR, APP_NAME, Config},
    tokio::{self, runtime::Runtime, sync::mpsc},
};
use librustdesk::{
    RendezvousMediator,
    embedded_cm::{self, IncomingEvent, IncomingEventKind},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    assembly::Assembly,
    ffi::{EventCallback, INVALID, UNAVAILABLE},
    session::Connection,
};

pub(crate) static LIFECYCLE: Mutex<()> = Mutex::new(());
pub(crate) static RPC: Mutex<()> = Mutex::new(());
pub(crate) static STATE: Mutex<Option<Bridge>> = Mutex::new(None);

pub(crate) const OPTION_KFR_SIGNAL_WS_URL: &str = "kfr-signal-ws-url";
pub(crate) const OPTION_KFR_UDP_RELAY_ADDR: &str = "kfr-udp-relay-addr";
pub(crate) const OPTION_KFR_STUN_ADDR: &str = "kfr-stun-addr";
pub(crate) const OPTION_KFR_DERP_WS_URL: &str = "kfr-derp-ws-url";
pub(crate) const OPTION_KFR_APOLLO_ENABLED: &str = "kfr-apollo-host-enabled";
pub(crate) const OPTION_KFR_APOLLO_VIRTUAL_DISPLAY: &str = "kfr-apollo-virtual-display";
const OPTION_KFR_ACCESS_CODE: &str = "kfr-access-code";

pub(crate) type Callback<T> = RwLock<Option<(T, usize)>>;

pub(crate) struct Bridge {
    pub(crate) assembly: Arc<Mutex<Assembly>>,
    pub(crate) sessions: HashMap<u64, Arc<Connection>>,
    pub(crate) runtime: Runtime,
    pub(crate) events: Events,
    pub(crate) online_peers: Arc<RwLock<HashSet<String>>>,
}

#[derive(Clone, Default)]
pub(crate) struct Events {
    callback: Arc<Callback<EventCallback>>,
    sender: Option<mpsc::UnboundedSender<Value>>,
}

impl Events {
    pub(crate) fn channel() -> (Self, mpsc::UnboundedReceiver<Value>) {
        let (sender, receiver) = mpsc::unbounded_channel();
        (
            Self {
                sender: Some(sender),
                ..Self::default()
            },
            receiver,
        )
    }

    pub(crate) fn emit(&self, event: Value) {
        if let Some(sender) = &self.sender {
            // 接收方关闭时表示桥接正在退出。
            sender.send(event).ok();
        }
    }
}

#[derive(Deserialize, PartialEq, Serialize)]
pub(crate) struct ServerConfig {
    pub(crate) id_server: String,
    pub(crate) relay_server: String,
    pub(crate) api_server: String,
    pub(crate) key: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub(crate) signal_ws_url: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub(crate) udp_relay_addr: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub(crate) stun_addr: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub(crate) derp_ws_url: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub(crate) access_code: String,
}

impl ServerConfig {
    pub(crate) fn get() -> Self {
        let mut options = Config::get_options();
        Self {
            id_server: options
                .remove("custom-rendezvous-server")
                .unwrap_or_default(),
            relay_server: options.remove("relay-server").unwrap_or_default(),
            api_server: options.remove("api-server").unwrap_or_default(),
            key: options.remove("key").unwrap_or_default(),
            signal_ws_url: options.remove(OPTION_KFR_SIGNAL_WS_URL).unwrap_or_default(),
            udp_relay_addr: options.remove(OPTION_KFR_UDP_RELAY_ADDR).unwrap_or_default(),
            stun_addr: options.remove(OPTION_KFR_STUN_ADDR).unwrap_or_default(),
            derp_ws_url: options.remove(OPTION_KFR_DERP_WS_URL).unwrap_or_default(),
            access_code: options.remove(OPTION_KFR_ACCESS_CODE).unwrap_or_default(),
        }
    }

    pub(crate) fn save(&self) -> Result<Self, String> {
        let previous = Self::get();
        let same_server = self.id_server.trim() == previous.id_server
            && self.relay_server.trim() == previous.relay_server
            && self.api_server.trim() == previous.api_server
            && self.key.trim() == previous.key;
        let transport = if same_server && self.signal_ws_url.is_empty() && self.udp_relay_addr.is_empty()
            && self.stun_addr.is_empty() && self.derp_ws_url.is_empty() && self.access_code.is_empty()
        {
            &previous
        } else {
            self
        };
        let options = [
            ("custom-rendezvous-server", self.id_server.trim()),
            ("relay-server", self.relay_server.trim()),
            ("api-server", self.api_server.trim()),
            ("key", self.key.trim()),
            (OPTION_KFR_SIGNAL_WS_URL, transport.signal_ws_url.trim()),
            (OPTION_KFR_UDP_RELAY_ADDR, transport.udp_relay_addr.trim()),
            (OPTION_KFR_STUN_ADDR, transport.stun_addr.trim()),
            (OPTION_KFR_DERP_WS_URL, transport.derp_ws_url.trim()),
            (OPTION_KFR_ACCESS_CODE, transport.access_code.trim()),
        ];
        if options
            .iter()
            .any(|(_, value)| value.contains('\0') || value.len() > 4096)
        {
            return Err("Invalid server configuration".into());
        }
        Config::update_options(&options).map_err(|_| "Could not save server configuration")?;
        crate::multiproto::ws_signal_client::refresh();
        crate::api::sync_same_account_secret()?;
        Config::reset_online();
        RendezvousMediator::restart();
        crate::service::notify_reload()?;
        Ok(Self::get())
    }
}

pub(crate) fn init(path: &str) -> Result<(), i32> {
    let _lifecycle = LIFECYCLE.lock().map_err(|_| UNAVAILABLE)?;
    let path = PathBuf::from(path);
    if !path.is_absolute() {
        return Err(INVALID);
    }
    *APP_NAME.write().map_err(|_| UNAVAILABLE)? = "KenFutRemote".to_owned();
    #[cfg(windows)]
    let (path, service_running) = {
        use librustdesk::platform;

        let running = platform::is_service_running("KenFutRemote");
        let installed = running || platform::is_installed_daemon();
        let path = if installed {
            platform::kfr_shared_app_dir(false).map_err(|_| UNAVAILABLE)?
        } else {
            path
        };
        (path, running)
    };
    std::fs::create_dir_all(&path).map_err(|_| UNAVAILABLE)?;
    let path = std::fs::canonicalize(path).map_err(|_| UNAVAILABLE)?;
    #[cfg(windows)]
    let path = {
        // 本地配置使用普通 Windows 路径，保留非磁盘根路径的原有前缀。
        use std::path::{Component, Prefix};
        match path.components().next() {
            Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::VerbatimDisk(_)) => {
                PathBuf::from(path.to_str().ok_or(INVALID)?.trim_start_matches(r"\\?\"))
            }
            _ => path,
        }
    };
    let path = path.to_str().ok_or(INVALID)?;
    {
        // RustDesk 在进程中缓存身份和配置，目录必须在第一次访问前固定。
        let mut directory = APP_DIR.write().map_err(|_| UNAVAILABLE)?;
        if !directory.is_empty() && directory.as_str() != path {
            return Err(UNAVAILABLE);
        }
        *directory = path.to_owned();
    }
    let mut state = STATE.lock().map_err(|_| UNAVAILABLE)?;
    if state.is_some() {
        return Ok(());
    }
    #[cfg(target_os = "macos")]
    let service_running = crate::service::managed_host_installed().map_err(|_| UNAVAILABLE)?;
    #[cfg(not(any(windows, target_os = "macos")))]
    let service_running = false;
    crate::diagnostics::init(std::path::Path::new(path));
    crate::diagnostics::record_event(
        hbb_common::log::Level::Info,
        "kfr_rd_bridge::config",
        format!("bridge initialized config_dir={path}"),
    );
    if Config::get_id().is_empty() {
        return Err(UNAVAILABLE);
    }
    crate::api::sync_same_account_secret().map_err(|_| UNAVAILABLE)?;
    crate::service::probe_hwcodec().map_err(|_| UNAVAILABLE)?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .worker_threads(2)
        .thread_name("kfr-rd")
        .build()
        .map_err(|_| UNAVAILABLE)?;
    #[cfg(windows)]
    let assembly_dir = PathBuf::from(std::env::var_os("LOCALAPPDATA").ok_or(UNAVAILABLE)?)
        .join("KenFutRemote");
    #[cfg(not(windows))]
    let assembly_dir = PathBuf::from(path);
    let assembly = Arc::new(Mutex::new(Assembly::new(assembly_dir)));
    if Config::get_option(OPTION_KFR_APOLLO_ENABLED) == "Y" {
        let virtual_display = Config::get_option(OPTION_KFR_APOLLO_VIRTUAL_DISPLAY) == "Y";
        let startup_assembly = assembly.clone();
        runtime.spawn_blocking(move || {
            if let Ok(mut guard) = startup_assembly.lock()
                && let Err(error) = guard.apollo.set_enabled(true, virtual_display)
            {
                hbb_common::log::warn!("Could not auto-start managed Apollo host: {error}");
            }
        });
    }
    crate::multiproto::ws_signal_client::start_process(
        runtime.handle(), !service_running, Some(assembly.clone()),
    );
    let (events, mut receiver) = Events::channel();
    let callback = events.callback.clone();
    runtime.spawn(async move {
        while let Some(event) = receiver.recv().await {
            let Ok(callback) = callback.read() else {
                break;
            };
            if let Some((callback, context)) = *callback
                && let Ok(json) = CString::new(event.to_string())
            {
                unsafe { callback(json.as_ptr(), context as *mut _) };
            }
        }
    });
    let status_events = events.clone();
    runtime.spawn(async move {
        let mut timer = tokio::time::interval(Duration::from_secs(1));
        let mut previous = online_state();
        let mut lan_peers = librustdesk::lan::online_peer_ids();
        loop {
            timer.tick().await;
            let status = online_state();
            if previous != status {
                status_events.emit(json!({"type": "online_state", "online_state": status}));
                previous = status;
            }
            let seen = librustdesk::lan::online_peer_ids();
            if seen != lan_peers {
                lan_peers = seen;
                status_events.emit(json!({"type": "peers_changed"}));
            }
        }
    });
    let incoming_events = events.clone();
    embedded_cm::set_hook(move |event| incoming_events.emit(incoming_json(event)));
    #[cfg(windows)]
    let stop_lan_listener = Arc::new(std::sync::atomic::AtomicBool::new(false));
    if !service_running {
        #[cfg(not(windows))]
        runtime.spawn(RendezvousMediator::start_embedded());
        #[cfg(windows)]
        {
            let host = runtime.spawn(RendezvousMediator::start_embedded());
            let stop_lan_listener = Arc::clone(&stop_lan_listener);
            runtime.spawn(async move {
                wait_for_windows_service().await;
                host.abort();
                crate::multiproto::ws_signal_client::set_host_mode(false);
                stop_lan_listener.store(true, std::sync::atomic::Ordering::Relaxed);
            });
        }
        static LAN_LISTENER: std::sync::Once = std::sync::Once::new();
        LAN_LISTENER.call_once(move || {
            let _ = std::thread::Builder::new()
                .name("kfr-lan-listen".to_owned())
                .spawn(move || {
                    #[cfg(windows)]
                    let result = librustdesk::lan::start_listening_until(|| {
                        stop_lan_listener.load(std::sync::atomic::Ordering::Relaxed)
                    });
                    #[cfg(not(windows))]
                    let result = librustdesk::lan::start_listening();
                    if let Err(err) = result {
                        hbb_common::log::warn!("LAN discovery listener failed to start: {err}");
                    }
                });
        });
    }
    let _ = std::thread::Builder::new()
        .name("kfr-lan-discover".to_owned())
        .spawn(|| {
            if let Err(err) = librustdesk::lan::discover() {
                hbb_common::log::debug!("Initial LAN discovery failed: {err}");
            }
        });
    runtime.spawn_blocking(crate::api::sync_self_device_if_logged_in);
    *state = Some(Bridge {
        assembly,
        runtime,
        events,
        sessions: HashMap::new(),
        online_peers: Arc::default(),
    });
    Ok(())
}

#[cfg(windows)]
async fn wait_for_windows_service() {
    let mut interval = tokio::time::interval(Duration::from_secs(1));
    loop {
        interval.tick().await;
        if librustdesk::platform::is_service_running("KenFutRemote") {
            return;
        }
    }
}

pub(crate) fn shutdown() {
    let _lifecycle = LIFECYCLE.lock().unwrap();
    let _rpc = RPC.lock().unwrap();
    let bridge = STATE.lock().unwrap().take();
    if let Some(bridge) = bridge {
        crate::multiproto::ws_signal_client::stop_process();
        *bridge.events.callback.write().unwrap() = None;
        embedded_cm::clear_hook();
        for session in bridge.sessions.into_values() {
            session.stop();
        }
        drop(bridge.runtime);
        let mut assembly = bridge.assembly.lock().unwrap();
        if let Err(error) = assembly.stop_mesh() {
            hbb_common::log::error!("Could not stop EasyTier during bridge shutdown: {error}");
        }
        if let Err(error) = assembly.apollo.stop() {
            hbb_common::log::error!("Could not stop Apollo during bridge shutdown: {error}");
        }
        Config::reset_online();
    }
}

fn incoming_json(event: IncomingEvent) -> Value {
    let IncomingEvent {
        kind,
        conn_id,
        peer_id,
        name,
        ip,
    } = event;
    match kind {
        IncomingEventKind::Request => json!({
            "type": "incoming_request", "conn_id": conn_id, "peer_id": peer_id,
            "name": name, "ip": ip.to_string(), "authorized": false
        }),
        IncomingEventKind::Connected => json!({
            "type": "incoming_connected", "conn_id": conn_id, "peer_id": peer_id,
            "name": name, "ip": ip.to_string()
        }),
        IncomingEventKind::Closed => json!({
            "type": "incoming_closed", "conn_id": conn_id, "peer_id": peer_id
        }),
    }
}

pub(crate) fn set_event_callback(callback: Option<EventCallback>, context: usize) {
    let _lifecycle = LIFECYCLE.lock().unwrap();
    let events = STATE
        .lock()
        .unwrap()
        .as_ref()
        .map(|bridge| bridge.events.clone());
    if let Some(events) = events {
        *events.callback.write().unwrap() = callback.map(|callback| (callback, context));
        if callback.is_some() {
            events.emit(json!({"type": "online_state", "online_state": online_state()}));
        }
    }
}

pub(crate) fn online_state() -> &'static str {
    match config::get_online_state() {
        1.. => "online",
        0 => "connecting",
        _ => "offline",
    }
}
