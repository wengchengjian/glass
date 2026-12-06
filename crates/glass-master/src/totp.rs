//! RFC 6238 TOTP (SHA1, 30-second steps) for administrator two-factor auth.

use hmac::{Hmac, Mac};
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use rand::RngCore;
use sha1::Sha1;
use subtle::ConstantTimeEq;

type HmacSha1 = Hmac<Sha1>;

/// Number of digits produced by the dashboard TOTP codes.
pub const DIGITS: u32 = 6;
/// TOTP time-step length in seconds.
pub const STEP_SECONDS: u64 = 30;

const BASE32_ALPHABET: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";

/// Encodes bytes as RFC 4648 base32 without padding (authenticator secret format).
#[must_use]
pub fn base32_encode(data: &[u8]) -> String {
    let mut out = String::new();
    let mut buffer: u32 = 0;
    let mut bits: u32 = 0;
    for &byte in data {
        buffer = (buffer << 8) | u32::from(byte);
        bits += 8;
        while bits >= 5 {
            let index = ((buffer >> (bits - 5)) & 0x1f) as usize;
            out.push(BASE32_ALPHABET[index] as char);
            bits -= 5;
        }
    }
    if bits > 0 {
        let index = ((buffer << (5 - bits)) & 0x1f) as usize;
        out.push(BASE32_ALPHABET[index] as char);
    }
    out
}

/// Decodes RFC 4648 base32 (padding optional); returns `None` on invalid input.
#[must_use]
pub fn base32_decode(input: &str) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let mut buffer: u32 = 0;
    let mut bits: u32 = 0;
    for ch in input.trim().chars() {
        if ch == '=' {
            continue;
        }
        let upper = ch.to_ascii_uppercase();
        let value = BASE32_ALPHABET.iter().position(|&c| c as char == upper)? as u32;
        buffer = (buffer << 5) | value;
        bits += 5;
        if bits >= 8 {
            out.push(((buffer >> (bits - 8)) & 0xff) as u8);
            bits -= 8;
        }
    }
    Some(out)
}

/// Number of one-time recovery codes issued when TOTP is enabled.
pub const RECOVERY_CODE_COUNT: usize = 10;

/// Generates one-time recovery codes (8 base32 characters each).
#[must_use]
pub fn generate_recovery_codes() -> Vec<String> {
    (0..RECOVERY_CODE_COUNT)
        .map(|_| {
            let mut bytes = [0u8; 5];
            rand::rngs::OsRng.fill_bytes(&mut bytes);
            base32_encode(&bytes)
        })
        .collect()
}

/// Normalizes a recovery code (uppercase, strips separators) for hashing.
#[must_use]
pub fn normalize_recovery_code(raw: &str) -> String {
    raw.chars()
        .filter(char::is_ascii_alphanumeric)
        .collect::<String>()
        .to_ascii_uppercase()
}

/// Generates a 160-bit random base32 secret.
#[must_use]
pub fn generate_secret() -> String {
    let mut bytes = [0u8; 20];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    base32_encode(&bytes)
}

/// Returns the TOTP time-step containing `unix_seconds`.
#[must_use]
pub const fn step_at(unix_seconds: u64) -> u64 {
    unix_seconds / STEP_SECONDS
}

/// Returns the current TOTP time-step.
#[must_use]
pub fn current_step() -> u64 {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    step_at(now)
}

fn code_from_bytes(secret: &[u8], step: u64, digits: u32) -> String {
    let mut mac = HmacSha1::new_from_slice(secret).expect("HMAC accepts any key length");
    mac.update(&step.to_be_bytes());
    let digest = mac.finalize().into_bytes();
    let offset = usize::from(digest[digest.len() - 1] & 0x0f);
    let binary = (u32::from(digest[offset]) & 0x7f) << 24
        | u32::from(digest[offset + 1]) << 16
        | u32::from(digest[offset + 2]) << 8
        | u32::from(digest[offset + 3]);
    let modulus = 10u32.pow(digits);
    format!("{:0width$}", binary % modulus, width = digits as usize)
}

