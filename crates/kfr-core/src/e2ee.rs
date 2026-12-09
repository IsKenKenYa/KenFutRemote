//! End-to-End Encryption (E2EE) inner envelope for media & input traffic traversing untrusted relays.
//! X25519 and optional ML-KEM-768 feed HKDF-SHA256 and directional ChaCha20-Poly1305 keys.
//! Nonce layout: 4-byte direction and channel tag + 8-byte monotonic counter.

use std::sync::{
    Mutex,
    atomic::{AtomicU64, Ordering},
};

use ml_kem::{
    B32, Decapsulate, DecapsulationKey768, EncapsulationKey768, KeyExport, Seed,
    ml_kem_768::Ciphertext,
};
use ring::{
    aead::{self, Aad, LessSafeKey, Nonce, UnboundKey},
    agreement::{self, EphemeralPrivateKey, UnparsedPublicKey, X25519},
    hkdf::{self, HKDF_SHA256},
    rand::{SecureRandom, SystemRandom},
};
use thiserror::Error;

const DOMAIN_SALT: &[u8] = b"KenFutRemote-E2EE-v1";
const HYBRID_SALT: &[u8] = b"KenFutRemote-E2EE-X25519-MLKEM768-v1";
const INFO_CLIENT_TO_HOST: &[u8] = b"kfr-e2ee-c2h";
const INFO_HOST_TO_CLIENT: &[u8] = b"kfr-e2ee-h2c";
const REPLAY_WINDOW_PACKETS: u64 = 2_048;
const CHANNEL_COUNT: usize = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum E2eeRole {
    Client,
    Host,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum E2eeChannel {
    Video = 1,
    Audio = 2,
    Input = 3,
    Control = 4,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum E2eeError {
    #[error("cryptographic RNG failure")]
    RngFailed,
    #[error("invalid X25519 peer public key")]
    InvalidPeerKey,
    #[error("invalid ML-KEM-768 key or ciphertext")]
    InvalidKemMaterial,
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
        hex::encode(self.public)
    }

    pub fn complete(
        self,
        role: E2eeRole,
        peer_public: &[u8; 32],
        session_id: &str,
    ) -> Result<E2eeSessionCipher, E2eeError> {
        self.complete_with_kem(role, peer_public, session_id, None)
    }

    pub fn accept_hybrid(
        self,
        peer_public: &[u8; 32],
        encapsulation_key_hex: &str,
        session_id: &str,
    ) -> Result<(E2eeSessionCipher, String), E2eeError> {
        let mut key = ml_kem::Key::<EncapsulationKey768>::default();
        hex::decode_to_slice(encapsulation_key_hex, key.as_mut_slice())
            .map_err(|_| E2eeError::InvalidKemMaterial)?;
        let key = EncapsulationKey768::new(&key).map_err(|_| E2eeError::InvalidKemMaterial)?;
        let mut entropy = B32::default();
        SystemRandom::new()
            .fill(entropy.as_mut_slice())
            .map_err(|_| E2eeError::RngFailed)?;
        let (ct, secret) = key.encapsulate_deterministic(&entropy);
        let cipher =
            self.complete_with_kem(E2eeRole::Host, peer_public, session_id, Some(&secret))?;
        Ok((cipher, hex::encode(ct)))
    }

    fn complete_with_kem(
        self,
        role: E2eeRole,
        peer_public: &[u8; 32],
        session_id: &str,
        kem: Option<&ml_kem::SharedKey>,
    ) -> Result<E2eeSessionCipher, E2eeError> {
        let peer = UnparsedPublicKey::new(&X25519, peer_public);
        agreement::agree_ephemeral(self.private, &peer, |shared| {
            if let Some(kem) = kem {
                let mut combined = [0; 64];
                combined[..32].copy_from_slice(shared);
                combined[32..].copy_from_slice(kem.as_slice());
                derive_session_cipher(role, &combined, session_id, HYBRID_SALT)
            } else {
                derive_session_cipher(role, shared, session_id, DOMAIN_SALT)
            }
        })
        .map_err(|_| E2eeError::InvalidPeerKey)?
    }
}

pub struct HybridClientExchange {
    x25519: E2eeKeyExchange,
    mlkem: DecapsulationKey768,
}

impl HybridClientExchange {
    pub fn generate() -> Result<(Self, String), E2eeError> {
        let mut seed = Seed::default();
        SystemRandom::new()
            .fill(seed.as_mut_slice())
            .map_err(|_| E2eeError::RngFailed)?;
        let mlkem = DecapsulationKey768::from_seed(seed);
        let ek_hex = hex::encode(mlkem.encapsulation_key().to_bytes());
        Ok((
            Self {
                x25519: E2eeKeyExchange::generate()?,
                mlkem,
            },
            ek_hex,
        ))
    }

    pub fn public_key_bytes(&self) -> [u8; 32] {
        self.x25519.public_key_bytes()
    }

    pub fn public_key_hex(&self) -> String {
        self.x25519.public_key_hex()
    }

    pub fn complete(
        self,
        peer_public: &[u8; 32],
        ciphertext_hex: Option<&str>,
        session_id: &str,
    ) -> Result<E2eeSessionCipher, E2eeError> {
        let Some(ciphertext_hex) = ciphertext_hex else {
            return self
                .x25519
                .complete(E2eeRole::Client, peer_public, session_id);
        };
        let mut ciphertext = Ciphertext::default();
        hex::decode_to_slice(ciphertext_hex, ciphertext.as_mut_slice())
            .map_err(|_| E2eeError::InvalidKemMaterial)?;
        let secret = self.mlkem.decapsulate(&ciphertext);
        self.x25519
            .complete_with_kem(E2eeRole::Client, peer_public, session_id, Some(&secret))
    }
}

pub fn parse_x25519_hex(hex: &str) -> Result<[u8; 32], E2eeError> {
    let mut out = [0u8; 32];
    hex::decode_to_slice(hex.trim(), &mut out).map_err(|_| E2eeError::InvalidPeerKey)?;
    Ok(out)
}

fn derive_session_cipher(
    role: E2eeRole,
    shared_secret: &[u8],
    session_id: &str,
    domain: &[u8],
) -> Result<E2eeSessionCipher, E2eeError> {
    let mut salt_bytes = Vec::with_capacity(domain.len() + session_id.len());
    salt_bytes.extend_from_slice(domain);
    salt_bytes.extend_from_slice(session_id.as_bytes());

    let salt = hkdf::Salt::new(HKDF_SHA256, &salt_bytes);
    let prk = salt.extract(shared_secret);

    let mut c2h = [0; 32];
    let mut h2c = [0; 32];
    for (info, out) in [
        (INFO_CLIENT_TO_HOST, &mut c2h),
        (INFO_HOST_TO_CLIENT, &mut h2c),
    ] {
        prk.expand(&[info], &aead::CHACHA20_POLY1305)
            .and_then(|okm| okm.fill(out))
            .map_err(|_| E2eeError::KeyDerivationFailed)?;
    }

    let (send_raw, recv_raw, send_dir, recv_dir) = match role {
        E2eeRole::Client => (c2h, h2c, [0x43, 0x32, 0x48, 0x01], [0x48, 0x32, 0x43, 0x01]),
        E2eeRole::Host => (h2c, c2h, [0x48, 0x32, 0x43, 0x01], [0x43, 0x32, 0x48, 0x01]),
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
        send_seq: std::array::from_fn(|_| AtomicU64::new(1)),
        replay: Default::default(),
        legacy_channels: false,
        hybrid: domain == HYBRID_SALT,
    })
}

