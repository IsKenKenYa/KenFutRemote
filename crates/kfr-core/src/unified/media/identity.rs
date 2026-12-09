use std::{
    collections::HashMap,
    sync::{Arc, Mutex, OnceLock},
    time::{Duration, Instant},
};

use anyhow::{Result, anyhow, ensure};
use kfr_protocol::extensions::media::{MediaAccept, MediaHello};

use crate::store::{PersistentIdentity, encode_hex, verify_ed25519_signature};

const MEDIA_IDENTITY_TTL: Duration = Duration::from_secs(120);
const MAX_MEDIA_IDENTITIES: usize = 128;
// 旧客户端会去掉末尾空格解析公钥，身份签名仍覆盖原始字符串。
pub(super) const HYBRID_MARKER: char = ' ';
// 公钥后缀参与现有身份签名，旧端仍能去掉空白解析公钥。
pub(super) const CHANNELS_MARKER: char = '\t';

pub(super) fn supports_separated_channels(exchange: &str) -> bool {
    exchange.trim_end_matches(HYBRID_MARKER).ends_with(CHANNELS_MARKER)
}

type IdentityMap = HashMap<String, (Instant, MediaIdentity)>;
static IDENTITIES: OnceLock<Mutex<IdentityMap>> = OnceLock::new();

pub(crate) struct MediaIdentity {
    pub local: Arc<PersistentIdentity>,
    pub host_pub_hex: Option<String>,
    pub host_spki: [u8; 32],
}

pub(crate) fn record_media_identity(session_id: String, identity: MediaIdentity) -> Result<()> {
    let mut map = IDENTITIES
        .get_or_init(Default::default)
        .lock()
        .map_err(|_| anyhow!("media identity map poisoned"))?;
    let now = Instant::now();
    map.retain(|_, (expires, _)| *expires > now);
    ensure!(!map.contains_key(&session_id), "duplicate media session identity");
    if map.len() >= MAX_MEDIA_IDENTITIES
        && let Some(oldest) = map.iter()
            .min_by_key(|(_, (expires, _))| *expires)
            .map(|(sid, _)| sid.clone())
    {
        map.remove(&oldest);
    }
    map.insert(session_id, (now + MEDIA_IDENTITY_TTL, identity));
    Ok(())
}

pub(super) fn take_media_identity(session_id: &str) -> Option<MediaIdentity> {
    let mut map = IDENTITIES.get_or_init(Default::default).lock().ok()?;
    let now = Instant::now();
    map.retain(|_, (expires, _)| *expires > now);
    map.remove(session_id).map(|(_, identity)| identity)
}

fn transcript(session_id: &str, identity_pub: &str, exchange_pub: &str) -> Vec<u8> {
    format!("kfr-media-identity-v1\n{session_id}\n{identity_pub}\n{exchange_pub}").into_bytes()
}

pub(super) fn sign_media_identity(
    identity: &PersistentIdentity,
    session_id: &str,
    exchange_pub: &str,
    kem: Option<&str>,
) -> (Option<String>, Option<String>, Option<String>) {
    let msg = transcript(session_id, &identity.ed25519_pub_hex, exchange_pub);
    let kem_sig = kem.map(|kem| {
        let msg = hybrid_transcript(session_id, &identity.ed25519_pub_hex, exchange_pub, kem);
        encode_hex(identity.ed25519_keypair.sign(&msg).as_ref())
    });
    (
        Some(identity.ed25519_pub_hex.clone()),
        Some(encode_hex(identity.ed25519_keypair.sign(&msg).as_ref())),
        kem_sig,
    )
}

fn hybrid_transcript(session_id: &str, public: &str, exchange: &str, kem: &str) -> Vec<u8> {
    format!("kfr-media-mlkem768-v1\n{session_id}\n{public}\n{exchange}\n{kem}").into_bytes()
}

fn verify_identity(
    expected: Option<&str>,
    session_id: &str,
    pub_hex: Option<&str>,
    sig: Option<&str>,
    keys: (Option<&str>, Option<&str>, Option<&str>),
    required: bool,
) -> bool {
    let (exchange, kem, kem_sig) = keys;
    if exchange.is_some_and(|key| key.ends_with(HYBRID_MARKER)) != kem.is_some() {
        return false;
    }
    match (pub_hex, sig, exchange) {
        (None, None, _) => !required && kem_sig.is_none(),
        (Some(pub_hex), Some(sig), Some(exchange)) => {
            if expected != Some(pub_hex)
                || !verify_ed25519_signature(pub_hex, &transcript(session_id, pub_hex, exchange), sig)
            {
                return false;
            }
            match (kem, kem_sig) {
                (None, None) => true,
                (Some(kem), Some(sig)) => verify_ed25519_signature(
                    pub_hex, &hybrid_transcript(session_id, pub_hex, exchange, kem), sig,
                ),
                _ => false,
            }
        }
        _ => false,
    }
}

