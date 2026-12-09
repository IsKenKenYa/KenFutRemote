//! 使用 TLS 1.3 和 SPKI 校验连接 WebSocket 信令与中转服务。

use std::{sync::Arc, time::Duration};

use anyhow::{Context, Result, ensure};
use futures_util::{SinkExt, StreamExt};
use kfr_protocol::signal::{
    DERP_MAX_FRAME, DERP_WS_PATH, RelayReady, SIGNAL_DEVICE_HEADER, SIGNAL_MAX_MESSAGE,
    SIGNAL_WS_PATH, SignalEvent, SignalMessage,
};
use rustls::{NamedGroup, client::Resumption, pki_types::ServerName};
use tokio::{net::TcpStream, time::timeout};
use tokio_rustls::{TlsConnector, client::TlsStream};
use tokio_tungstenite::{
    WebSocketStream, client_async_with_config,
    tungstenite::{
        Message,
        client::IntoClientRequest,
        http::{HeaderValue, header::AUTHORIZATION},
        protocol::WebSocketConfig,
    },
};

use crate::unified::media::{PinnedSpkiVerifier, relay::RelayTrust};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const PAIR_TIMEOUT: Duration = Duration::from_secs(15);
const WRITE_TIMEOUT: Duration = Duration::from_secs(5);

type Socket = WebSocketStream<TlsStream<TcpStream>>;

pub struct SignalSocket(Socket);

impl SignalSocket {
    pub async fn connect(
        origin: &str,
        trust: RelayTrust,
        device_id: &str,
        token: &str,
    ) -> Result<Self> {
        Ok(Self(
            connect(
                origin,
                SIGNAL_WS_PATH,
                trust,
                token,
                Some(device_id),
                SIGNAL_MAX_MESSAGE,
            )
            .await?,
        ))
    }

    pub async fn send(&mut self, message: &SignalMessage) -> Result<()> {
        send(
            &mut self.0,
            Message::Text(serde_json::to_string(message)?.into()),
        )
        .await
    }

    pub async fn recv(&mut self) -> Result<Option<SignalEvent>> {
        match recv(&mut self.0).await? {
            Some(Message::Text(text)) => Ok(Some(serde_json::from_str(&text)?)),
            None => Ok(None),
            _ => anyhow::bail!("unexpected signaling frame"),
        }
    }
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

async fn connect(
    origin: &str,
    path: &str,
    trust: RelayTrust,
    token: &str,
    device: Option<&str>,
    limit: usize,
) -> Result<Socket> {
    let tls = dial_origin(origin, trust).await?;
    upgrade(origin, path, tls, token, device, limit).await
}

async fn upgrade(
    origin: &str,
    path: &str,
    tls: TlsStream<TcpStream>,
    token: &str,
    device: Option<&str>,
    limit: usize,
) -> Result<Socket> {
    let mut request = format!("{}{path}", origin.trim_end_matches('/')).into_client_request()?;
    let mut auth = HeaderValue::from_str(&format!("Bearer {token}"))?;
    auth.set_sensitive(true);
    request.headers_mut().insert(AUTHORIZATION, auth);
    if let Some(device) = device {
        request
            .headers_mut()
            .insert(SIGNAL_DEVICE_HEADER, HeaderValue::from_str(device)?);
    }
    let config = WebSocketConfig::default()
        .max_frame_size(Some(limit))
        .max_message_size(Some(limit))
        .write_buffer_size(0)
        .max_write_buffer_size(2 * limit);
    let (socket, _) = timeout(
        CONNECT_TIMEOUT,
        client_async_with_config(request, tls, Some(config)),
    )
    .await??;
    Ok(socket)
}

pub(crate) fn origin_host(origin: &str) -> Result<(String, u16)> {
    let uri: tokio_tungstenite::tungstenite::http::Uri = origin.parse()?;
    ensure!(
        uri.scheme_str() == Some("wss") && uri.path() == "/" && uri.query().is_none(),
        "expected a wss:// origin"
    );
    let host = uri
        .host()
        .context("missing WebSocket host")?
        .trim_matches(['[', ']'])
        .to_owned();
    let port = uri.port_u16().unwrap_or(443);
    ensure!(port != 0, "invalid WebSocket port");
    Ok((host, port))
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

async fn send(socket: &mut Socket, message: Message) -> Result<()> {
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
