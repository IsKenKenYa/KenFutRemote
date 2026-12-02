//! End-to-End Encryption (E2EE) inner envelope for media & input traffic traversing untrusted relays.
//! Key exchange: ephemeral X25519 ECDH + HKDF-SHA256 -> directional ChaCha20-Poly1305 AEAD keys.
//! Nonce layout: 4-byte direction tag + 8-byte monotonic counter (strictly non-repeating).

use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use ring::aead::{self, Aad, LessSafeKey, Nonce, UnboundKey};
use ring::agreement::{self, EphemeralPrivateKey, UnparsedPublicKey, X25519};
use ring::hkdf::{self, HKDF_SHA256};
use ring::rand::SystemRandom;
use thiserror::Error;

const DOMAIN_SALT: &[u8] = b"KenFutRemote-E2EE-v1";
const INFO_CLIENT_TO_HOST: &[u8] = b"kfr-e2ee-c2h";
const INFO_HOST_TO_CLIENT: &[u8] = b"kfr-e2ee-h2c";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum E2eeRole {
    Client,
    Host,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum E2eeError {
    #[error("cryptographic RNG failure")]
    RngFailed,
    #[error("invalid X25519 peer public key")]
    InvalidPeerKey,
    #[error("key derivation failed")]
    KeyDerivationFailed,
    #[error("AEAD encryption failed")]
    EncryptFailed,
    #[error("AEAD decryption or authentication failed")]
    DecryptFailed,
    #[error("nonce counter exhausted")]
    NonceExhausted,
    #[error("replayed packet sequence rejected")]
    ReplayedPacket,
}

pub struct E2eeKeyExchange {
    private: EphemeralPrivateKey,
    public: [u8; 32],
}

impl E2eeKeyExchange {
    pub fn generate() -> Result<Self, E2eeError> {
        let rng = SystemRandom::new();
        let private =
            EphemeralPrivateKey::generate(&X25519, &rng).map_err(|_| E2eeError::RngFailed)?;
        let pub_bytes = private
            .compute_public_key()
            .map_err(|_| E2eeError::RngFailed)?;
        let mut public = [0u8; 32];
        public.copy_from_slice(pub_bytes.as_ref());
        Ok(Self { private, public })
    }

    pub fn public_key_bytes(&self) -> [u8; 32] {
        self.public
    }

    pub fn public_key_hex(&self) -> String {
        self.public.iter().map(|b| format!("{b:02x}")).collect()
    }

    pub fn complete(
        self,
        role: E2eeRole,
        peer_public: &[u8; 32],
        session_id: &str,
    ) -> Result<E2eeSessionCipher, E2eeError> {
        let peer = UnparsedPublicKey::new(&X25519, peer_public);
        agreement::agree_ephemeral(self.private, &peer, |shared| {
            derive_session_cipher(role, shared, session_id)
        })
        .map_err(|_| E2eeError::InvalidPeerKey)?
    }
}

pub fn parse_x25519_hex(hex: &str) -> Result<[u8; 32], E2eeError> {
    let trimmed = hex.trim();
    if trimmed.len() != 64 {
        return Err(E2eeError::InvalidPeerKey);
    }
    let mut out = [0u8; 32];
    for (idx, slot) in out.iter_mut().enumerate() {
        let hi = trimmed.as_bytes()[idx * 2];
        let lo = trimmed.as_bytes()[idx * 2 + 1];
        let byte = (hex_nibble(hi)? << 4) | hex_nibble(lo)?;
        *slot = byte;
    }
    Ok(out)
}

fn hex_nibble(b: u8) -> Result<u8, E2eeError> {
    match b {
        b'0'..=b'9' => Ok(b - b'0'),
        b'a'..=b'f' => Ok(b - b'a' + 10),
        b'A'..=b'F' => Ok(b - b'A' + 10),
        _ => Err(E2eeError::InvalidPeerKey),
    }
}

struct KeyBytes([u8; 32]);

impl hkdf::KeyType for KeyBytes {
    fn len(&self) -> usize {
        32
    }
}

impl From<hkdf::Okm<'_, KeyBytes>> for KeyBytes {
    fn from(okm: hkdf::Okm<'_, KeyBytes>) -> Self {
        let mut out = [0u8; 32];
        okm.fill(&mut out).expect("32-byte HKDF output");
        Self(out)
    }
}