pub(super) fn verify_hello_identity(hello: &MediaHello, expected: Option<&str>, relay: bool) -> bool {
    verify_identity(
        expected, &hello.session_id,
        hello.identity_pub_hex.as_deref(), hello.identity_sig_hex.as_deref(),
        (hello.e2ee_x25519_pub_hex.as_deref(), hello.e2ee_mlkem768_ek_hex.as_deref(),
            hello.e2ee_mlkem768_sig_hex.as_deref()), relay,
    )
}

pub(super) fn verify_accept_identity(
    accept: &MediaAccept,
    session_id: &str,
    expected: Option<&str>,
    relay: bool,
) -> bool {
    verify_identity(
        expected, session_id,
        accept.identity_pub_hex.as_deref(), accept.identity_sig_hex.as_deref(),
        (accept.e2ee_x25519_pub_hex.as_deref(), accept.e2ee_mlkem768_ct_hex.as_deref(),
            accept.e2ee_mlkem768_sig_hex.as_deref()), relay,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::e2ee::E2eeKeyExchange;
    use kfr_protocol::extensions::media::{HostMediaCapabilities, MediaRejectReason};

    #[test]
    fn media_identity_requires_valid_signature_and_bound_exchange() {
        let (dir, store) = crate::unified::tests::tmp_store("media-identity");
        let identity = store.identity();
        let exchange = E2eeKeyExchange::generate().unwrap().public_key_hex();
        let (pub_hex, sig_hex, _) = sign_media_identity(&identity, "session", &exchange, None);
        let expected_transcript = format!("kfr-media-identity-v1\nsession\n{}\n{}", identity.ed25519_pub_hex, exchange);
        assert!(verify_ed25519_signature(&identity.ed25519_pub_hex, expected_transcript.as_bytes(), sig_hex.as_deref().unwrap()));
        let mut hello: MediaHello = serde_json::from_value(serde_json::json!({
            "session_id": "session", "supported_codecs": ["h264"], "allow_chroma_444": false,
            "allow_hdr10": false, "preferred_width": 0, "preferred_height": 0, "preferred_fps": 60,
            "static_fps": 5, "bitrate_kbps": 8000, "audio_opus_48k_stereo": false,
            "e2ee_x25519_pub_hex": exchange, "identity_pub_hex": pub_hex, "identity_sig_hex": sig_hex,
        })).unwrap();
        let expected = Some(identity.ed25519_pub_hex.as_str());
        assert!(verify_hello_identity(&hello, expected, true));
        assert!(!verify_hello_identity(&hello, None, true));
        hello.e2ee_x25519_pub_hex = Some(E2eeKeyExchange::generate().unwrap().public_key_hex());
        assert!(!verify_hello_identity(&hello, expected, true));
        hello.identity_sig_hex = None;
        assert!(!verify_hello_identity(&hello, expected, true));
        hello.identity_pub_hex = None;
        assert!(!verify_hello_identity(&hello, expected, true));
        assert!(verify_hello_identity(&hello, expected, false));

        let mut accept = MediaAccept::reject(MediaRejectReason::InvalidAuth, &HostMediaCapabilities::from_mask(1, 60, 5), 1280, 720);
        accept.accepted = true;
        accept.reason = None;
        let (pub_hex, sig_hex, _) = sign_media_identity(&identity, "session", &exchange, None);
        accept.e2ee_x25519_pub_hex = Some(exchange);
        accept.identity_pub_hex = pub_hex;
        accept.identity_sig_hex = sig_hex;
        assert!(verify_accept_identity(&accept, "session", expected, true));
        assert!(!verify_accept_identity(&accept, "session", None, true));
        accept.identity_sig_hex = Some("00".repeat(64));
        assert!(!verify_accept_identity(&accept, "session", expected, true));

        let hybrid = format!("{}{CHANNELS_MARKER}{HYBRID_MARKER}", accept.e2ee_x25519_pub_hex.as_deref().unwrap());
        let ciphertext = "12".repeat(1088);
        let (_, signature, kem_sig) = sign_media_identity(&identity, "session", &hybrid, Some(&ciphertext));
        accept.e2ee_x25519_pub_hex = Some(hybrid);
        accept.identity_sig_hex = signature;
        accept.e2ee_mlkem768_sig_hex = kem_sig;
        accept.e2ee_mlkem768_ct_hex = Some(ciphertext);
        assert!(verify_accept_identity(&accept, "session", expected, true));
        let public = accept.e2ee_x25519_pub_hex.as_mut().unwrap();
        assert!(supports_separated_channels(public));
        let unsigned_mode = public.replace(CHANNELS_MARKER, "");
        let signed_mode = std::mem::replace(public, unsigned_mode);
        assert!(!verify_accept_identity(&accept, "session", expected, true));
        accept.e2ee_x25519_pub_hex = Some(signed_mode);
        accept.e2ee_mlkem768_ct_hex = Some("34".repeat(1088));
        assert!(!verify_accept_identity(&accept, "session", expected, true));
        accept.e2ee_mlkem768_ct_hex = None;
        accept.e2ee_mlkem768_sig_hex = None;
        assert!(!verify_accept_identity(&accept, "session", expected, true));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
