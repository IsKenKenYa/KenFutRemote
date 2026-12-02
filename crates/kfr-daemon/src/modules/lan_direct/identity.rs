//! Zero-friction persistent self-signed Ed25519 TLS 1.3 identity for LAN Direct (:52888).
//! Never touches OS root certificate stores; clients pin the SPKI SHA-256 fingerprint via TOFU.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use rcgen::{CertificateParams, DnType, KeyPair, PKCS_ED25519};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject};

use super::pin_store::encode_hex;
use super::{SpkiFingerprint, spki_sha256};

const CERT_FILENAME: &str = "lan-direct-cert.pem";
const KEY_FILENAME: &str = "lan-direct-key.pem";

pub struct PersistentTlsIdentity {
    pub cert_chain: Vec<CertificateDer<'static>>,
    pub private_key: PrivateKeyDer<'static>,
    pub fingerprint: SpkiFingerprint,
    pub cert_path: PathBuf,
    pub key_path: PathBuf,
}

impl PersistentTlsIdentity {
    pub fn fingerprint_hex(&self) -> String {
        encode_hex(&self.fingerprint)
    }
}

pub fn default_identity_dir() -> PathBuf {
    #[cfg(windows)]
    {
        if let Ok(local) = std::env::var("LOCALAPPDATA")
            && !local.trim().is_empty()
        {
            return PathBuf::from(local).join("KenFutRemote").join("identity");
        }
    }
    #[cfg(target_os = "macos")]
    {
        if let Ok(home) = std::env::var("HOME")
            && !home.trim().is_empty()
        {
            return PathBuf::from(home)
                .join("Library")
                .join("Application Support")
                .join("KenFutRemote")
                .join("identity");
        }
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        if let Ok(xdg) = std::env::var("XDG_DATA_HOME")
            && !xdg.trim().is_empty()
        {
            return PathBuf::from(xdg)
                .join("kenfutremote")
                .join("identity");
        }
        if let Ok(home) = std::env::var("HOME")
            && !home.trim().is_empty()
        {
            return PathBuf::from(home)
                .join(".local")
                .join("share")
                .join("kenfutremote")
                .join("identity");
        }
    }
    std::env::temp_dir().join("KenFutRemote").join("identity")
}

/// Loads an existing persisted TLS identity from `dir`, or generates and persists a new
/// Ed25519 self-signed certificate atomically if neither file exists.
pub fn load_or_generate_identity(dir: &Path) -> Result<PersistentTlsIdentity> {
    let cert_path = dir.join(CERT_FILENAME);
    let key_path = dir.join(KEY_FILENAME);

    let cert_exists = cert_path.exists();
    let key_exists = key_path.exists();

    if cert_exists && key_exists {
        return load_identity_files(&cert_path, &key_path);
    }

    if cert_exists != key_exists {
        anyhow::bail!(
            "partial LAN Direct TLS identity in {} (expected both {} and {})",
            dir.display(),
            CERT_FILENAME,
            KEY_FILENAME
        );
    }

    fs::create_dir_all(dir)
        .with_context(|| format!("creating LAN Direct identity directory {}", dir.display()))?;

    let key_pair = KeyPair::generate_for(&PKCS_ED25519)
        .context("generating Ed25519 key pair for LAN Direct TLS identity")?;
    let mut params = CertificateParams::new(vec!["localhost".to_owned()])
        .context("creating LAN Direct certificate parameters")?;
    params
        .distinguished_name
        .push(DnType::CommonName, "KenFutRemote Local Host");
    let cert = params
        .self_signed(&key_pair)
        .context("self-signing LAN Direct TLS certificate")?;

    let cert_pem = cert.pem();
    let key_pem = key_pair.serialize_pem();

    write_atomic(&cert_path, cert_pem.as_bytes(), false)?;
    write_atomic(&key_path, key_pem.as_bytes(), true)?;

    load_identity_files(&cert_path, &key_path)
}

pub fn load_identity_files(cert_path: &Path, key_path: &Path) -> Result<PersistentTlsIdentity> {
    let cert_chain = CertificateDer::pem_file_iter(cert_path)
        .with_context(|| format!("opening LAN Direct certificate {}", cert_path.display()))?
        .collect::<std::result::Result<Vec<_>, _>>()
        .with_context(|| format!("reading LAN Direct certificate {}", cert_path.display()))?;
    let private_key = PrivateKeyDer::from_pem_file(key_path)
        .with_context(|| format!("reading LAN Direct private key {}", key_path.display()))?;
    let fingerprint = spki_sha256(
        cert_chain
            .first()
            .context("LAN Direct certificate chain is empty")?,
    )?;
    Ok(PersistentTlsIdentity {
        cert_chain,
        private_key,
        fingerprint,
        cert_path: cert_path.to_path_buf(),
        key_path: key_path.to_path_buf(),
    })
}

fn write_atomic(path: &Path, content: &[u8], secret: bool) -> Result<()> {
    use std::io::Write;
    let tmp = path.with_extension("pem.tmp");
    let _ = fs::remove_file(&tmp);

    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        let mut opts = fs::OpenOptions::new();
        opts.write(true).create_new(true);
        if secret {
            // Create private key temp file with 0600 BEFORE writing any secret bytes (zero umask race).
            opts.mode(0o600);
        }
        let mut f = opts
            .open(&tmp)
            .with_context(|| format!("creating {}", tmp.display()))?;
        f.write_all(content)
            .with_context(|| format!("writing {}", tmp.display()))?;
        f.sync_all()?;
    }
    #[cfg(not(unix))]
    {
        let _ = secret;
        let mut f = fs::File::create(&tmp)
            .with_context(|| format!("creating {}", tmp.display()))?;
        f.write_all(content)
            .with_context(|| format!("writing {}", tmp.display()))?;
        f.sync_all()?;
    }

    fs::rename(&tmp, path)
        .with_context(|| format!("persisting {} -> {}", tmp.display(), path.display()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generates_and_reloads_stable_spki_fingerprint() {
        let dir = std::env::temp_dir().join(format!(
            "kfr-identity-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let first = load_or_generate_identity(&dir).unwrap();
        let second = load_or_generate_identity(&dir).unwrap();
        assert_eq!(first.fingerprint, second.fingerprint);
        assert_eq!(first.fingerprint_hex().len(), 64);
        let _ = fs::remove_dir_all(&dir);
    }
}
