use std::{
    collections::HashMap,
    net::IpAddr,
    sync::{Arc, atomic::AtomicBool},
    time::Duration,
};

use futures_util::{SinkExt, StreamExt};
use hbb_common::tokio::{
    self,
    sync::{broadcast, mpsc, watch},
    time::timeout,
};
use reqwest::Url;
use rustls::{
    ClientConfig, DigitallySignedStruct, Error as TlsError, SignatureScheme,
    client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    crypto::{
        WebPkiSupportedAlgorithms, ring::default_provider, verify_tls12_signature,
        verify_tls13_signature,
    },
    pki_types::{CertificateDer, ServerName, UnixTime},
};
use serde::Deserialize;
use serde_json::json;
use tokio_tungstenite::{
    Connector, connect_async_tls_with_config,
    tungstenite::{
        Message,
        client::IntoClientRequest,
        http::{HeaderValue, header::AUTHORIZATION},
        protocol::WebSocketConfig,
    },
};

use super::super::udp_channel::unix_ms;
use super::{
    COMMAND_QUEUE, MediaEndpoint, NegotiatedPunch, PunchStart, REQUEST_TIMEOUT, Registration,
    Reply, Request, SignalConfig,
    assembly::{self, AssemblyCaps, AssemblyConnection, PairRequest, SharedAssembly},
    candidates::{refresh_candidates, scoped_candidates},
};

const HEARTBEAT: Duration = Duration::from_secs(10);
const MAX_MESSAGE_BYTES: usize = 8 * 1024;

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Incoming {
    CandidatesAck {
        peer_id: String,
        count: usize,
    },
    PunchStart(PunchStart),
    PunchError {
        session_id: String,
        error: String,
    },
    AssemblyCaps {
        from_peer_id: String,
        #[serde(flatten)]
        caps: AssemblyCaps,
    },
    ApolloPairRequest {
        from_peer_id: String,
        request_id: String,
        pin: String,
        client_name: String,
    },
    ApolloPairResponse {
        from_peer_id: String,
        request_id: String,
        ok: bool,
        error: Option<String>,
    },
    Error {
        request_id: Option<String>,
        error: String,
    },
    Pong {
        ts_unix_ms: u64,
    },
}
pub(super) async fn connection(
    config: &Arc<SignalConfig>,
    ready: &watch::Sender<Option<Registration>>,
    inbound: &broadcast::Sender<NegotiatedPunch>,
    shared: Option<&SharedAssembly>,
    refresh: &tokio::sync::Notify,
    active: &Arc<AtomicBool>,
) -> &'static str {
    match serve(config, ready, inbound, shared, refresh, active).await {
        Ok(()) => "socket_closed",
        Err(reason) => reason,
    }
}

