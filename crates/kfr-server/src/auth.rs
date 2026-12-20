use std::sync::{Arc, LazyLock};

use anyhow::{Context, Result};
use argon2::{Argon2, PasswordHash, PasswordHasher, PasswordVerifier, password_hash::SaltString};
use data_encoding::BASE32_NOPAD;
use ring::{
    hmac,
    rand::{SecureRandom, SystemRandom},
};
use sqlx::SqlitePool;
use tokio::{sync::Semaphore, task::spawn_blocking};
use url::Url;

use crate::{identity::random_token, storage::now};

const TOTP_STEP_SECONDS: i64 = 30;
const TOTP_SECRET_BYTES: usize = 20;
pub(crate) const TOTP_ISSUER: &str = "KenFutRemote";
static HASH_SLOTS: LazyLock<Arc<Semaphore>> = LazyLock::new(|| Arc::new(Semaphore::new(4)));

pub async fn hash_password(password: String) -> Result<String> {
    let permit = HASH_SLOTS.clone().acquire_owned().await?;
    spawn_blocking(move || {
        let _permit = permit;
        let salt = SaltString::from_b64(&random_token(16)?.replace('-', "+").replace('_', "/"))?;
        Ok::<_, anyhow::Error>(
            Argon2::default()
                .hash_password(password.as_bytes(), &salt)?
                .to_string(),
        )
    })
    .await?
}

pub async fn verify_password(password: String, hash: String) -> Result<bool> {
    let permit = HASH_SLOTS.clone().acquire_owned().await?;
    spawn_blocking(move || {
        let _permit = permit;
        let parsed = PasswordHash::new(&hash)?;
        Ok::<_, anyhow::Error>(
            Argon2::default()
                .verify_password(password.as_bytes(), &parsed)
                .is_ok(),
        )
    })
    .await?
}

pub(crate) fn generate_totp_secret() -> Result<String> {
    let mut secret = [0u8; TOTP_SECRET_BYTES];
    SystemRandom::new()
        .fill(&mut secret)
        .map_err(|_| anyhow::anyhow!("generating TOTP secret"))?;
    Ok(BASE32_NOPAD.encode(&secret))
}

pub(crate) fn build_otpauth_uri(issuer: &str, account: &str, secret_base32: &str) -> Result<String> {
    let mut uri = Url::parse("otpauth://totp/")?;
    uri.path_segments_mut()
        .map_err(|()| anyhow::anyhow!("building otpauth URI"))?
        .push(&format!("{issuer}:{account}"));
    uri.query_pairs_mut()
        .append_pair("secret", secret_base32)
        .append_pair("issuer", issuer)
        .append_pair("algorithm", "SHA1")
        .append_pair("digits", "6")
        .append_pair("period", &TOTP_STEP_SECONDS.to_string());
    Ok(uri.to_string())
}

pub(crate) fn verify_totp_code(secret_base32: &str, code: &str, time: i64) -> Result<Option<i64>> {
    let secret = BASE32_NOPAD
        .decode(secret_base32.as_bytes())
        .context("invalid stored TOTP secret")?;
    Ok(verify_totp(&secret, code, time))
}

pub async fn totp_step(db: &SqlitePool, user_id: &str, code: Option<&str>) -> Result<Totp> {
    let secret: Option<(String,)> = sqlx::query_as(
        "SELECT secret_base32 FROM user_totp_secrets WHERE user_id = ? AND enabled = 1",
    )
    .bind(user_id)
    .fetch_optional(db)
    .await?;
    let Some((secret,)) = secret else {
        return Ok(Totp::Disabled);
    };
    let Some(code) = code else {
        return Ok(Totp::Required);
    };
    Ok(verify_totp_code(&secret, code, now())?.map_or(Totp::Invalid, Totp::Verified))
}

pub enum Totp {
    Disabled,
    Required,
    Invalid,
    Verified(i64),
}

fn verify_totp(secret: &[u8], code: &str, time: i64) -> Option<i64> {
    if code.len() != 6 || !code.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let key = hmac::Key::new(hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY, secret);
    let step = time / TOTP_STEP_SECONDS;
    [step, step.saturating_sub(1), step.saturating_add(1)]
        .into_iter()
        .find(|step| {
            let tag = hmac::sign(&key, &step.to_be_bytes());
            let bytes = tag.as_ref();
            let offset = usize::from(bytes[19] & 0xf);
            let number = u32::from_be_bytes([
                bytes[offset] & 0x7f,
                bytes[offset + 1],
                bytes[offset + 2],
                bytes[offset + 3],
            ]);
            let expected = format!("{:06}", number % 1_000_000);
            hmac::verify(
                &key,
                expected.as_bytes(),
                hmac::sign(&key, code.as_bytes()).as_ref(),
            )
            .is_ok()
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verifies_rfc6238_and_adjacent_steps() {
        let secret = b"12345678901234567890";
        assert_eq!(verify_totp(secret, "287082", 59), Some(1));
        assert_eq!(verify_totp(secret, "287082", 89), Some(1));
        assert_eq!(verify_totp(secret, "287082", 150), None);
        assert_eq!(verify_totp(secret, "28708", 59), None);
    }
}
