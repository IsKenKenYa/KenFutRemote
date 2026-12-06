// SPDX-License-Identifier: AGPL-3.0-only
// Lightweight RFC 6238 TOTP (HMAC-SHA1, 30s step, 6 digits) using workspace `ring`.

use ring::{
    hmac,
    rand::{SecureRandom, SystemRandom},
};

const TOTP_STEP_SECS: u64 = 30;
const BASE32_ALPHABET: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";

/// 生成 160-bit（20 字节）随机 TOTP 密钥并编码为标准 Base32 字符串（无填充）。
pub fn generate_secret_base32() -> anyhow::Result<String> {
    let mut raw = [0u8; 20];
    SystemRandom::new()
        .fill(&mut raw)
        .map_err(|_| anyhow::anyhow!("CSPRNG failed while generating TOTP secret"))?;
    Ok(encode_base32(&raw))
}

/// 生成标准 `otpauth://totp/...` URI，可直接导入常见验证器应用。
pub fn build_otpauth_uri(issuer: &str, account: &str, secret_base32: &str) -> String {
    format!(
        "otpauth://totp/{issuer}:{account}?secret={secret_base32}&issuer={issuer}&algorithm=SHA1&digits=6&period=30"
    )
}

/// 校验 6 位 RFC 6238 动态码，允许 ±1 个 30 秒时间步（±30s 时钟偏移）。
pub fn verify_totp_code(secret_base32: &str, code: &str, now_unix: i64) -> bool {
    let code = code.trim();
    if code.len() != 6 || !code.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    let Some(secret) = decode_base32(secret_base32) else {
        return false;
    };
    if secret.len() < 10 {
        return false;
    }
    let counter = (now_unix.max(0) as u64) / TOTP_STEP_SECS;
    let supplied = code.as_bytes();
    for offset in [-1i64, 0, 1] {
        let step = if offset < 0 {
            counter.saturating_sub(offset.unsigned_abs())
        } else {
            counter.saturating_add(offset as u64)
        };
        let expected = format!("{:06}", hotp_sha1(&secret, step));
        if constant_time_eq_6(supplied, expected.as_bytes()) {
            return true;
        }
    }
    false
}

/// 计算指定时间步的 6 位 TOTP 码（供测试与内部核对使用）。
pub fn compute_totp_code(secret_base32: &str, now_unix: i64) -> Option<String> {
    let secret = decode_base32(secret_base32)?;
    let counter = (now_unix.max(0) as u64) / TOTP_STEP_SECS;
    Some(format!("{:06}", hotp_sha1(&secret, counter)))
}

fn hotp_sha1(secret: &[u8], counter: u64) -> u32 {
    let key = hmac::Key::new(hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY, secret);
    let tag = hmac::sign(&key, &counter.to_be_bytes());
    let digest = tag.as_ref();
    let offset = (digest[19] & 0x0f) as usize;
    let binary = ((u32::from(digest[offset]) & 0x7f) << 24)
        | (u32::from(digest[offset + 1]) << 16)
        | (u32::from(digest[offset + 2]) << 8)
        | u32::from(digest[offset + 3]);
    binary % 1_000_000
}

fn constant_time_eq_6(a: &[u8], b: &[u8]) -> bool {
    if a.len() != 6 || b.len() != 6 {
        return false;
    }
    let mut diff = 0u8;
    for i in 0..6 {
        diff |= a[i] ^ b[i];
    }
    diff == 0
}

pub fn encode_base32(data: &[u8]) -> String {
    let mut out = String::with_capacity((data.len() * 8).div_ceil(5));
    let mut buffer: u32 = 0;
    let mut bits_left: u32 = 0;
    for &byte in data {
        buffer = (buffer << 8) | u32::from(byte);
        bits_left += 8;
        while bits_left >= 5 {
            bits_left -= 5;
            let idx = ((buffer >> bits_left) & 0x1f) as usize;
            out.push(BASE32_ALPHABET[idx] as char);
        }
    }
    if bits_left > 0 {
        let idx = ((buffer << (5 - bits_left)) & 0x1f) as usize;
        out.push(BASE32_ALPHABET[idx] as char);
    }
    out
}

pub fn decode_base32(input: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(input.len() * 5 / 8);
    let mut buffer: u32 = 0;
    let mut bits_left: u32 = 0;
    for ch in input.bytes() {
        if ch == b'=' || ch.is_ascii_whitespace() || ch == b'-' {
            continue;
        }
        let val = match ch.to_ascii_uppercase() {
            b'A'..=b'Z' => ch.to_ascii_uppercase() - b'A',
            b'2'..=b'7' => ch - b'2' + 26,
            _ => return None,
        };
        buffer = (buffer << 5) | u32::from(val);
        bits_left += 5;
        if bits_left >= 8 {
            bits_left -= 8;
            out.push((buffer >> bits_left) as u8);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc6238_sha1_vector_and_window_verification() {
        // RFC 6238 test secret: "12345678901234567890" -> Base32 "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ"
        let secret = encode_base32(b"12345678901234567890");
        assert_eq!(secret, "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ");
        // At t = 59s, RFC 6238 8-digit SHA1 value is 94287082 -> 6-digit is 287082
        let code = compute_totp_code(&secret, 59).expect("totp code");
        assert_eq!(code, "287082");
        assert!(verify_totp_code(&secret, "287082", 59));
        // Adjacent ±30s window is accepted
        assert!(verify_totp_code(&secret, "287082", 89));
        // Outside ±1 step is rejected
        assert!(!verify_totp_code(&secret, "287082", 150));
        assert!(!verify_totp_code(&secret, "000000", 59));
        assert!(!verify_totp_code(&secret, "12345", 59));
    }

    #[test]
    fn generated_secret_round_trips_and_builds_uri() {
        let secret = generate_secret_base32().expect("secret");
        let uri = build_otpauth_uri("KenFutRemote", "alice", &secret);
        assert!(uri.starts_with("otpauth://totp/KenFutRemote:alice?secret="));
        let code = compute_totp_code(&secret, 1_700_000_000).expect("code");
        assert!(verify_totp_code(&secret, &code, 1_700_000_000));
    }
}
