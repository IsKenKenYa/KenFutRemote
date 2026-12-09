use std::{sync::Arc, time::Duration};

use anyhow::{Context, Result};
use axum::{
    extract::{
        State, WebSocketUpgrade,
        ws::{Message, WebSocket},
    },
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use kfr_protocol::signal::{SIGNAL_DEVICE_HEADER, SIGNAL_MAX_MESSAGE, SignalMessage};
use tokio::{
    sync::Notify,
    time::{interval, timeout},
};

use crate::{
    api::{ApiState, bearer},
    signal::SignalService,
};

const HEARTBEAT: Duration = Duration::from_secs(30);
const WRITE_TIMEOUT: Duration = Duration::from_secs(5);

pub(crate) async fn upgrade(
    State(state): State<ApiState>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    let Some(token) = bearer(&headers) else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    let Some(device) = headers
        .get(SIGNAL_DEVICE_HEADER)
        .and_then(|value| value.to_str().ok())
    else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    let Ok((ready, permit)) = state.signal.subscribe(device, token) else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    let (device, token) = (device.to_owned(), token.to_owned());
    ws.max_message_size(SIGNAL_MAX_MESSAGE)
        .max_frame_size(SIGNAL_MAX_MESSAGE)
        .write_buffer_size(0)
        .max_write_buffer_size(2 * SIGNAL_MAX_MESSAGE)
        .on_upgrade(move |socket| async move {
            let _permit = permit;
            if let Err(error) = run(socket, state.signal, device, token, ready).await {
                tracing::trace!(%error, "WebSocket signaling ended");
            }
        })
}

async fn run(
    mut socket: WebSocket,
    signal: SignalService,
    device: String,
    token: String,
    ready: Arc<Notify>,
) -> Result<()> {
    let mut heartbeat = interval(HEARTBEAT);
    let mut pong_received = true;
    loop {
        let notified = ready.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        for event in signal.poll(&device, &token)? {
            timeout(
                WRITE_TIMEOUT,
                socket.send(Message::Text(serde_json::to_string(&event)?.into())),
            )
            .await??;
        }
        tokio::select! {
            _ = &mut notified => (),
            _ = heartbeat.tick() => {
                anyhow::ensure!(pong_received, "WebSocket signaling heartbeat expired");
                pong_received = false;
                timeout(WRITE_TIMEOUT, socket.send(Message::Ping(Default::default()))).await??;
            }
            incoming = socket.recv() => match incoming {
                None | Some(Ok(Message::Close(_))) => return Ok(()),
                Some(Ok(Message::Pong(_))) => pong_received = true,
                Some(Ok(Message::Ping(_))) => (),
                Some(Ok(Message::Text(text))) => {
                    let message = serde_json::from_str(&text).context("invalid WebSocket signaling message")?;
                    match &message {
                        SignalMessage::SessionOffer { from_device_id, .. } if from_device_id == &device => {
                            signal.offer(&token, message).await?;
                        }
                        SignalMessage::SessionAnswer { .. } => signal.answer(&device, &token, message).await?,
                        SignalMessage::SessionPath { .. } => signal.exchange_path(&device, &token, message).await?,
                        _ => anyhow::bail!("unsupported WebSocket signaling message"),
                    }
                }
                Some(Ok(Message::Binary(_))) => anyhow::bail!("signaling expects JSON text"),
                Some(Err(error)) => return Err(error.into()),
            }
        }
    }
}
