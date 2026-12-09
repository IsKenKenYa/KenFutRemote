//! 连接 WebSocket 信令与使用 TLS 1.3 的中转服务。

use std::{sync::Arc, time::Duration};

use anyhow::{Context, Result, ensure};
use futures_util::{SinkExt, StreamExt};
use kfr_protocol::signal::{
    DERP_MAX_FRAME, DERP_WS_PATH, RelayReady, SIGNAL_DEVICE_HEADER, SIGNAL_MAX_MESSAGE,
    SIGNAL_WS_PATH, SignalEvent, SignalMessage,
};
use rustls::{NamedGroup, client::Resumption, pki_types::ServerName};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    net::TcpStream,
    sync::{mpsc, watch},
    task::JoinHandle,
    time::{Instant, sleep, timeout},
};
use tokio_rustls::{TlsConnector, client::TlsStream};
use tokio_tungstenite::{
    MaybeTlsStream, WebSocketStream, client_async_with_config, connect_async_with_config,
    tungstenite::{
        Message,
        client::IntoClientRequest,
        http::{HeaderValue, Request, StatusCode, Uri, header::AUTHORIZATION},
        protocol::WebSocketConfig,
    },
};

use crate::unified::media::{PinnedSpkiVerifier, relay::RelayTrust};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const PAIR_TIMEOUT: Duration = Duration::from_secs(15);
const WRITE_TIMEOUT: Duration = Duration::from_secs(5);
const SIGNAL_IDLE_TIMEOUT: Duration = Duration::from_secs(75);
const SIGNAL_QUEUE: usize = 32;
const MIN_RECONNECT: Duration = Duration::from_millis(100);
const MAX_RECONNECT: Duration = Duration::from_secs(3);
const STABLE_CONNECTION: Duration = Duration::from_secs(10);

type Socket = WebSocketStream<TlsStream<TcpStream>>;

pub struct SignalSocket(WebSocketStream<MaybeTlsStream<TcpStream>>);

impl SignalSocket {
    pub async fn connect(
        origin: &str,
        trust: RelayTrust,
        device_id: &str,
        token: &str,
    ) -> Result<Self> {
        Self::connect_inner(origin, Some(trust), device_id, token).await
    }

    async fn connect_inner(
        origin: &str,
        trust: Option<RelayTrust>,
        device_id: &str,
        token: &str,
    ) -> Result<Self> {
        let (scheme, _, _) = parse_origin(origin)?;
        ensure!(
            scheme == "wss" || !matches!(trust, Some(RelayTrust::PinnedSpki(_))),
            "SPKI pinning requires wss://"
        );
        let request = request(origin, SIGNAL_WS_PATH, token, Some(device_id))?;
        let config = Some(socket_config(SIGNAL_MAX_MESSAGE));
        let socket = if let ("wss", Some(trust)) = (scheme, trust) {
            let tls = dial_origin(origin, trust).await?;
            timeout(CONNECT_TIMEOUT, client_async_with_config(request, MaybeTlsStream::Rustls(tls), config)).await??.0
        } else {
            timeout(CONNECT_TIMEOUT, connect_async_with_config(request, config, true)).await??.0
        };
        Ok(Self(socket))
    }

    pub async fn send(&mut self, message: &SignalMessage) -> Result<()> {
        send(&mut self.0, signal_frame(message)?).await
    }