async fn serve(
    config: &Arc<SignalConfig>,
    ready: &watch::Sender<Option<Registration>>,
    inbound: &broadcast::Sender<NegotiatedPunch>,
    shared: Option<&SharedAssembly>,
    refresh: &tokio::sync::Notify,
    active: &Arc<AtomicBool>,
) -> Result<(), &'static str> {
    let mut request = config
        .url
        .as_str()
        .into_client_request()
        .map_err(|_| "invalid_signal_url")?;
    let mut authorization = HeaderValue::from_str(&format!("Bearer {}", config.token))
        .map_err(|_| "invalid_signal_token")?;
    authorization.set_sensitive(true);
    request.headers_mut().insert(AUTHORIZATION, authorization);
    let limits = WebSocketConfig::default()
        .max_message_size(Some(MAX_MESSAGE_BYTES))
        .max_frame_size(Some(MAX_MESSAGE_BYTES));
    let (socket, _) = timeout(
        REQUEST_TIMEOUT,
        connect_async_tls_with_config(request, Some(limits), true, tls_connector(&config.url)),
    )
    .await
    .map_err(|_| "signal_connect_timeout")?
    .map_err(|_| "signal_connect_failed")?;
    let (mut write, mut read) = socket.split();
    let endpoint = MediaEndpoint::open().map_err(|_| "signal_udp_bind_failed")?;
    let (commands, mut queue) = mpsc::channel::<Request>(COMMAND_QUEUE);
    let (pair_sender, mut pairs) = mpsc::channel::<PairRequest>(COMMAND_QUEUE);
    let (caps_sender, mut caps_updates) = mpsc::channel(1);
    let maintain = assembly::maintain(shared, config, active, refresh, caps_sender);
    tokio::pin!(maintain);
    let mut assembly = AssemblyConnection::new(shared);
    let mut registered = false;
    let mut pending = HashMap::<String, (String, Reply)>::new();
    let mut heartbeat = tokio::time::interval(HEARTBEAT);
    let mut ping_sent_at = None;
    let mut clock = None;
    let mut candidates = Vec::new();
    let mut relay = None;
    let (updates, mut update) = mpsc::channel(1);
    let discover = refresh_candidates(config, &endpoint, updates);
    tokio::pin!(discover);
    loop {
        let message = tokio::select! {
            _ = &mut maintain, if shared.is_some() => return Err("signal_assembly_stopped"),
            Some(caps) = caps_updates.recv(), if registered => {
                let Some(message) = assembly.publish(caps) else { continue; };
                message
            }
            Some(request) = pairs.recv() => {
                let Some(message) = assembly.request(request) else { continue; };
                message
            }
            Some(result) = assembly.jobs.join_next() => {
                result.map_err(|_| "signal_apollo_pair_task_failed")?
            }
            _ = &mut discover => return Err("signal_candidate_discovery_stopped"),
            updated = update.recv() => {
                let (new_candidates, new_relay) = updated.ok_or("signal_candidate_discovery_stopped")?;
                relay = new_relay;
                candidates = new_candidates;
                json!({"type":"candidates", "peer_id":config.peer_id, "host":config.host, "candidates":candidates})
            }
            _ = heartbeat.tick() => {
                if ping_sent_at.is_some() { return Err("signal_heartbeat_timeout"); }
                ping_sent_at = Some(unix_ms());
                json!({"type":"ping"})
            }
            Some(request) = queue.recv() => {
                pending.retain(|_, (_, reply)| !reply.is_closed());
                if pending.len() >= COMMAND_QUEUE || pending.contains_key(&request.session) {
                    request.reply.send(Err("signal_session_busy")).ok();
                    continue;
                }
                let message = json!({"type":"punch_request", "target_peer_id":request.peer,
                    "session_id":request.session, "candidates":request.candidates});
                pending.insert(request.session, (request.peer, request.reply));
                message
            }
            incoming = read.next() => {
                let Some(Ok(message)) = incoming else { return Err("signal_read_failed"); };
                match message {
                    Message::Text(text) => match serde_json::from_str::<Incoming>(&text) {
                        Ok(Incoming::CandidatesAck { peer_id, count }) if peer_id == config.peer_id && count == candidates.len() => {
                            registered = true;
                            ready.send_replace(Some(Registration {
                                candidates: candidates.clone(), endpoint: endpoint.clone(),
                                commands: commands.clone(), pairs: shared.map(|_| pair_sender.clone()),
                                peer_caps: assembly.caps.clone(),
                            }));
                        }
                        Ok(Incoming::Pong { ts_unix_ms }) => {
                            if let Some(sent_at) = ping_sent_at.take() {
                                clock = Some((ts_unix_ms, sent_at.midpoint(unix_ms())));
                            }
                        }
                        Ok(Incoming::PunchStart(mut start)) => {
                            start.candidates = scoped_candidates(start.candidates, &candidates);
                            let reply = pending.remove(&start.session_id);
                            let local_start_at_unix_ms = clock.map_or(start.start_at_unix_ms, |(server, local)| {
                                local.saturating_add(start.start_at_unix_ms.saturating_sub(server))
                                    .saturating_sub(server.saturating_sub(start.start_at_unix_ms))
                            });
                            let punch = NegotiatedPunch {
                                start,
                                local_start_at_unix_ms,
                                endpoint: endpoint.clone(),
                                relay,
                                ws_relay: config.ws_relay_endpoint(),
                                initiator: reply.is_some(),
                            };
                            if let Some((peer, reply)) = reply {
                                let result = if peer == punch.start.from_peer_id { Ok(punch) } else { Err("signal_peer_mismatch") };
                                reply.send(result).ok();
                            } else if config.host {
                                inbound.send(punch).ok();
                            }
                        }
                        Ok(Incoming::PunchError { session_id, error }) => {
                            if let Some((_, reply)) = pending.remove(&session_id) {
                                let reason = match error.as_str() {
                                    "peer_offline" => "signal_peer_offline",
                                    "peer_busy" => "signal_peer_busy",
                                    _ => "signal_punch_rejected",
                                };
                                reply.send(Err(reason)).ok();
                            }
                        }
                        Ok(Incoming::AssemblyCaps { from_peer_id, caps }) => {
                            assembly.cache(from_peer_id, caps);
                        }
                        Ok(Incoming::ApolloPairRequest { from_peer_id, request_id, pin, client_name }) => {
                            if let Some(message) = assembly.submit(from_peer_id, request_id, pin, client_name) {
                                send(&mut write, message).await?;
                            }
                        }
                        Ok(Incoming::ApolloPairResponse { from_peer_id, request_id, ok, error }) => {
                            let result = if ok { Ok(()) } else {
                                Err(error.unwrap_or_else(|| "Apollo pairing was rejected".into()))
                            };
                            assembly.response(&request_id, Some(&from_peer_id), result);
                        }
                        Ok(Incoming::Error { request_id: Some(id), error }) => {
                            assembly.response(&id, None, Err(error));
                        }
                        Ok(Incoming::Error { request_id: None, .. }) => return Err("signal_request_rejected"),
                        _ => {}
                    },
                    Message::Ping(_) => {
                        timeout(REQUEST_TIMEOUT, write.flush()).await.map_err(|_| "signal_write_timeout")?
                            .map_err(|_| "signal_write_failed")?;
                    }
                    Message::Close(_) => return Ok(()),
                    _ => {}
                }
                continue;
            }
        };
        send(&mut write, message).await?;
    }
}