fn derive_session_cipher(
    role: E2eeRole,
    shared_secret: &[u8],
    session_id: &str,
) -> Result<E2eeSessionCipher, E2eeError> {
    let mut salt_bytes = Vec::with_capacity(DOMAIN_SALT.len() + session_id.len());
    salt_bytes.extend_from_slice(DOMAIN_SALT);
    salt_bytes.extend_from_slice(session_id.as_bytes());

    let salt = hkdf::Salt::new(HKDF_SHA256, &salt_bytes);
    let prk = salt.extract(shared_secret);

    let c2h: KeyBytes = prk
        .expand(&[INFO_CLIENT_TO_HOST], KeyBytes([0u8; 32]))
        .map_err(|_| E2eeError::KeyDerivationFailed)?
        .into();
    let h2c: KeyBytes = prk
        .expand(&[INFO_HOST_TO_CLIENT], KeyBytes([0u8; 32]))
        .map_err(|_| E2eeError::KeyDerivationFailed)?
        .into();

    let (send_raw, recv_raw, send_dir, recv_dir) = match role {
        E2eeRole::Client => (c2h.0, h2c.0, [0x43, 0x32, 0x48, 0x01], [0x48, 0x32, 0x43, 0x01]),
        E2eeRole::Host => (h2c.0, c2h.0, [0x48, 0x32, 0x43, 0x01], [0x43, 0x32, 0x48, 0x01]),
    };

    let send_key = LessSafeKey::new(
        UnboundKey::new(&aead::CHACHA20_POLY1305, &send_raw)
            .map_err(|_| E2eeError::KeyDerivationFailed)?,
    );
    let recv_key = LessSafeKey::new(
        UnboundKey::new(&aead::CHACHA20_POLY1305, &recv_raw)
            .map_err(|_| E2eeError::KeyDerivationFailed)?,
    );

    Ok(E2eeSessionCipher {
        send_key,
        recv_key,
        send_dir,
        recv_dir,
        send_seq: AtomicU64::new(1),
        replay: Mutex::new(ReplayWindow::default()),
    })
}

#[derive(Default)]
struct ReplayWindow {
    highest_seq: u64,
    bitmap: u64,
}

impl ReplayWindow {
    fn check_and_record(&mut self, seq: u64) -> Result<(), E2eeError> {
        if seq == 0 {
            return Err(E2eeError::ReplayedPacket);
        }
        if seq > self.highest_seq {
            let shift = seq - self.highest_seq;
            self.bitmap = if shift >= 64 { 0 } else { self.bitmap << shift };
            self.bitmap |= 1;
            self.highest_seq = seq;
            return Ok(());
        }
        let diff = self.highest_seq - seq;
        if diff >= 64 {
            return Err(E2eeError::ReplayedPacket);
        }
        let mask = 1u64 << diff;
        if (self.bitmap & mask) != 0 {
            return Err(E2eeError::ReplayedPacket);
        }
        self.bitmap |= mask;
        Ok(())
    }
}

/// Thread-safe bidirectional E2EE ChaCha20-Poly1305 session cipher with 64-packet replay protection.
/// Wire format: `seq: u64 (BE)` + `ciphertext` + `16-byte Poly1305 tag`.
pub struct E2eeSessionCipher {
    send_key: LessSafeKey,
    recv_key: LessSafeKey,
    send_dir: [u8; 4],
    recv_dir: [u8; 4],
    send_seq: AtomicU64,
    replay: Mutex<ReplayWindow>,
}

