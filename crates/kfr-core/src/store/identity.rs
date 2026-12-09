//! Persistent Ed25519 TLS 1.3 + client-signing identity (single cert per data root, zero fallbacks).

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail, ensure};
use kfr_protocol::extensions::lan_direct::unattended_auth_transcript;
use rcgen::{CertificateParams, DnType, KeyPair, PKCS_ED25519};
use ring::digest;
use ring::signature::{ED25519, Ed25519KeyPair, KeyPair as RingKeyPair, UnparsedPublicKey};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject};
use rustls::server::ParsedCertificate;

pub const CERT_FILENAME: &str = "lan-direct-cert.pem";
pub const KEY_FILENAME: &str = "lan-direct-key.pem";

pub fn encode_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

pub fn decode_hex_fixed<const N: usize>(hex: &str) -> Result<[u8; N]> {
    let trimmed = hex.trim();
    ensure!(
        trimmed.len() == N * 2,
        "expected {} hex chars, got {}",
        N * 2,
        trimmed.len()
    );
    let mut out = [0u8; N];
    for (slot, pair) in out.iter_mut().zip(trimmed.as_bytes().as_chunks::<2>().0) {
        let hi = char::from(pair[0]).to_digit(16).context("invalid hex char")?;
        let lo = char::from(pair[1]).to_digit(16).context("invalid hex char")?;
        *slot = ((hi << 4) | lo) as u8;
    }
    Ok(out)
}

pub fn spki_sha256(cert: &CertificateDer<'_>) -> Result<[u8; 32]> {
    let parsed = ParsedCertificate::try_from(cert)
        .map_err(|e| anyhow!("failed to parse X.509 certificate: {e}"))?;
    let spki = parsed.subject_public_key_info();
    let mut out = [0u8; 32];
    out.copy_from_slice(digest::digest(&digest::SHA256, spki.as_ref()).as_ref());
    Ok(out)
}

pub struct PersistentIdentity {
    pub cert_chain: Vec<CertificateDer<'static>>,
    pub key_der: Vec<u8>,
    pub spki_sha256: [u8; 32],
    pub spki_sha256_hex: String,
    pub ed25519_keypair: Ed25519KeyPair,
    pub ed25519_pub_hex: String,
    pub cert_path: PathBuf,
    pub key_path: PathBuf,
}

impl PersistentIdentity {
    pub fn clone_private_key(&self) -> PrivateKeyDer<'static> {
        PrivateKeyDer::Pkcs8(self.key_der.clone().into())
    }

    pub fn sign_unattended(
        &self,
        host_spki_hex: &str,
        client_device_id: &str,
        timestamp_unix: u64,
        nonce_hex: &str,
    ) -> String {
        let msg = unattended_auth_transcript(
            host_spki_hex,
            client_device_id,
            timestamp_unix,
            nonce_hex,
        );
        encode_hex(self.ed25519_keypair.sign(&msg).as_ref())
    }
}

pub fn verify_ed25519_signature(pub_hex: &str, message: &[u8], sig_hex: &str) -> bool {
    let Ok(pub_bytes) = decode_hex_fixed::<32>(pub_hex) else {
        return false;
    };
    let Ok(sig_bytes) = decode_hex_fixed::<64>(sig_hex) else {
        return false;
    };
    UnparsedPublicKey::new(&ED25519, &pub_bytes)
        .verify(message, &sig_bytes)
        .is_ok()
}

pub fn load_or_generate_identity(identity_dir: &Path) -> Result<PersistentIdentity> {
    let cert_path = identity_dir.join(CERT_FILENAME);
    let key_path = identity_dir.join(KEY_FILENAME);

    let cert_exists = cert_path.exists();
    let key_exists = key_path.exists();
    if cert_exists && key_exists {
        return load_identity_files(&cert_path, &key_path);
    }
    if cert_exists != key_exists {
        bail!(
            "partial TLS identity in {} (expected both {} and {})",
            identity_dir.display(),
            CERT_FILENAME,
            KEY_FILENAME
        );
    }

    fs::create_dir_all(identity_dir)
        .with_context(|| format!("creating identity dir {}", identity_dir.display()))?;

    let key_pair =
        KeyPair::generate_for(&PKCS_ED25519).context("generating Ed25519 identity keypair")?;
    let mut params = CertificateParams::new(vec!["localhost".to_owned()])
        .context("creating TLS certificate parameters")?;
    params
        .distinguished_name
        .push(DnType::CommonName, "KenFutRemote Local Host");
    let cert = params
        .self_signed(&key_pair)
        .context("self-signing TLS certificate")?;

    write_atomic(&cert_path, cert.pem().as_bytes(), false)?;
    write_atomic(&key_path, key_pair.serialize_pem().as_bytes(), true)?;
    load_identity_files(&cert_path, &key_path)
}

fn load_identity_files(cert_path: &Path, key_path: &Path) -> Result<PersistentIdentity> {
    let cert_chain = CertificateDer::pem_file_iter(cert_path)
        .with_context(|| format!("opening certificate {}", cert_path.display()))?
        .collect::<std::result::Result<Vec<_>, _>>()
        .with_context(|| format!("parsing certificate {}", cert_path.display()))?;
    let private_key = PrivateKeyDer::from_pem_file(key_path)
        .with_context(|| format!("reading private key {}", key_path.display()))?;

    let key_der = match private_key {
        PrivateKeyDer::Pkcs8(der) => der.secret_pkcs8_der().to_vec(),
        _ => bail!("expected PKCS#8 Ed25519 private key in {}", key_path.display()),
    };
    let ed25519_keypair = Ed25519KeyPair::from_pkcs8_maybe_unchecked(&key_der)
        .map_err(|_| anyhow!("invalid Ed25519 PKCS#8 key in {}", key_path.display()))?;
    let ed25519_pub_hex = encode_hex(ed25519_keypair.public_key().as_ref());
    let fingerprint = spki_sha256(cert_chain.first().context("certificate chain is empty")?)?;

    Ok(PersistentIdentity {
        cert_chain,
        key_der,
        spki_sha256: fingerprint,
        spki_sha256_hex: encode_hex(&fingerprint),
        ed25519_keypair,
        ed25519_pub_hex,
        cert_path: cert_path.to_path_buf(),
        key_path: key_path.to_path_buf(),
    })
}

pub fn write_atomic(path: &Path, content: &[u8], secret: bool) -> Result<()> {
    let tmp = path.with_extension("tmp");
    let _ = fs::remove_file(&tmp);

    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        let mut opts = fs::OpenOptions::new();
        opts.write(true).create_new(true);
        if secret {
            opts.mode(0o600);
        }
        let mut f = opts
            .open(&tmp)
            .with_context(|| format!("creating {}", tmp.display()))?;
        f.write_all(content)?;
        f.sync_all()?;
    }
    #[cfg(not(unix))]
    {
        let _ = secret;
        let mut f = fs::File::create(&tmp)
            .with_context(|| format!("creating {}", tmp.display()))?;
        f.write_all(content)?;
        f.sync_all()?;
    }

    fs::rename(&tmp, path)
        .with_context(|| format!("persisting {} -> {}", tmp.display(), path.display()))?;
    Ok(())
}
