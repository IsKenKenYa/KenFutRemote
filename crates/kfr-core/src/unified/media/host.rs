use std::{
    collections::HashMap,
    net::SocketAddr,
    path::Path,
    sync::{Arc, Mutex},
};

use anyhow::{Context, Result};
use kfr_protocol::extensions::media::{HostMediaCapabilities, MEDIA_ALPN, SessionPermissions};
use quinn::crypto::rustls::QuicServerConfig;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject};
use tokio::sync::{Notify, mpsc};

use crate::unified::auth::AuthorizedSession;

use super::{
    HostPermissionGate, KfrMediaHostSessionCb, KfrMediaInputCb, MediaHostContext, OutgoingFrame,
    SendCtx, accept_connections, media_runtime, media_transport_config, telemetry::SessionTiming,
};

pub struct KfrMediaHostHandle {
    #[cfg_attr(not(test), allow(dead_code))]
    pub(super) local_addr: SocketAddr,
    pub(super) authorized: Arc<Mutex<HashMap<String, AuthorizedSession>>>,
    pub(super) active_sender: Arc<Mutex<Option<mpsc::Sender<OutgoingFrame>>>>,
    pub(super) timing: Arc<Mutex<SessionTiming>>,
    pub(super) shutdown: Arc<Notify>,
    pub(super) worker: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

impl KfrMediaHostHandle {
    pub(super) fn start(
        bind_addr: SocketAddr,
        identity_paths: (&Path, &Path),
        capture: (u32, u32, u16),
        capabilities: HostMediaCapabilities,
        on_input: Option<KfrMediaInputCb>,
        on_session: Option<KfrMediaHostSessionCb>,
        user_ctx: SendCtx,
    ) -> Result<Self> {
        let (cert_path, key_path) = identity_paths;
        let (native_w, native_h, max_fps) = capture;
        let chain = CertificateDer::pem_file_iter(cert_path)
            .context("opening media host cert chain")?
            .collect::<std::result::Result<Vec<_>, _>>()
            .context("reading media host cert chain")?;
        let key = PrivateKeyDer::from_pem_file(key_path).context("reading media host key")?;
        let mut tls = rustls::ServerConfig::builder_with_provider(Arc::new(
            rustls::crypto::aws_lc_rs::default_provider(),
        ))
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .with_no_client_auth()
        .with_single_cert(chain, key)?;
        tls.alpn_protocols = vec![MEDIA_ALPN.to_vec()];
        tls.send_tls13_tickets = 0;

        let mut quic_cfg =
            quinn::ServerConfig::with_crypto(Arc::new(QuicServerConfig::try_from(tls)?));
        quic_cfg.transport_config(media_transport_config());
        let rt = media_runtime()?;
        let _guard = rt.enter();
        let endpoint = crate::udp::bind_quic_endpoint(bind_addr, Some(quic_cfg))
            .with_context(|| format!("binding kfr-media-v1 host at {bind_addr}"))?;
        let local_addr = endpoint.local_addr()?;
        let authorized = Arc::new(Mutex::new(HashMap::new()));
        let sidecar_sessions = Arc::new(Mutex::new(HashMap::new()));
        let sidecar_state = Arc::new(crate::unified::sidecar::SidecarHostState::new(
            std::env::temp_dir().join("kfr-media-clipboard-staging"),
        ));
        let active_sender = Arc::new(Mutex::new(None));
        let timing = Arc::new(Mutex::new(SessionTiming::default()));
        let shutdown = Arc::new(Notify::new());
        let caps = Arc::new(HostMediaCapabilities {
            max_fps: max_fps.max(30),
            ..capabilities
        });
        let gate = Arc::new(HostPermissionGate::new(SessionPermissions::ALL));
        let worker = rt.spawn(accept_connections(
            endpoint,
            shutdown.clone(),
            MediaHostContext {
                authorized: authorized.clone(),
                sidecar_sessions,
                sidecar_state,
                identity: None,
                sender: active_sender.clone(),
                timing: timing.clone(),
                link: None,
                control: None,
                caps,
                gate,
                native_w,
                native_h,
                max_fps,
                on_input,
                on_session,
                user_ctx,
            },
            None,
            None,
        ));
        Ok(Self {
            local_addr,
            authorized,
            active_sender,
            timing,
            shutdown,
            worker: Mutex::new(Some(worker)),
        })
    }
}
