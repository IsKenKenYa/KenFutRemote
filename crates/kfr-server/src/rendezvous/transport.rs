use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use bytes::{Bytes, BytesMut};
use futures_util::{SinkExt, StreamExt};
use prost::Message;
use sodiumoxide::crypto::{box_, generichash, secretbox};
use tokio::{net::TcpStream, time::timeout};
use tokio_util::codec::Framed;

use crate::{
    identity::Identity,
    wire::{BytesCodec, KeyExchange, KxParams, MAX_CONTROL_FRAME, Packet},
};

const HANDSHAKE_GRACE: Duration = Duration::from_millis(150);
const WRITE_TIMEOUT: Duration = Duration::from_secs(5);
const KX_VERSION: u32 = 1;

pub(super) struct Transport {
    framed: Framed<TcpStream, BytesCodec>,
    keys: Option<(secretbox::Key, secretbox::Key)>,
    sent: u64,
    received: u64,
}

impl Transport {
    pub fn new(stream: TcpStream) -> Self {
        Self {
            framed: Framed::new(stream, BytesCodec(MAX_CONTROL_FRAME)),
            keys: None,
            sent: 0,
            received: 0,
        }
    }

    pub async fn first(&mut self, identity: &Identity) -> Result<Option<BytesMut>> {
        if let Ok(first) = timeout(HANDSHAKE_GRACE, self.framed.next()).await {
            return Ok(first.transpose()?);
        }
        let (mut public, secret) = box_::gen_keypair();
        public.0[31] |= 0x80;
        let mut params = b"rdkx-params".to_vec();
        KxParams {
            pk: public.0.to_vec(),
            version: KX_VERSION,
        }
        .encode(&mut params)?;
        self.send(Packet::KeyExchange(KeyExchange {
            keys: vec![identity.signed_message(&public.0)],
            version: KX_VERSION,
            signed_params: identity.signed_message(&params),
        }))
        .await?;
        let Some(bytes) = self.next().await? else {
            return Ok(None);
        };
        let Some(Packet::KeyExchange(exchange)) = Packet::decode(&bytes)? else {
            return Ok(Some(bytes));
        };
        let [peer, sealed] = exchange.keys.as_slice() else {
            bail!("invalid rendezvous key exchange")
        };
        ensure!(
            exchange.version <= KX_VERSION,
            "unsupported rendezvous key exchange version"
        );
        let initiator =
            box_::PublicKey::from_slice(peer).context("invalid rendezvous exchange public key")?;
        let key = box_::open(
            sealed,
            &box_::Nonce([0; box_::NONCEBYTES]),
            &initiator,
            &secret,
        )
        .map_err(|()| anyhow::anyhow!("invalid rendezvous sealed key"))?;
        let key = secretbox::Key::from_slice(&key).context("invalid rendezvous symmetric key")?;
        self.keys = Some(if exchange.version == 0 {
            (key.clone(), key)
        } else {
            (
                derive(&key, 2, &initiator, &public)?,
                derive(&key, 1, &initiator, &public)?,
            )
        });
        self.next().await
    }

    pub async fn next(&mut self) -> Result<Option<BytesMut>> {
        let Some(mut bytes) = self.framed.next().await.transpose()? else {
            return Ok(None);
        };
        if let Some((_, key)) = &self.keys
            && !bytes.is_empty()
        {
            self.received += 1;
            let plain = secretbox::open(&bytes, &nonce(self.received), key)
                .map_err(|()| anyhow::anyhow!("invalid rendezvous encrypted frame"))?;
            bytes.clear();
            bytes.extend_from_slice(&plain);
        }
        Ok(Some(bytes))
    }

    pub async fn send(&mut self, packet: Packet) -> Result<()> {
        let mut bytes = packet.to_wire();
        if let Some((key, _)) = &self.keys {
            self.sent += 1;
            bytes = secretbox::seal(&bytes, &nonce(self.sent), key).into();
        }
        timeout(WRITE_TIMEOUT, self.framed.send(bytes)).await??;
        Ok(())
    }

    pub async fn ping(&mut self) -> Result<()> {
        timeout(WRITE_TIMEOUT, self.framed.send(Bytes::new())).await??;
        Ok(())
    }
}

fn nonce(sequence: u64) -> secretbox::Nonce {
    let mut nonce = [0; secretbox::NONCEBYTES];
    nonce[..8].copy_from_slice(&sequence.to_le_bytes());
    secretbox::Nonce(nonce)
}

fn derive(
    key: &secretbox::Key,
    direction: u8,
    initiator: &box_::PublicKey,
    responder: &box_::PublicKey,
) -> Result<secretbox::Key> {
    let error = |()| anyhow::anyhow!("deriving rendezvous transport key");
    let mut hash =
        generichash::State::new(Some(secretbox::KEYBYTES), Some(&key.0)).map_err(error)?;
    for part in [
        b"rdkx-spl".as_slice(),
        &[direction],
        &KX_VERSION.to_le_bytes(),
        &KX_VERSION.to_le_bytes(),
        &initiator.0,
        &responder.0,
    ] {
        hash.update(part).map_err(error)?;
    }
    secretbox::Key::from_slice(hash.finalize().map_err(error)?.as_ref())
        .context("invalid derived rendezvous key")
}