const REPLAY_WORDS: usize = (REPLAY_WINDOW_PACKETS / u64::BITS as u64) as usize + 1;

#[derive(Clone, Copy, Default)]
struct ReplayWord {
    index: u64,
    bits: u64,
}

struct ReplayWindow {
    highest_seq: u64,
    words: [ReplayWord; REPLAY_WORDS],
}

impl Default for ReplayWindow {
    fn default() -> Self {
        Self {
            highest_seq: 0,
            words: [ReplayWord::default(); REPLAY_WORDS],
        }
    }
}

impl ReplayWindow {
    fn check_and_record(&mut self, seq: u64) -> Result<(), E2eeError> {
        if seq == 0 || self.highest_seq.saturating_sub(seq) >= REPLAY_WINDOW_PACKETS {
            return Err(E2eeError::ReplayedPacket);
        }
        let index = seq / u64::from(u64::BITS);
        let word = &mut self.words[(index % REPLAY_WORDS as u64) as usize];
        // 窗口跨过字边界时需要多一个字。用编号区分环中旧字，无需整体移动位图。
        if word.index != index {
            *word = ReplayWord { index, bits: 0 };
        }
        let mask = 1u64 << (seq % u64::from(u64::BITS));
        if (word.bits & mask) != 0 {
            return Err(E2eeError::ReplayedPacket);
        }
        word.bits |= mask;
        self.highest_seq = self.highest_seq.max(seq);
        Ok(())
    }
}

