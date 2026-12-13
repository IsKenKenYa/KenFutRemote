use std::net::Ipv4Addr;

use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::mpsc::error::TrySendError;

use super::{Connection, Outbound, Peer};
use crate::{
    api::{ApiError, ApiResult},
    storage::valid_peer_id,
};

#[derive(Deserialize)]
pub(super) struct PairRequest {
    target_peer_id: String,
    pin: String,
    client_name: String,
    request_id: String,
}

#[derive(Deserialize)]
pub(super) struct PairResponse {
    target_peer_id: String,
    request_id: String,
    ok: bool,
    error: Option<String>,
}

#[derive(Clone, Copy, Deserialize)]
pub(super) struct AssemblyCaps {
    apollo_ready: bool,
    mesh_ipv4: Option<Ipv4Addr>,
    supports_virtual_display: bool,
    supports_hdr: bool,
}

pub(super) enum Control {
    PairRequest(PairRequest),
    PairResponse(PairResponse),
    PublishCaps(AssemblyCaps),
    QueryCaps(String),
}

impl Connection<'_> {
    pub(super) fn relay_pair(&self, message: Control) -> ApiResult<Option<Value>> {
        let id = match &message {
            Control::PairRequest(request) => &request.request_id,
            Control::PairResponse(response) => &response.request_id,
            _ => return self.assembly(message),
        };
        let request_id = valid_request_id(id).then(|| id.clone());
        match self.assembly(message) {
            Err(error) if request_id.is_some() => Ok(Some(json!({
                "type": "error", "request_id": request_id, "error": error.message(),
            }))),
            result => result,
        }
    }

    pub(super) fn assembly(&self, message: Control) -> ApiResult<Option<Value>> {
        let from = self
            .registration
            .as_ref()
            .ok_or_else(|| ApiError::bad("peer_not_registered"))?;
        let mut peers = self
            .state
            .signal
            .peers
            .lock()
            .expect("signal peers lock poisoned");
        let source = peers
            .get_mut(from)
            .filter(|peer| peer.conn_id == self.conn_id && peer.is_current())
            .ok_or_else(peer_unavailable)?;
        let user = source.session.clone().ok_or_else(ApiError::unauthorized)?;
        let same_account = |peer: &&Peer| {
            peer.is_current()
                && peer
                    .session
                    .as_ref()
                    .is_some_and(|session| session.user_id == user.user_id)
        };

        if let Control::PublishCaps(caps) = message {
            source.assembly_caps = Some(caps);
            let value = caps.envelope(&from.0);
            for ((id, _), peer) in &*peers {
                if id != &from.0
                    && same_account(&peer)
                    && peer.send_assembly(value.clone()).is_err()
                {
                    tracing::trace!("signaling could not broadcast assembly capabilities");
                }
            }
            return Ok(None);
        }

        let (target_id, forward, request_only) = match message {
            Control::PairRequest(request) => {
                if request.pin.len() != 4
                    || !request.pin.bytes().all(|byte| byte.is_ascii_digit())
                    || request.client_name.trim().is_empty()
                    || request.client_name.chars().count() > 64
                    || !valid_request_id(&request.request_id)
                {
                    return Err(ApiError::bad("invalid_apollo_pair_request"));
                }
                (
                    request.target_peer_id,
                    Some(json!({
                        "type": "apollo_pair_request", "from_peer_id": from.0, "pin": request.pin,
                        "client_name": request.client_name, "request_id": request.request_id,
                    })),
                    true,
                )
            }
            Control::PairResponse(response) => {
                if !valid_request_id(&response.request_id)
                    || response
                        .error
                        .as_ref()
                        .is_some_and(|error| error.len() > 512)
                {
                    return Err(ApiError::bad("invalid_apollo_pair_response"));
                }
                (
                    response.target_peer_id,
                    Some(json!({
                        "type": "apollo_pair_response", "from_peer_id": from.0,
                        "request_id": response.request_id, "ok": response.ok, "error": response.error,
                    })),
                    false,
                )
            }
            Control::QueryCaps(id) => (id, None, false),
            Control::PublishCaps(_) => return Ok(None),
        };
        if !valid_peer_id(&target_id) || (forward.is_some() && target_id == from.0) {
            return Err(ApiError::bad("invalid_target_peer_id"));
        }
        let mut targets =
            [true, false].map(|host| peers.get(&(target_id.clone(), host)).filter(same_account));
        let apollo_ready = |peer: &Peer| peer.assembly_caps.is_some_and(|caps| caps.apollo_ready);
        if targets[1].is_some_and(apollo_ready) && !targets[0].is_some_and(apollo_ready) {
            targets.swap(0, 1);
        }
        let mut targets = targets.into_iter().flatten().peekable();
        if targets.peek().is_none() {
            return Err(peer_unavailable());
        }
        let Some(value) = forward else {
            return targets
                .find_map(|peer| peer.assembly_caps)
                .map(|caps| Some(caps.envelope(&target_id)))
                .ok_or_else(|| ApiError::missing("assembly_caps_unavailable"));
        };
        let mut sent = false;
        let mut busy = false;
        for target in targets {
            match target.send_assembly(value.clone()) {
                Ok(()) if request_only => return Ok(None),
                Ok(()) => sent = true,
                Err(TrySendError::Full(_)) if request_only => {
                    return Err(ApiError::unavailable("peer_busy"));
                }
                Err(TrySendError::Full(_)) => busy = true,
                Err(TrySendError::Closed(_)) => {}
            }
        }
        if sent {
            Ok(None)
        } else if busy {
            Err(ApiError::unavailable("peer_busy"))
        } else {
            Err(peer_unavailable())
        }
    }
}

impl AssemblyCaps {
    fn envelope(self, peer_id: &str) -> Value {
        json!({
            "type": "assembly_caps", "from_peer_id": peer_id,
            "apollo_ready": self.apollo_ready, "mesh_ipv4": self.mesh_ipv4,
            "supports_virtual_display": self.supports_virtual_display, "supports_hdr": self.supports_hdr,
        })
    }
}

impl Peer {
    fn send_assembly(&self, value: Value) -> Result<(), TrySendError<Outbound>> {
        self.outbound.try_send(Outbound {
            value,
            deadline: None,
        })
    }
}

fn peer_unavailable() -> ApiError {
    ApiError::forbidden("peer_unavailable")
}

fn valid_request_id(id: &str) -> bool {
    (1..=128).contains(&id.len())
}