impl E2eeSessionCipher {
    pub fn seal(&self, aad: &[u8], plaintext: &[u8]) -> Result<Vec<u8>, E2eeError> {
        let seq = self.send_seq.fetch_add(1, Ordering::Relaxed);
        if seq == u64::MAX {
            return Err(E2eeError::NonceExhausted);
        }
        let nonce = build_nonce(self.send_dir, seq);
        let mut out = Vec::with_capacity(8 + plaintext.len() + aead::CHACHA20_POLY1305.tag_len());
        out.extend_from_slice(&seq.to_be_bytes());
        out.extend_from_slice(plaintext);
        let tag = self
            .send_key
            .seal_in_place_separate_tag(nonce, Aad::from(aad), &mut out[8..])
            .map_err(|_| E2eeError::EncryptFailed)?;
        out.extend_from_slice(tag.as_ref());
        Ok(out)
    }

    pub fn open(&self, aad: &[u8], sealed: &[u8]) -> Result<Vec<u8>, E2eeError> {
        let min_len = 8 + aead::CHACHA20_POLY1305.tag_len();
        if sealed.len() < min_len {
            return Err(E2eeError::DecryptFailed);
        }
        let seq = u64::from_be_bytes(sealed[0..8].try_into().map_err(|_| E2eeError::DecryptFailed)?);
        let nonce = build_nonce(self.recv_dir, seq);
        let mut buf = sealed[8..].to_vec();
        let plain = self
            .recv_key
            .open_in_place(nonce, Aad::from(aad), &mut buf)
            .map_err(|_| E2eeError::DecryptFailed)?;
        // Record sequence only AFTER cryptographic authentication succeeds (prevents DoS window shifting).
        self.replay
            .lock()
            .map_err(|_| E2eeError::DecryptFailed)?
            .check_and_record(seq)?;
        Ok(plain.to_vec())
    }
}

fn build_nonce(dir: [u8; 4], seq: u64) -> Nonce {
    let mut raw = [0u8; 12];
    raw[0..4].copy_from_slice(&dir);
    raw[4..12].copy_from_slice(&seq.to_be_bytes());
    Nonce::assume_unique_for_key(raw)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn e2ee_round_trip_blocks_tampering_and_hides_plaintext_from_relay() {
        let client_kx = E2eeKeyExchange::generate().unwrap();
        let host_kx = E2eeKeyExchange::generate().unwrap();
        let client_pub = client_kx.public_key_bytes();
        let host_pub = host_kx.public_key_bytes();

        let client = client_kx.complete(E2eeRole::Client, &host_pub, "sess-42").unwrap();
        let host = host_kx.complete(E2eeRole::Host, &client_pub, "sess-42").unwrap();

        let secret_frame = b"NALU-SENSITIVE-DESKTOP-FRAME-CONTENT";
        let sealed = host.seal(b"frame-1", secret_frame).unwrap();
        assert!(!sealed.windows(9).any(|w| w == b"SENSITIVE"));
        assert_eq!(client.open(b"frame-1", &sealed).unwrap(), secret_frame);

        // Replay of an already-accepted packet must be rejected
        assert_eq!(client.open(b"frame-1", &sealed), Err(E2eeError::ReplayedPacket));

        // Wrong AAD or bit-flip must fail authentication
        assert_eq!(client.open(b"frame-2", &sealed), Err(E2eeError::DecryptFailed));
        let mut tampered = sealed.clone();
        tampered[10] ^= 0xFF;
        assert_eq!(client.open(b"frame-1", &tampered), Err(E2eeError::DecryptFailed));

        // Client -> Host direction uses independent key
        let input_pkt = b"KEY-PASSWORD-STROKE";
        let sealed_in = client.seal(b"input", input_pkt).unwrap();
        assert_eq!(host.open(b"input", &sealed_in).unwrap(), input_pkt);
        assert_eq!(client.open(b"input", &sealed_in), Err(E2eeError::DecryptFailed));
    }
}
