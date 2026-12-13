use std::{net::SocketAddr, time::Duration};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::{sync::mpsc::error::TrySendError, time::Instant};

use super::{Connection, Outbound, SignalHub, unix_ms};
use crate::{
    api::{ApiError, ApiResult},
    relay::valid_uuid,
    storage::valid_peer_id,
};

const PUNCH_DELAY_MS: u64 = 15;
const MAX_CANDIDATES: usize = 32;

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum CandidateKind {
    Usb,
    Lan,
    Tailscale,
    Ipv6,
    Srflx,
}

#[derive(Deserialize, Serialize)]
pub(super) struct Candidate {
    kind: CandidateKind,
    addr: SocketAddr,
}

#[derive(Deserialize)]
pub(super) struct PunchRequest {
    from_peer_id: Option<String>,
    target_peer_id: String,
    session_id: String,
    candidates: Vec<Candidate>,
}

impl Connection<'_> {
    pub(super) fn punch(&self, request: PunchRequest) -> ApiResult<Option<Value>> {
        let from = self
            .registration
            .as_ref()
            .ok_or_else(|| ApiError::bad("peer_not_registered"))?;
        if request
            .from_peer_id
            .as_deref()
            .is_some_and(|id| id != from.0)
            || request.target_peer_id == from.0
            || !valid_peer_id(&request.target_peer_id)
            || !valid_uuid(&request.session_id)
            || !valid_candidates(&request.candidates)
        {
            return Err(ApiError::bad("invalid_punch_request"));
        }
        Ok(self.state.signal.punch(from, self.conn_id, request))
    }
}

impl SignalHub {
    fn punch(&self, from: &(String, bool), conn_id: u64, request: PunchRequest) -> Option<Value> {
        let peers = self.peers.lock().expect("signal peers lock poisoned");
        let error = |error| {
            Some(json!({
                "type":"punch_error", "session_id":request.session_id,
                "target_peer_id":request.target_peer_id, "error":error
            }))
        };
        let Some(source) = peers
            .get(from)
            .filter(|peer| peer.conn_id == conn_id && peer.is_current())
        else {
            return error("invalid_sender");
        };
        let Some(target) = peers
            .get(&(request.target_peer_id.clone(), true))
            .filter(|peer| peer.is_current())
        else {
            return error("peer_offline");
        };
        let Ok(source_slot) = source.outbound.try_reserve() else {
            return error("peer_busy");
        };
        let target_slot = match target.outbound.try_reserve() {
            Ok(slot) => slot,
            Err(TrySendError::Closed(_)) => return error("peer_offline"),
            Err(TrySendError::Full(_)) => return error("peer_busy"),
        };
        let start_at = unix_ms() + PUNCH_DELAY_MS;
        let deadline = Instant::now() + Duration::from_millis(PUNCH_DELAY_MS);
        let start = |from: &str, candidates: &[Candidate]| Outbound {
            value: json!({
                "type":"punch_start", "from_peer_id":from, "session_id":request.session_id,
                "candidates":candidates, "start_at_unix_ms":start_at
            }),
            deadline: Some(deadline),
        };
        let for_source = start(&request.target_peer_id, &target.candidates);
        let for_target = start(&from.0, &request.candidates);
        source_slot.send(for_source);
        target_slot.send(for_target);
        None
    }
}

pub(super) fn valid_candidates(candidates: &[Candidate]) -> bool {
    candidates.len() <= MAX_CANDIDATES
        && candidates.iter().all(|candidate| {
            let ip = candidate.addr.ip();
            candidate.addr.port() != 0 && !ip.is_unspecified() && !ip.is_multicast()
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::signal_ws::Peer;
    use tokio::sync::mpsc;
    use tokio_util::sync::CancellationToken;

    #[test]
    fn a_full_outbound_queue_prevents_a_one_sided_punch() {
        let hub = SignalHub::default();
        let (source, mut source_inbox) = mpsc::channel(1);
        let (target, mut target_inbox) = mpsc::channel(1);
        for (id, conn_id, outbound) in [("source", 0, source.clone()), ("target", 1, target)] {
            assert!(hub.register(
                (id.into(), true),
                Peer {
                    conn_id,
                    session: None,
                    candidates: Vec::new(),
                    assembly_caps: None,
                    outbound,
                    cancel: CancellationToken::new(),
                }
            ));
        }
        assert!(
            source
                .try_send(Outbound {
                    value: json!({"type":"pong"}),
                    deadline: None
                })
                .is_ok()
        );
        let request = || PunchRequest {
            from_peer_id: None,
            target_peer_id: "target".into(),
            session_id: "session-1".into(),
            candidates: Vec::new(),
        };
        let sender = ("source".into(), true);
        assert_eq!(
            hub.punch(&sender, 0, request()).unwrap()["error"],
            "peer_busy"
        );
        assert!(matches!(
            target_inbox.try_recv(),
            Err(mpsc::error::TryRecvError::Empty)
        ));

        assert_eq!(source_inbox.try_recv().unwrap().value["type"], "pong");
        assert!(hub.punch(&sender, 0, request()).is_none());
        let left = source_inbox.try_recv().unwrap();
        let right = target_inbox.try_recv().unwrap();
        assert_eq!(left.value["type"], "punch_start");
        assert_eq!(right.value["type"], "punch_start");
        assert_eq!(
            left.value["start_at_unix_ms"],
            right.value["start_at_unix_ms"]
        );
    }
}
