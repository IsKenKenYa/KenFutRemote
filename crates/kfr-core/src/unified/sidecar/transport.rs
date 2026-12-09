use std::{
    collections::HashMap,
    sync::{Mutex, OnceLock},
};

use anyhow::Result;
use kfr_protocol::extensions::sidecar::PORT_FORWARD_ALPN;
use quinn::{Connection, Endpoint, RecvStream, SendStream};
use serde::{Deserialize, Serialize};
use tokio::time::timeout;

use super::{STREAM_IO_TIMEOUT, dial_alpn};

pub(crate) const CONTROL_STREAM: &[u8; 4] = b"KFC1";
pub(crate) const SIDECAR_STREAM: &[u8; 4] = b"KFS1";
pub(crate) const PORT_FORWARD_STREAM: &[u8; 4] = b"KFP1";

#[derive(Deserialize, Serialize)]
pub(crate) struct MediaSidecar<T> {
    #[serde(flatten)]
    pub media: T,
    #[serde(default)]
    pub sidecar_mux: bool,
}

fn active_media() -> &'static Mutex<HashMap<String, Connection>> {
    static MEDIA: OnceLock<Mutex<HashMap<String, Connection>>> = OnceLock::new();
    MEDIA.get_or_init(Mutex::default)
}

pub(crate) struct MediaRegistration {
    session_id: String,
    connection_id: usize,
}

impl MediaRegistration {
    pub(crate) fn new(session_id: &str, connection: &Connection) -> Self {
        active_media()
            .lock()
            .expect("media session registry lock poisoned")
            .insert(session_id.to_owned(), connection.clone());
        Self {
            session_id: session_id.to_owned(),
            connection_id: connection.stable_id(),
        }
    }
}

impl Drop for MediaRegistration {
    fn drop(&mut self) {
        let mut media = active_media()
            .lock()
            .expect("media session registry lock poisoned");
        if media
            .get(&self.session_id)
            .is_some_and(|conn| conn.stable_id() == self.connection_id)
        {
            media.remove(&self.session_id);
        }
    }
}

pub(super) struct SidecarTransport {
    pub connection: Connection,
    standalone: Option<Endpoint>,
    prefix: &'static [u8; 4],
}

impl SidecarTransport {
    pub async fn connect(endpoint: &str, pin: &str, session_id: &str, alpn: &[u8]) -> Result<Self> {
        let prefix = if alpn == PORT_FORWARD_ALPN {
            PORT_FORWARD_STREAM
        } else {
            SIDECAR_STREAM
        };
        let active = active_media()
            .lock()
            .expect("media session registry lock poisoned")
            .get(session_id)
            .filter(|conn| conn.close_reason().is_none())
            .cloned();
        if let Some(connection) = active {
            return Ok(Self {
                connection,
                standalone: None,
                prefix,
            });
        }
        let (endpoint, connection) = dial_alpn(endpoint, pin, alpn).await?;
        Ok(Self {
            connection,
            standalone: Some(endpoint),
            prefix,
        })
    }

    pub async fn open(&self) -> Result<(SendStream, RecvStream)> {
        timeout(STREAM_IO_TIMEOUT, async {
            let (mut send, recv) = self.connection.open_bi().await?;
            if self.standalone.is_none() {
                send.write_all(self.prefix).await?;
            }
            Ok((send, recv))
        })
        .await?
    }
}

impl Drop for SidecarTransport {
    fn drop(&mut self) {
        if self.standalone.is_some() {
            self.connection.close(0u8.into(), b"sidecar finished");
        }
    }
}
