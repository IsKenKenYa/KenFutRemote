use std::{
    collections::HashMap,
    net::Ipv4Addr,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use hbb_common::{
    base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD},
    rand::{RngCore, rngs::OsRng},
    tokio::{
        self,
        sync::{Notify, mpsc, oneshot},
        task::JoinSet,
    },
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{COMMAND_QUEUE, SignalConfig};
use crate::{
    api,
    assembly::{Assembly, apollo_host},
};

const CAPS_REFRESH: Duration = Duration::from_secs(2);
const CAPS_ANNOUNCE: Duration = Duration::from_secs(10);
const CAPS_TTL: Duration = CAPS_ANNOUNCE.saturating_mul(3);
pub(super) type SharedAssembly = Arc<Mutex<Assembly>>;
pub(super) type PeerCaps = Arc<Mutex<HashMap<String, (AssemblyCaps, tokio::time::Instant)>>>;
type PairResult = Result<(), String>;

#[derive(Clone, Copy, Deserialize, PartialEq, Serialize)]
pub struct AssemblyCaps {
    pub apollo_ready: bool,
    pub mesh_ipv4: Option<Ipv4Addr>,
    pub supports_virtual_display: bool,
    pub supports_hdr: bool,
}

pub(super) struct PairRequest {
    id: String,
    peer: String,
    pin: String,
    name: String,
    reply: oneshot::Sender<PairResult>,
}

impl PairRequest {
    pub(super) fn new(
        peer: &str,
        pin: &str,
        name: &str,
    ) -> Result<(Self, oneshot::Receiver<PairResult>), String> {
        apollo_host::validate_pair(pin, name)?;
        let mut random = [0_u8; 16];
        OsRng
            .try_fill_bytes(&mut random)
            .map_err(|_| "Could not create Apollo request ID")?;
        let (reply, result) = oneshot::channel();
        Ok((
            Self {
                id: URL_SAFE_NO_PAD.encode(random),
                peer: peer.into(),
                pin: pin.into(),
                name: name.into(),
                reply,
            },
            result,
        ))
    }
}

pub(super) struct AssemblyConnection {
    shared: Option<SharedAssembly>,
    pub(super) caps: PeerCaps,
    requests: HashMap<String, (String, oneshot::Sender<PairResult>)>,
    pub(super) jobs: JoinSet<Value>,
    published: Option<(AssemblyCaps, tokio::time::Instant)>,
}

impl AssemblyConnection {
    pub(super) fn new(shared: Option<&SharedAssembly>) -> Self {
        Self {
            shared: shared.cloned(),
            caps: Arc::default(),
            requests: HashMap::new(),
            jobs: JoinSet::new(),
            published: None,
        }
    }

    pub(super) fn publish(&mut self, caps: AssemblyCaps) -> Option<Value> {
        if self
            .published
            .is_some_and(|(old, at)| old == caps && at.elapsed() < CAPS_ANNOUNCE)
        {
            return None;
        }
        self.published = Some((caps, tokio::time::Instant::now()));
        Some(json!({
            "type": "assembly_caps",
            "apollo_ready": caps.apollo_ready,
            "mesh_ipv4": caps.mesh_ipv4,
            "supports_virtual_display": caps.supports_virtual_display,
            "supports_hdr": caps.supports_hdr,
        }))
    }

    pub(super) fn cache(&self, peer: String, caps: AssemblyCaps) {
        let mut peers = self.caps.lock().unwrap();
        peers.retain(|_, (_, received)| received.elapsed() < CAPS_TTL);
        peers.insert(peer, (caps, tokio::time::Instant::now()));
    }

    pub(super) fn request(&mut self, request: PairRequest) -> Option<Value> {
        self.requests.retain(|_, (_, reply)| !reply.is_closed());
        if request.reply.is_closed() {
            return None;
        }
        if self.requests.len() >= COMMAND_QUEUE {
            request
                .reply
                .send(Err("Too many pending Apollo pairing requests".into()))
                .ok();
            return None;
        }
        let message = json!({
            "type": "apollo_pair_request", "target_peer_id": request.peer,
            "request_id": request.id, "pin": request.pin, "client_name": request.name,
        });
        self.requests
            .insert(request.id, (request.peer, request.reply));
        Some(message)
    }

    pub(super) fn submit(
        &mut self,
        peer: String,
        id: String,
        pin: String,
        name: String,
    ) -> Option<Value> {
        let Some(shared) = self.shared.clone() else {
            return Some(pair_response(
                peer,
                id,
                Err("Managed Apollo host is unavailable".into()),
            ));
        };
        if self.jobs.len() >= COMMAND_QUEUE {
            return Some(pair_response(
                peer,
                id,
                Err("Apollo pairing is busy".into()),
            ));
        }
        self.jobs.spawn(async move {
            let pin_result = tokio::task::spawn_blocking(move || {
                shared.lock().unwrap().apollo.submit_pin(pin, name)
            })
            .await;
            let result = match pin_result {
                Ok(submit) => submit.await,
                Err(_) => Err("Could not start Apollo pairing".into()),
            };
            pair_response(peer, id, result)
        });
        None
    }

    pub(super) fn response(&mut self, id: &str, peer: Option<&str>, result: PairResult) {
        if self
            .requests
            .get(id)
            .is_some_and(|(target, _)| peer.is_none_or(|peer| peer == target))
            && let Some((_, reply)) = self.requests.remove(id)
        {
            reply.send(result).ok();
        }
    }
}

pub(super) fn peer_caps(caps: &PeerCaps) -> HashMap<String, AssemblyCaps> {
    caps.lock()
        .unwrap()
        .iter()
        .filter(|(_, (_, received))| received.elapsed() < CAPS_TTL)
        .map(|(peer, (caps, _))| (peer.clone(), *caps))
        .collect()
}

pub(super) async fn maintain(
    shared: Option<&SharedAssembly>,
    config: &SignalConfig,
    active: &Arc<AtomicBool>,
    refresh: &Notify,
    output: mpsc::Sender<AssemblyCaps>,
) {
    let Some(shared) = shared else { return };
    let mut period = tokio::time::interval(CAPS_REFRESH);
    period.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut fetch = true;
    loop {
        if fetch {
            refresh_mesh(shared, config, active).await;
            fetch = false;
        }
        if let Some(caps) = sample_caps(shared).await
            && output.send(caps).await.is_err()
        {
            return;
        }
        tokio::select! {
            _ = refresh.notified() => fetch = true,
            _ = period.tick() => {}
        }
    }
}

async fn sample_caps(shared: &SharedAssembly) -> Option<AssemblyCaps> {
    let pid = shared.try_lock().ok()?.apollo.running_pid();
    let (ready, hdr) = if pid.is_some() {
        apollo_host::probe().await
    } else {
        (false, false)
    };
    let mut assembly = shared.try_lock().ok()?;
    let running = assembly.apollo.running_pid();
    if let Some(pid) = pid {
        assembly.apollo.set_hdr(pid, hdr);
    }
    let status = assembly.apollo.status();
    Some(AssemblyCaps {
        apollo_ready: ready && running == pid && status.running,
        mesh_ipv4: assembly.easytier.status().mesh_ipv4,
        supports_virtual_display: status.supports_virtual_display,
        supports_hdr: status.supports_hdr,
    })
}

async fn refresh_mesh(shared: &SharedAssembly, config: &SignalConfig, active: &Arc<AtomicBool>) {
    let result = api::fetch_mesh_config(&config.peer_id, &config.api_url, &config.token).await;
    let shared = shared.clone();
    let active = active.clone();
    let update = tokio::task::spawn_blocking(move || {
        let mut assembly = shared.lock().unwrap();
        if !active.load(Ordering::Acquire) {
            return Ok(());
        }
        match result {
            Ok(config) => assembly
                .start_mesh(config)
                .map_err(|error| error.to_string()),
            Err(error) => Err(error),
        }
    })
    .await;
    if let Ok(Err(error)) = update {
        hbb_common::throttled_log!(
            Duration::from_secs(15),
            warn,
            "Could not update assembly mesh: {error}"
        );
    }
}

fn pair_response(peer: String, id: String, result: PairResult) -> Value {
    json!({
        "type": "apollo_pair_response", "target_peer_id": peer, "request_id": id,
        "ok": result.is_ok(), "error": result.err(),
    })
}