async fn send(
    write: &mut (impl futures_util::Sink<Message> + Unpin),
    message: serde_json::Value,
) -> Result<(), &'static str> {
    timeout(
        REQUEST_TIMEOUT,
        write.send(Message::Text(message.to_string().into())),
    )
    .await
    .map_err(|_| "signal_write_timeout")?
    .map_err(|_| "signal_write_failed")
}
pub(crate) fn tls_connector(url: &Url) -> Option<Connector> {
    if url.scheme() != "wss"
        || !url
            .host_str()
            .is_some_and(|host| host.trim_matches(['[', ']']).parse::<IpAddr>().is_ok())
    {
        return None;
    }
    // 与 API 一致，仅 IP 地址允许自签证书，TLS 握手仍验证服务器持有证书私钥。
    let provider = default_provider();
    let verifier = IpCertificate(provider.signature_verification_algorithms);
    let tls = ClientConfig::builder_with_provider(Arc::new(provider))
        .with_safe_default_protocol_versions()
        .ok()?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(verifier))
        .with_no_client_auth();
    Some(Connector::Rustls(Arc::new(tls)))
}

#[derive(Debug)]
struct IpCertificate(WebPkiSupportedAlgorithms);

impl ServerCertVerifier for IpCertificate {
    fn verify_server_cert(
        &self,
        _: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        name: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, TlsError> {
        if !matches!(name, ServerName::IpAddress(_)) {
            return Err(TlsError::General("Expected an IP TLS endpoint".into()));
        }
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        verify_tls12_signature(message, cert, signature, &self.0)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        verify_tls13_signature(message, cert, signature, &self.0)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.0.supported_schemes()
    }
}
