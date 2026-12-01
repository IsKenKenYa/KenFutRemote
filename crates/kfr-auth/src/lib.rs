//! Shared Argon2id PHC hashing for account passwords and LAN Direct passcodes.

use argon2::{
    Algorithm, Argon2, Params, PasswordHash, PasswordHasher, PasswordVerifier, Version,
    password_hash::{self, SaltString},
};
use ring::rand::{SystemRandom, generate};
use thiserror::Error;

pub const ARGON2ID_PREFIX: &str = "$argon2id$";

// A well-formed hash with the standard work factor for unknown accounts and
// legacy credentials. Its verification result is always discarded.
const DUMMY_HASH: &str = "$argon2id$v=19$m=19456,t=2,p=1$AAAAAAAAAAAAAAAAAAAAAA$AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";

#[derive(Debug, Error)]
pub enum HashError {
    #[error("secure random generator failed")]
    Random,
    #[error("Argon2id hashing failed: {0}")]
    Argon2(#[from] password_hash::Error),
}

pub fn hash_password(password: &str) -> Result<String, HashError> {
    let random = generate::<[u8; 16]>(&SystemRandom::new()).map_err(|_| HashError::Random)?;
    let salt = SaltString::encode_b64(&random.expose())?;
    // Params::DEFAULT is 19 MiB, two iterations and one lane in Argon2 0.5.
    let argon2 = Argon2::new(Algorithm::Argon2id, Version::V0x13, Params::DEFAULT);
    Ok(argon2
        .hash_password(password.as_bytes(), &salt)?
        .to_string())
}

/// Accept only complete Argon2id PHC credentials within an interactive work budget.
pub fn is_argon2id_hash(encoded: &str) -> bool {
    parse_hash(encoded).is_some()
}

pub fn verify_password(password: &str, encoded: &str) -> bool {
    let (hash, valid_hash) = match parse_hash(encoded) {
        Some(hash) => (hash, true),
        None => (
            PasswordHash::new(DUMMY_HASH).expect("valid dummy hash"),
            false,
        ),
    };
    let verified = Argon2::default()
        .verify_password(password.as_bytes(), &hash)
        .is_ok();
    valid_hash && verified
}

fn parse_hash(encoded: &str) -> Option<PasswordHash<'_>> {
    let hash = PasswordHash::new(encoded).ok()?;
    if hash.algorithm.as_str() != "argon2id" || hash.hash.is_none() {
        return None;
    }
    if let Some(version) = hash.version {
        Version::try_from(version).ok()?;
    }
    let mut salt = [0; 64];
    if hash.salt?.decode_b64(&mut salt).ok()?.len() < 8 {
        return None;
    }
    let params = Params::try_from(&hash).ok()?;
    // Bound verification cost for pre-hashed imports and existing rows.
    (params.m_cost() <= 65_536 && params.t_cost() <= 4 && params.p_cost() <= 4).then_some(hash)
}