/// Computes the TOTP code for `step`; `None` when the base32 secret is invalid.
#[must_use]
pub fn code_at(secret_b32: &str, step: u64, digits: u32) -> Option<String> {
    let secret = base32_decode(secret_b32)?;
    Some(code_from_bytes(&secret, step, digits))
}

/// Verifies `code` against the current step with ±1 step skew.
///
/// Returns the matched time-step. Steps at or below `last_step` are rejected so a
/// captured code cannot be replayed inside the skew window.
#[must_use]
pub fn verify(secret_b32: &str, code: &str, last_step: Option<i64>, now_step: u64) -> Option<i64> {
    let code = code.trim();
    if code.len() != DIGITS as usize || !code.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let first = now_step.saturating_sub(1);
    for step in first..=now_step.saturating_add(1) {
        let expected = code_at(secret_b32, step, DIGITS)?;
        let matches: bool = expected.as_bytes().ct_eq(code.as_bytes()).into();
        let fresh = last_step.is_none_or(|last| (step as i64) > last);
        if matches && fresh {
            return Some(step as i64);
        }
    }
    None
}

/// Builds an `otpauth://` provisioning URI for authenticator apps.
#[must_use]
pub fn otpauth_url(issuer: &str, account: &str, secret_b32: &str) -> String {
    let raw_label = format!("{issuer}:{account}");
    let label = utf8_percent_encode(&raw_label, NON_ALPHANUMERIC);
    let issuer_enc = utf8_percent_encode(issuer, NON_ALPHANUMERIC);
    format!(
        "otpauth://totp/{label}?secret={secret_b32}&issuer={issuer_enc}&algorithm=SHA1&digits={DIGITS}&period={STEP_SECONDS}"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc6238_sha1_vectors() {
        // RFC 6238 Appendix B vectors use the ASCII secret "12345678901234567890".
        let secret = base32_encode(b"12345678901234567890");
        let vectors = [
            (59u64, "94287082"),
            (1111111109, "07081804"),
            (1111111111, "14050471"),
            (1234567890, "89005924"),
            (2000000000, "69279037"),
            (20000000000, "65353130"),
        ];
        for (unix_time, expected) in vectors {
            assert_eq!(
                code_at(&secret, step_at(unix_time), 8).as_deref(),
                Some(expected),
                "T={unix_time}"
            );
        }
    }

    #[test]
    fn base32_roundtrip() {
        let raw = b"\x00\x01\x02hello world\xff";
        assert_eq!(
            base32_decode(&base32_encode(raw)).as_deref(),
            Some(&raw[..])
        );
        assert!(base32_decode("not base32!").is_none());
    }

    #[test]
    fn verify_rejects_replay_and_accepts_skew() {
        let secret = generate_secret();
        let now = 1_000_000u64;
        let code_now = code_at(&secret, now, DIGITS).expect("code");
        let step = verify(&secret, &code_now, None, now).expect("fresh code accepted");
        assert_eq!(step, now as i64);
        assert!(
            verify(&secret, &code_now, Some(step), now).is_none(),
            "the same code must not be accepted twice"
        );

        let previous = code_at(&secret, now - 1, DIGITS).expect("code");
        assert!(
            verify(&secret, &previous, None, now).is_some(),
            "one step of clock skew is tolerated"
        );
        let two_steps_back = code_at(&secret, now - 2, DIGITS).expect("code");
        assert!(
            verify(&secret, &two_steps_back, None, now).is_none(),
            "two steps back is outside the window"
        );
    }

    #[test]
    fn provisioning_uri_is_well_formed() {
        let uri = otpauth_url("Glass", "admin", "JBSWY3DPEHPK3PXP");
        assert!(uri.starts_with("otpauth://totp/Glass%3Aadmin?secret=JBSWY3DPEHPK3PXP"));
        assert!(uri.contains("digits=6"));
        assert!(uri.contains("period=30"));
    }
}
