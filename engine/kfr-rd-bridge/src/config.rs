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
    ffi::{EventCallback, INVALID, UNAVAILABLE},
    session::Connection,
};

pub(crate) static LIFECYCLE: Mutex<()> = Mutex::new(());
pub(crate) static RPC: Mutex<()> = Mutex::new(());
pub(crate) static STATE: Mutex<Option<Bridge>> = Mutex::new(None);

pub(crate) type Callback<T> = RwLock<Option<(T, usize)>>;

pub(crate) struct Bridge {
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

#[derive(Deserialize, Serialize)]
pub(crate) struct ServerConfig {
    pub(crate) id_server: String,
    pub(crate) relay_server: String,
    pub(crate) api_server: String,
    pub(crate) key: String,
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
        }
    }

    pub(crate) fn save(&self) -> Result<Self, &'static str> {
        let options = [
            ("custom-rendezvous-server", self.id_server.trim()),
            ("relay-server", self.relay_server.trim()),
            ("api-server", self.api_server.trim()),
            ("key", self.key.trim()),
        ];
        if options
            .iter()
            .any(|(_, value)| value.contains('\0') || value.len() > 4096)
        {
            return Err("Invalid server configuration");
        }
        Config::update_options(&options).map_err(|_| "Could not save server configuration")?;
        crate::api::sync_same_account_secret()?;
        Config::reset_online();
        // Windows 服务进程在启动时读取 Config2，共享目录中的新设置在重启服务后生效。
        RendezvousMediator::restart();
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
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .worker_threads(2)
        .thread_name("kfr-rd")
        .build()
        .map_err(|_| UNAVAILABLE)?;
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
        loop {
            timer.tick().await;
            let status = online_state();
            if previous != status {
                status_events.emit(json!({"type": "online_state", "online_state": status}));
                previous = status;
            }
        }
    });
    let incoming_events = events.clone();
    embedded_cm::set_hook(move |event| incoming_events.emit(incoming_json(event)));
    #[cfg(not(windows))]
    runtime.spawn(RendezvousMediator::start_embedded());
    #[cfg(windows)]
    let stop_lan_listener = Arc::new(std::sync::atomic::AtomicBool::new(false));
    #[cfg(not(windows))]
    let service_running = false;
    if !service_running {
        #[cfg(windows)]
        {
            let host = runtime.spawn(RendezvousMediator::start_embedded());
            let stop_lan_listener = Arc::clone(&stop_lan_listener);
            runtime.spawn(async move {
                wait_for_windows_service().await;
                host.abort();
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
    #[cfg(windows)]
    {
        static HWCODEC_PROBE: std::sync::Once = std::sync::Once::new();
        HWCODEC_PROBE.call_once(|| {
            let _ = std::thread::Builder::new()
                .name("kfr-hwcodec-probe".to_owned())
                .spawn(|| {
                    if !scrap::hwcodec::HwCodecConfig::already_set() {
                        crate::diagnostics::record_event(
                            hbb_common::log::Level::Info,
                            "kfr_rd_bridge::hwcodec",
                            "probing Windows GPU hardware encoders/decoders (NVENC/AMF/QSV/MF)",
                        );
                        let cfg = scrap::hwcodec::check_available_hwcodec();
                        scrap::hwcodec::HwCodecConfig::set(cfg);
                        scrap::codec::Encoder::update(scrap::codec::EncodingUpdate::Check);
                        crate::diagnostics::record_event(
                            hbb_common::log::Level::Info,
                            "kfr_rd_bridge::hwcodec",
                            "Windows GPU hardware codec probe complete",
                        );
                    }
                });
        });
    }
    *state = Some(Bridge {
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
        *bridge.events.callback.write().unwrap() = None;
        embedded_cm::clear_hook();
        for session in bridge.sessions.into_values() {
            session.stop();
        }
        drop(bridge.runtime);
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
