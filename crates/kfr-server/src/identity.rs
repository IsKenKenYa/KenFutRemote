use std::{
    fs,
    io::{self, Write},
    path::Path,
};

use anyhow::{Context, Result, ensure};
use base64::{
    Engine,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
};
use prost::Message;
use ring::{
    digest, hmac,
    rand::{SecureRandom, SystemRandom},
};
use sodiumoxide::crypto::sign;
use tempfile::NamedTempFile;

use crate::wire::IdPk;

pub struct Identity {
    secret: sign::SecretKey,
    pub public_key: String,
}

impl Identity {
    pub fn load(dir: &Path) -> Result<Self> {
        sodiumoxide::init().map_err(|()| anyhow::anyhow!("initializing libsodium"))?;
        let secret_path = dir.join("id_ed25519");
        let public_path = dir.join("id_ed25519.pub");
        let value = match fs::read_to_string(&secret_path) {
            Ok(value) => value,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                ensure!(
                    !public_path.try_exists()?,
                    "id_ed25519 is missing; restore the server private key"
                );
                let (_, secret) = sign::gen_keypair();
                publish_once(&secret_path, STANDARD.encode(secret.as_ref()).as_bytes())?;
                fs::read_to_string(&secret_path)?
            }
            Err(error) => return Err(error).context("reading id_ed25519"),
        };
        let decoded = STANDARD
            .decode(value.trim())
            .context("decoding id_ed25519")?;
        let secret =
            sign::SecretKey::from_slice(&decoded).context("invalid id_ed25519 key length")?;
        let public_key = STANDARD.encode(secret.public_key().as_ref());
        publish_once(&public_path, public_key.as_bytes())?;
        ensure!(
            fs::read_to_string(public_path)?.trim() == public_key,
            "id_ed25519.pub does not match id_ed25519"
        );
        Ok(Self { secret, public_key })
    }

    pub fn signed_message(&self, message: &[u8]) -> Vec<u8> {
        sign::sign(message, &self.secret)
    }

    pub fn sign_detached(&self, message: &[u8]) -> String {
        STANDARD.encode(sign::sign_detached(message, &self.secret).to_bytes())
    }

    pub(crate) fn mesh_digest(&self, user_id: &str) -> hmac::Tag {
        let key = hmac::Key::new(hmac::HMAC_SHA256, self.secret.as_ref());
        let mut context = hmac::Context::with_key(&key);
        context.update(b"kfr/easytier/v1\0");
        context.update(user_id.as_bytes());
        context.sign()
    }

    pub fn signed_id_pk(&self, id: String, pk: Vec<u8>) -> Vec<u8> {
        self.signed_message(&IdPk { id, pk }.encode_to_vec())
    }
}

pub fn random_token(bytes: usize) -> Result<String> {
    let mut random = vec![0; bytes];
    SystemRandom::new()
        .fill(&mut random)
        .map_err(|_| anyhow::anyhow!("generating random bytes"))?;
    Ok(URL_SAFE_NO_PAD.encode(random))
}

pub fn token_hash(token: &str) -> Vec<u8> {
    digest::digest(&digest::SHA256, token.as_bytes())
        .as_ref()
        .to_vec()
}

pub fn publish_once(path: &Path, bytes: &[u8]) -> Result<()> {
    if path.try_exists()? {
        return Ok(());
    }
    let file = staged_file(path, bytes)?;
    match file.persist_noclobber(path) {
        Ok(_) => sync_parent(path),
        Err(error) if error.error.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        Err(error) => Err(error.error).with_context(|| format!("publishing {}", path.display())),
    }
}

pub fn replace_private_file(path: &Path, bytes: &[u8]) -> Result<()> {
    staged_file(path, bytes)?
        .persist(path)
        .map_err(|error| error.error)?;
    sync_parent(path)
}

fn staged_file(path: &Path, bytes: &[u8]) -> Result<NamedTempFile> {
    let parent = path.parent().context("missing file parent")?;
    // NamedTempFile 在 Unix 上以 0600 创建，同目录发布避免跨文件系统移动。
    let mut file = NamedTempFile::new_in(parent)?;
    file.write_all(bytes)?;
    file.as_file().sync_all()?;
    Ok(file)
}

fn sync_parent(path: &Path) -> Result<()> {
    #[cfg(unix)]
    fs::File::open(path.parent().context("missing file parent")?)?.sync_all()?;
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}