/// Thread-safe ChaCha20-Poly1305 session cipher with a 2048-packet replay window per channel.
/// Wire format: `seq: u64 (BE)` + `ciphertext` + `16-byte Poly1305 tag`.
pub struct E2eeSessionCipher {
    send_key: LessSafeKey,
    recv_key: LessSafeKey,
    send_dir: [u8; 4],
    recv_dir: [u8; 4],
    send_seq: [AtomicU64; CHANNEL_COUNT],
    replay: [Mutex<ReplayWindow>; CHANNEL_COUNT],
    legacy_channels: bool,
    hybrid: bool,
}

impl E2eeSessionCipher {
    pub fn uses_hybrid_key_exchange(&self) -> bool {
        self.hybrid
    }

    pub fn seal(&self, aad: &[u8], plaintext: &[u8]) -> Result<Vec<u8>, E2eeError> {
        self.seal_in_channel(0, aad, plaintext)
    }

    pub fn open(&self, aad: &[u8], sealed: &[u8]) -> Result<Vec<u8>, E2eeError> {
        self.open_in_channel(0, aad, sealed)
    }

    pub fn seal_channel(
        &self,
        channel: E2eeChannel,
        aad: &[u8],
        plaintext: &[u8],
    ) -> Result<Vec<u8>, E2eeError> {
        self.seal_in_channel(self.channel_index(channel), aad, plaintext)
    }

    pub fn open_channel(
        &self,
        channel: E2eeChannel,
        aad: &[u8],
        sealed: &[u8],
    ) -> Result<Vec<u8>, E2eeError> {
        self.open_in_channel(self.channel_index(channel), aad, sealed)
    }

    pub(crate) fn with_channel_separation(mut self, enabled: bool) -> Self {
        self.legacy_channels = !enabled;
        self
    }

    fn channel_index(&self, channel: E2eeChannel) -> usize {
        if self.legacy_channels {
            0
        } else {
            channel as usize
        }
    }

    fn seal_in_channel(
        &self,
        index: usize,
        aad: &[u8],
        plaintext: &[u8],
    ) -> Result<Vec<u8>, E2eeError> {
        let seq = self.send_seq[index]
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |seq| {
                seq.checked_add(1)
            })
            .map_err(|_| E2eeError::NonceExhausted)?;
        let nonce = build_nonce(self.send_dir, index, seq);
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

    fn open_in_channel(
        &self,
        index: usize,
        aad: &[u8],
        sealed: &[u8],
    ) -> Result<Vec<u8>, E2eeError> {
        let min_len = 8 + aead::CHACHA20_POLY1305.tag_len();
        if sealed.len() < min_len {
            return Err(E2eeError::DecryptFailed);
        }
        let seq = u64::from_be_bytes(
            sealed[0..8]
                .try_into()
                .map_err(|_| E2eeError::DecryptFailed)?,
        );
        let nonce = build_nonce(self.recv_dir, index, seq);
        let mut buf = sealed[8..].to_vec();
        let plain_len = self
            .recv_key
            .open_in_place(nonce, Aad::from(aad), &mut buf)
            .map_err(|_| E2eeError::DecryptFailed)?
            .len();
        // Record sequence only AFTER cryptographic authentication succeeds (prevents DoS window shifting).
        self.replay[index]
            .lock()
            .map_err(|_| E2eeError::DecryptFailed)?
            .check_and_record(seq)?;
        buf.truncate(plain_len);
        Ok(buf)
    }
}