    pub async fn recv(&mut self) -> Result<Option<SignalEvent>> {
        loop {
            match timeout(SIGNAL_IDLE_TIMEOUT, self.0.next()).await?.transpose()? {
                Some(Message::Text(text)) => return Ok(Some(serde_json::from_str(&text)?)),
                None | Some(Message::Close(_)) => return Ok(None),
                Some(Message::Ping(_)) => timeout(WRITE_TIMEOUT, self.0.flush()).await??,
                Some(Message::Pong(_)) => {}
                _ => anyhow::bail!("unexpected signaling frame"),
            }
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum SignalState {
    Connecting = 1,
    Connected = 2,
    Reconnecting = 3,
    Rejected = 4,
}

pub struct SignalSession {
    outgoing: mpsc::Sender<Message>,
    incoming: mpsc::Receiver<SignalEvent>,
    state: watch::Receiver<SignalState>,
    worker: JoinHandle<()>,
}

impl SignalSession {
    pub fn start(
        origin: String,
        trust: Option<RelayTrust>,
        device_id: String,
        token: String,
    ) -> Result<Self> {
        let (scheme, _, _) = parse_origin(&origin)?;
        ensure!(
            scheme == "wss" || !matches!(trust, Some(RelayTrust::PinnedSpki(_))),
            "SPKI pinning requires wss://"
        );
        request(&origin, SIGNAL_WS_PATH, &token, Some(&device_id))?;
        let runtime = tokio::runtime::Handle::try_current()?;
        let (outgoing, mut out) = mpsc::channel(SIGNAL_QUEUE);
        let (events, incoming) = mpsc::channel(SIGNAL_QUEUE);
        let (status, state) = watch::channel(SignalState::Connecting);
        let worker = runtime.spawn(async move {
            let mut backoff = MIN_RECONNECT;
            loop {
                let disconnected = match SignalSocket::connect_inner(&origin, trust.clone(), &device_id, &token).await {
                    Ok(mut socket) => {
                        status.send_replace(SignalState::Connected);
                        let since = Instant::now();
                        if let Err(error) = run_signal(&mut socket, &mut out, &events).await {
                            tracing::trace!(%error, "signaling WebSocket disconnected");
                        }
                        if since.elapsed() >= STABLE_CONNECTION {
                            backoff = MIN_RECONNECT;
                        }
                        SignalState::Reconnecting
                    }
                    // 服务端也会用 401 拒绝同一设备尚未释放的旧连接。
                    Err(error) if signal_rejected(&error) => SignalState::Rejected,
                    Err(error) => {
                        tracing::trace!(%error, "signaling WebSocket connection failed");
                        SignalState::Reconnecting
                    }
                };
                status.send_replace(disconnected);
                // 报价和应答都有服务端状态，断线后由调用方重新取状态再决定是否发送。
                while out.try_recv().is_ok() {}
                sleep(backoff).await;
                backoff = (backoff * 2).min(MAX_RECONNECT);
            }
        });
        Ok(Self { outgoing, incoming, state, worker })
    }

    /// 断线时清空待发队列。服务端未提供逐条确认。
    pub fn try_send(&self, message: &SignalMessage) -> Result<()> {
        let frame = signal_frame(message)?;
        let connection = self.state.borrow();
        ensure!(*connection == SignalState::Connected, "signaling WebSocket is not connected");
        self.outgoing.try_send(frame)
            .map_err(|_| anyhow::anyhow!("signaling send queue is full or closed"))
    }

    pub async fn recv(&mut self) -> Option<SignalEvent> {
        self.incoming.recv().await
    }

    pub fn try_recv(&mut self) -> Result<SignalEvent, mpsc::error::TryRecvError> {
        self.incoming.try_recv()
    }

    pub fn state(&self) -> SignalState {
        *self.state.borrow()
    }
}

impl Drop for SignalSession {
    fn drop(&mut self) {
        self.worker.abort();
    }
}

async fn run_signal(
    socket: &mut SignalSocket,
    outgoing: &mut mpsc::Receiver<Message>,
    events: &mpsc::Sender<SignalEvent>,
) -> Result<()> {
    loop {
        tokio::select! {
            message = outgoing.recv() => match message {
                Some(message) => send(&mut socket.0, message).await?,
                None => return Ok(()),
            },
            event = socket.recv() => match event? {
                Some(event) => events.send(event).await?,
                None => return Ok(()),
            },
        }
    }
}

fn signal_frame(message: &SignalMessage) -> Result<Message> {
    ensure!(matches!(message,
        SignalMessage::SessionOffer { .. } | SignalMessage::SessionAnswer { .. } | SignalMessage::SessionPath { .. }
    ), "unsupported outbound signaling message");
    let json = serde_json::to_string(message)?;
    ensure!(json.len() <= SIGNAL_MAX_MESSAGE, "signaling frame exceeds maximum length");
    Ok(Message::Text(json.into()))
}

fn signal_rejected(error: &anyhow::Error) -> bool {
    use tokio_tungstenite::tungstenite::Error;
    matches!(error.downcast_ref::<Error>(), Some(Error::Http(response))
        if matches!(response.status(), StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN))
}

pub struct DerpSocket {
    pub(crate) socket: Socket,
    pub session_tag: u64,
    pub peer_ip: Option<std::net::IpAddr>,
}

impl DerpSocket {
    pub async fn connect(origin: &str, trust: RelayTrust, ticket: &str) -> Result<Self> {
        let tls = dial_origin(origin, trust).await?;
        Self::redeem(origin, tls, ticket).await
    }

    pub(crate) async fn redeem(
        origin: &str,
        tls: TlsStream<TcpStream>,
        ticket: &str,
    ) -> Result<Self> {
        ensure!(
            ticket.len() == 64 && ticket.bytes().all(|byte| byte.is_ascii_hexdigit()),
            "malformed relay ticket"
        );
        let mut socket = upgrade(origin, DERP_WS_PATH, tls, ticket, None, DERP_MAX_FRAME).await?;
        let Some(Message::Text(ready)) = timeout(PAIR_TIMEOUT, recv(&mut socket)).await?? else {
            anyhow::bail!("DERP relay closed before pairing");
        };
        let RelayReady {
            session_tag,
            peer_ip,
        } = serde_json::from_str(&ready)?;
        Ok(Self {
            socket,
            session_tag,
            peer_ip,
        })
    }

    pub fn negotiated_key_exchange_group(&self) -> Option<NamedGroup> {
        self.socket
            .get_ref()
            .get_ref()
            .1
            .negotiated_key_exchange_group()
            .map(|group| group.name())
    }

    pub async fn send(&mut self, frame: bytes::Bytes) -> Result<()> {
        ensure!(
            frame.len() <= DERP_MAX_FRAME,
            "DERP binary frame exceeds maximum length"
        );
        send(&mut self.socket, Message::Binary(frame)).await
    }

    pub async fn recv(&mut self) -> Result<Option<bytes::Bytes>> {
        match recv(&mut self.socket).await? {
            Some(Message::Binary(frame)) => Ok(Some(frame)),
            None => Ok(None),
            _ => anyhow::bail!("unexpected DERP frame"),
        }
    }
}

async fn upgrade(
    origin: &str,
    path: &str,
    tls: TlsStream<TcpStream>,
    token: &str,
    device: Option<&str>,
    limit: usize,
) -> Result<Socket> {
    let request = request(origin, path, token, device)?;
    let (socket, _) = timeout(
        CONNECT_TIMEOUT,
        client_async_with_config(request, tls, Some(socket_config(limit))),
    )
    .await??;
    Ok(socket)
}

fn request(origin: &str, path: &str, token: &str, device: Option<&str>) -> Result<Request<()>> {
    let mut request = format!("{}{path}", origin.trim_end_matches('/')).into_client_request()?;
    ensure!(!token.is_empty(), "missing WebSocket bearer");
    let mut auth = HeaderValue::from_str(&format!("Bearer {token}"))?;
    auth.set_sensitive(true);
    request.headers_mut().insert(AUTHORIZATION, auth);
    if let Some(device) = device {
        ensure!(!device.is_empty(), "missing signaling device ID");
        request
            .headers_mut()
            .insert(SIGNAL_DEVICE_HEADER, HeaderValue::from_str(device)?);
    }
    Ok(request)
}

fn socket_config(limit: usize) -> WebSocketConfig {
    WebSocketConfig::default()
        .max_frame_size(Some(limit))
        .max_message_size(Some(limit))
        .write_buffer_size(0)
        .max_write_buffer_size(2 * limit)
}

pub(crate) fn origin_host(origin: &str) -> Result<(String, u16)> {
    let (scheme, host, port) = parse_origin(origin)?;
    ensure!(scheme == "wss", "expected a wss:// origin");
    Ok((host, port))
}

fn parse_origin(origin: &str) -> Result<(&'static str, String, u16)> {
    let uri: Uri = origin.parse()?;
    ensure!(
        uri.path() == "/" && uri.query().is_none() && !uri.authority().is_some_and(|value| value.as_str().contains('@')),
        "expected a WebSocket origin"
    );
    let (scheme, default_port) = match uri.scheme_str() {
        Some("ws") => ("ws", 80),
        Some("wss") => ("wss", 443),
        _ => anyhow::bail!("expected ws:// or wss://"),
    };
    let host = uri
        .host()
        .context("missing WebSocket host")?
        .trim_matches(['[', ']'])
        .to_owned();
    let port = uri.port_u16().unwrap_or(default_port);
    ensure!(port != 0, "invalid WebSocket port");
    Ok((scheme, host, port))
}

pub(crate) async fn dial_origin(origin: &str, trust: RelayTrust) -> Result<TlsStream<TcpStream>> {
    let (host, port) = origin_host(origin)?;
    let name = ServerName::try_from(host.clone())?;
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let builder = rustls::ClientConfig::builder_with_provider(provider.clone())
        .with_protocol_versions(&[&rustls::version::TLS13])?;
    let mut tls = match trust {
        RelayTrust::Roots(roots) => builder.with_root_certificates(roots).with_no_client_auth(),
        RelayTrust::PinnedSpki(expected_pin) => builder
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(PinnedSpkiVerifier {
                expected_name: name.clone(),
                expected_pin,
                provider,
            }))
            .with_no_client_auth(),
    };
    tls.alpn_protocols = vec![b"http/1.1".to_vec()];
    tls.resumption = Resumption::disabled();
    timeout(CONNECT_TIMEOUT, async {
        let tcp = TcpStream::connect((host.as_str(), port)).await?;
        tcp.set_nodelay(true)?;
        Ok(TlsConnector::from(Arc::new(tls)).connect(name, tcp).await?)
    })
    .await
    .context("WebSocket connection timed out")?
}

async fn send<S: AsyncRead + AsyncWrite + Unpin>(socket: &mut WebSocketStream<S>, message: Message) -> Result<()> {
    timeout(WRITE_TIMEOUT, socket.send(message)).await??;
    Ok(())
}

async fn recv(socket: &mut Socket) -> Result<Option<Message>> {
    while let Some(message) = socket.next().await {
        match message? {
            Message::Close(_) => return Ok(None),
            Message::Ping(_) => timeout(WRITE_TIMEOUT, socket.flush()).await??,
            Message::Pong(_) => {}
            data => return Ok(Some(data)),
        }
    }
    Ok(None)
}
