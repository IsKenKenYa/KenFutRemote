//! Account password hashing and PHC verification.

pub(crate) use kfr_auth::{ARGON2ID_PREFIX, is_argon2id_hash};
pub use kfr_auth::{HashError, hash_password, verify_password};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passwords_use_random_salts_and_verify_exact_bytes() {
        let hash = hash_password("password 🔒").unwrap();
        assert!(hash.starts_with("$argon2id$v=19$m=19456,t=2,p=1$"));
        assert_ne!(hash, hash_password("password 🔒").unwrap());
        assert!(verify_password("password 🔒", &hash));
        assert!(!verify_password("password", &hash));
        assert!(!verify_password("password", "password"));
        assert!(!is_argon2id_hash("$argon2id$invalid"));
        assert!(!is_argon2id_hash(&hash.replace("m=19456", "m=999999")));
    }
}
