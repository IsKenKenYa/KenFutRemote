use std::collections::{BTreeMap, btree_map::Entry};
use std::fmt::Write;
use std::fs::{self, File};
use std::io::ErrorKind;
use std::net::SocketAddr;
use std::path::Path;

use anyhow::{Context, Result};
use ring::rand;
use thiserror::Error;

use super::SpkiFingerprint;

#[derive(Clone, Copy, Debug, Error, PartialEq, Eq)]
#[error(
    "LAN Direct TLS SPKI mismatch for {endpoint} (expected {}, presented {})",
    encode_hex(expected),
    encode_hex(presented)
)]
pub struct SpkiMismatch {
    pub endpoint: SocketAddr,
    pub expected: SpkiFingerprint,
    pub presented: SpkiFingerprint,
}

pub fn parse_spki_fingerprint(hex: &str) -> Result<SpkiFingerprint> {
    fn decode(hex: &str) -> Option<SpkiFingerprint> {
        let mut fingerprint = [0; 32];
        if hex.len() != 2 * fingerprint.len() {
            return None;
        }
        for (byte, pair) in fingerprint.iter_mut().zip(hex.as_bytes().as_chunks::<2>().0) {
            let high = char::from(pair[0]).to_digit(16)?;
            let low = char::from(pair[1]).to_digit(16)?;
            *byte = (16 * high + low) as u8;
        }
        Some(fingerprint)
    }
    decode(hex).context("SPKI SHA-256 pin must contain exactly 64 hexadecimal characters")
}

pub(super) fn encode_hex(bytes: &[u8]) -> String {
    let mut hex = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        write!(hex, "{byte:02x}").expect("writing to a String cannot fail");
    }
    hex
}

/// A snapshot of the endpoint pins owned by one caller. Record a pin only
/// after bootstrap returns a fingerprint verified by the TLS handshake.
#[derive(Debug, Default)]
pub struct TofuPinStore {
    pins: BTreeMap<SocketAddr, SpkiFingerprint>,
}

impl TofuPinStore {
    /// A missing file starts a new store. Invalid data is reported to the caller.
    pub fn load(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        let file = match File::open(path) {
            Ok(file) => file,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Self::default()),
            Err(error) => return Err(error).context("opening LAN Direct pin store"),
        };
        let entries: BTreeMap<String, String> =
            serde_json::from_reader(file).context("reading LAN Direct pin store")?;
        let mut store = Self::default();
        for (endpoint, hex) in entries {
            let addr = endpoint
                .parse()
                .with_context(|| format!("invalid endpoint {endpoint}"))?;
            let pin =
                parse_spki_fingerprint(&hex).with_context(|| format!("invalid pin for {addr}"))?;
            store.record(addr, pin)?;
        }
        Ok(store)
    }

    pub fn pin(&self, endpoint: SocketAddr) -> Option<SpkiFingerprint> {
        self.pins.get(&endpoint).copied()
    }

    pub fn record(
        &mut self,
        endpoint: SocketAddr,
        presented: SpkiFingerprint,
    ) -> Result<(), SpkiMismatch> {
        match self.pins.entry(endpoint) {
            Entry::Vacant(entry) => {
                entry.insert(presented);
            }
            Entry::Occupied(entry) if *entry.get() != presented => {
                return Err(SpkiMismatch {
                    endpoint,
                    expected: *entry.get(),
                    presented,
                });
            }
            Entry::Occupied(_) => {}
        }
        Ok(())
    }

    /// Replace the file atomically so a failed write preserves the previous pins.
    pub fn save(&self, path: impl AsRef<Path>) -> Result<()> {
        let path = path.as_ref();
        let entries: BTreeMap<_, _> = self
            .pins
            .iter()
            .map(|(endpoint, pin)| (endpoint, encode_hex(pin)))
            .collect();
        let suffix = rand::generate::<[u8; 16]>(&rand::SystemRandom::new())
            .map_err(|_| anyhow::anyhow!("could not generate a temporary pin store name"))?;
        let temporary =
            path.with_file_name(format!(".kfr-pins-{}.tmp", encode_hex(&suffix.expose())));
        let mut file =
            File::create_new(&temporary).context("creating temporary LAN Direct pin store")?;
        let written = serde_json::to_writer(&mut file, &entries)
            .context("writing LAN Direct pin store")
            .and_then(|()| file.sync_all().context("syncing LAN Direct pin store"));
        drop(file);
        let saved = written
            .and_then(|()| fs::rename(&temporary, path).context("replacing LAN Direct pin store"));
        if saved.is_err() {
            let _ = fs::remove_file(temporary);
        }
        saved
    }
}