fn build_nonce(dir: [u8; 4], index: usize, seq: u64) -> Nonce {
    let mut raw = [0u8; 12];
    raw[0..4].copy_from_slice(&dir);
    raw[3] += index as u8;
    raw[4..12].copy_from_slice(&seq.to_be_bytes());
    Nonce::assume_unique_for_key(raw)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn channels_keep_independent_sequences_and_replay_windows() {
        let (host, client) = paired_ciphers();
        let aad = b"test";
        let low_rate = [E2eeChannel::Audio, E2eeChannel::Input, E2eeChannel::Control]
            .map(|channel| (channel, host.seal_channel(channel, aad, b"event").unwrap()));
        let video: Vec<_> = (0..2_115)
            .map(|_| {
                host.seal_channel(E2eeChannel::Video, aad, b"frame")
                    .unwrap()
            })
            .collect();

        assert_eq!(
            client
                .open_channel(E2eeChannel::Video, aad, &video[2])
                .unwrap(),
            b"frame"
        );
        assert_eq!(
            client
                .open_channel(E2eeChannel::Video, aad, &video[2_114])
                .unwrap(),
            b"frame"
        );
        assert_eq!(
            client
                .open_channel(E2eeChannel::Video, aad, &video[67])
                .unwrap(),
            b"frame"
        );
        assert_eq!(
            client.open_channel(E2eeChannel::Video, aad, &video[67]),
            Err(E2eeError::ReplayedPacket)
        );
        assert_eq!(
            client.open_channel(E2eeChannel::Video, aad, &video[66]),
            Err(E2eeError::ReplayedPacket)
        );
        for (channel, packet) in low_rate {
            assert_eq!(&packet[..8], &video[0][..8]);
            assert_eq!(
                client.open_channel(E2eeChannel::Video, aad, &packet),
                Err(E2eeError::DecryptFailed)
            );
            assert_eq!(
                client.open_channel(channel, aad, &packet).unwrap(),
                b"event"
            );
        }
    }

    #[test]
    fn legacy_channel_negotiation_keeps_the_existing_wire_format() {
        let (host, client) = paired_ciphers();
        let host = host.with_channel_separation(false);
        let sealed = host
            .seal_channel(E2eeChannel::Video, b"aad", b"frame")
            .unwrap();
        assert_eq!(client.open(b"aad", &sealed).unwrap(), b"frame");
        let sealed = client.seal(b"aad", b"input").unwrap();
        assert_eq!(
            host.open_channel(E2eeChannel::Input, b"aad", &sealed)
                .unwrap(),
            b"input"
        );
    }

    fn paired_ciphers() -> (E2eeSessionCipher, E2eeSessionCipher) {
        let host = E2eeKeyExchange::generate().unwrap();
        let client = E2eeKeyExchange::generate().unwrap();
        let host_public = host.public_key_bytes();
        let client_public = client.public_key_bytes();
        (
            host.complete(E2eeRole::Host, &client_public, "session")
                .unwrap(),
            client
                .complete(E2eeRole::Client, &host_public, "session")
                .unwrap(),
        )
    }

    #[test]
    fn hybrid_offer_can_complete_with_a_classical_peer() {
        let (client, _) = HybridClientExchange::generate().unwrap();
        let host = E2eeKeyExchange::generate().unwrap();
        let host_key = host.public_key_bytes();
        let client_key = parse_x25519_hex(&format!("{} ", client.public_key_hex())).unwrap();
        let host = host
            .complete(E2eeRole::Host, &client_key, "session")
            .unwrap();
        let client = client.complete(&host_key, None, "session").unwrap();
        let frame = host.seal(b"video", b"classical peer").unwrap();
        assert_eq!(client.open(b"video", &frame).unwrap(), b"classical peer");
    }

    #[test]
    fn hybrid_exchange_authenticates_in_both_directions() {
        let (client, ek) = HybridClientExchange::generate().unwrap();
        let host = E2eeKeyExchange::generate().unwrap();
        let host_public = host.public_key_bytes();
        let (host, ct) = host
            .accept_hybrid(&client.public_key_bytes(), &ek, "session")
            .unwrap();
        let client = client.complete(&host_public, Some(&ct), "session").unwrap();
        let sealed = host.seal(b"video", b"frame").unwrap();
        let mut corrupted = sealed.clone();
        corrupted[8] ^= 1;
        assert_eq!(
            client.open(b"video", &corrupted),
            Err(E2eeError::DecryptFailed)
        );
        assert_eq!(client.open(b"video", &sealed).unwrap(), b"frame");
        assert_eq!(
            client.open(b"video", &sealed),
            Err(E2eeError::ReplayedPacket)
        );
        assert_eq!(
            host.open(b"input", &client.seal(b"input", b"event").unwrap())
                .unwrap(),
            b"event"
        );
    }

    #[test]
    fn modifying_mlkem_ciphertext_changes_the_media_key() {
        let (client, ek) = HybridClientExchange::generate().unwrap();
        let host = E2eeKeyExchange::generate().unwrap();
        let host_public = host.public_key_bytes();
        let (host, ct) = host
            .accept_hybrid(&client.public_key_bytes(), &ek, "session")
            .unwrap();
        let mut bytes = hex::decode(ct).unwrap();
        bytes[0] ^= 1;
        let client = client
            .complete(&host_public, Some(&hex::encode(bytes)), "session")
            .unwrap();
        let sealed = host.seal(b"video", b"frame").unwrap();
        assert_eq!(
            client.open(b"video", &sealed),
            Err(E2eeError::DecryptFailed)
        );
    }

    #[test]
    fn e2ee_round_trip_blocks_tampering_and_hides_plaintext_from_relay() {
        let client_kx = E2eeKeyExchange::generate().unwrap();
        let host_kx = E2eeKeyExchange::generate().unwrap();
        let client_pub = client_kx.public_key_bytes();
        let host_pub = host_kx.public_key_bytes();

        let client = client_kx
            .complete(E2eeRole::Client, &host_pub, "sess-42")
            .unwrap();
        let host = host_kx
            .complete(E2eeRole::Host, &client_pub, "sess-42")
            .unwrap();

        let secret_frame = b"NALU-SENSITIVE-DESKTOP-FRAME-CONTENT";
        let sealed = host.seal(b"frame-1", secret_frame).unwrap();
        assert!(!sealed.windows(9).any(|w| w == b"SENSITIVE"));
        assert_eq!(client.open(b"frame-1", &sealed).unwrap(), secret_frame);

        // Replay of an already-accepted packet must be rejected
        assert_eq!(
            client.open(b"frame-1", &sealed),
            Err(E2eeError::ReplayedPacket)
        );

        // Wrong AAD or bit-flip must fail authentication
        assert_eq!(
            client.open(b"frame-2", &sealed),
            Err(E2eeError::DecryptFailed)
        );
        let mut tampered = sealed.clone();
        tampered[10] ^= 0xFF;
        assert_eq!(
            client.open(b"frame-1", &tampered),
            Err(E2eeError::DecryptFailed)
        );

        // Client -> Host direction uses independent key
        let input_pkt = b"KEY-PASSWORD-STROKE";
        let sealed_in = client.seal(b"input", input_pkt).unwrap();
        assert_eq!(host.open(b"input", &sealed_in).unwrap(), input_pkt);
        assert_eq!(
            client.open(b"input", &sealed_in),
            Err(E2eeError::DecryptFailed)
        );
    }
}
