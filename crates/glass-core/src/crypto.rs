//! Cryptographic primitives: XChaCha20-Poly1305 credentials, scrypt passwords, and Ed25519 verification.

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use chacha20poly1305::{
    Key, XChaCha20Poly1305, XNonce,
    aead::{Aead, KeyInit},
};
use ed25519_dalek::{Signature, VerifyingKey};
use ml_dsa::{
    MlDsa65, Signature as MlDsaSignature, VerifyingKey as MlDsaVerifyingKey,
    pkcs8::DecodePublicKey, signature::Verifier as MlDsaVerifier,
};
use rand::{RngCore, rngs::OsRng};
use scrypt::{Params as ScryptParams, scrypt};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use thiserror::Error;

const CREDENTIAL_V2_PREFIX: &str = "v2:";
const XNONCE_LEN: usize = 24;
const SCRYPT_LOG_N: u8 = 14; // N = 16384, matches glass/auth.py
const SCRYPT_R: u32 = 8;
const SCRYPT_P: u32 = 1;
const SCRYPT_DK_LEN: usize = 32;

/// Errors raised by cryptographic operations.
#[derive(Debug, Error)]
pub enum CryptoError {
    /// AEAD encryption failed.
    #[error("credential encryption failed")]
    Encrypt,
    /// Credential ciphertext prefix, encoding, or authentication tag is invalid.
    #[error("invalid credential ciphertext")]
    InvalidCiphertext,
    /// Password does not satisfy length policy (`6..=128` characters).
    #[error("{0}")]
    PasswordPolicy(&'static str),
    /// Scrypt key derivation parameter error.
    #[error("scrypt parameter error: {0}")]
    Scrypt(String),
    /// Hex decoding failed.
    #[error("invalid hex encoding: {0}")]
    Hex(#[from] hex::FromHexError),
    /// Release bundle SHA-256 digest did not match expected value.
    #[error("release bundle SHA-256 mismatch (expected {expected}, got {actual})")]
    DigestMismatch {
        /// Expected hex SHA-256 digest.
        expected: String,
        /// Actual hex SHA-256 digest of downloaded bytes.
        actual: String,
    },
    /// Ed25519 public key or signature is invalid or did not verify.
    #[error("Ed25519 signature verification failed")]
    InvalidSignature,
    /// ML-DSA-65 public key or signature is invalid or did not verify.
    #[error("ML-DSA-65 signature verification failed")]
    InvalidMlDsaSignature,
}

/// Authenticated cipher for platform credentials stored in `catalog.db`.
#[derive(Clone)]
pub struct CredentialCipher {
    key: [u8; 32],
}

impl std::fmt::Debug for CredentialCipher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CredentialCipher")
            .field("key", &"<redacted>")
            .finish()
    }
}

impl CredentialCipher {
    /// Creates a cipher directly from a 32-byte symmetric key.
    #[must_use]
    pub const fn from_key_bytes(key: [u8; 32]) -> Self {
        Self { key }
    }

    /// Derives a 32-byte key from an arbitrary passphrase/secret string via SHA-256.
    #[must_use]
    pub fn from_passphrase(passphrase: &str) -> Self {
        let digest = Sha256::digest(passphrase.as_bytes());
        let mut key = [0u8; 32];
        key.copy_from_slice(&digest);
        Self { key }
    }

    /// Encrypts plaintext bytes into `"v2:<base64url(nonce24 || ciphertext)>"`.
    ///
    /// # Errors
    ///
    /// Returns [`CryptoError::Encrypt`] if AEAD sealing fails.
    pub fn encrypt(&self, plaintext: &[u8]) -> Result<String, CryptoError> {
        let mut nonce_bytes = [0u8; XNONCE_LEN];
        OsRng.fill_bytes(&mut nonce_bytes);

        let cipher = XChaCha20Poly1305::new(Key::from_slice(&self.key));
        let ciphertext = cipher
            .encrypt(XNonce::from_slice(&nonce_bytes), plaintext)
            .map_err(|_| CryptoError::Encrypt)?;

        let mut raw = Vec::with_capacity(XNONCE_LEN + ciphertext.len());
        raw.extend_from_slice(&nonce_bytes);
        raw.extend_from_slice(&ciphertext);

        Ok(format!(
            "{CREDENTIAL_V2_PREFIX}{}",
            URL_SAFE_NO_PAD.encode(&raw)
        ))
    }

    /// Decrypts a `"v2:..."` token produced by [`CredentialCipher::encrypt`].
    ///
    /// # Errors
    ///
    /// Returns [`CryptoError::InvalidCiphertext`] if the prefix, base64 encoding,
    /// nonce length, or Poly1305 authentication tag is invalid.
    pub fn decrypt(&self, token: &str) -> Result<Vec<u8>, CryptoError> {
        let encoded = token
            .trim()
            .strip_prefix(CREDENTIAL_V2_PREFIX)
            .ok_or(CryptoError::InvalidCiphertext)?;
        let raw = URL_SAFE_NO_PAD
            .decode(encoded)
            .map_err(|_| CryptoError::InvalidCiphertext)?;
        if raw.len() <= XNONCE_LEN {
            return Err(CryptoError::InvalidCiphertext);
        }

        let (nonce_bytes, ciphertext) = raw.split_at(XNONCE_LEN);
        let cipher = XChaCha20Poly1305::new(Key::from_slice(&self.key));
        cipher
            .decrypt(XNonce::from_slice(nonce_bytes), ciphertext)
            .map_err(|_| CryptoError::InvalidCiphertext)
    }
}

/// Hashes a password with `scrypt$16384$8$1$<salt_hex>$<dk_hex>`.
///
/// # Errors
///
/// Returns [`CryptoError::PasswordPolicy`] if the password is shorter than 6 or longer than 128 characters.
pub fn hash_password(password: &str) -> Result<String, CryptoError> {
    let char_len = password.chars().count();
    if char_len < 6 {
        return Err(CryptoError::PasswordPolicy("密码长度至少需要 6 位"));
    }
    if char_len > 128 {
        return Err(CryptoError::PasswordPolicy("密码长度不能超过 128 位"));
    }

    let mut salt = [0u8; 16];
    OsRng.fill_bytes(&mut salt);

    let params = ScryptParams::new(SCRYPT_LOG_N, SCRYPT_R, SCRYPT_P, SCRYPT_DK_LEN)
        .map_err(|e| CryptoError::Scrypt(e.to_string()))?;
    let mut dk = [0u8; SCRYPT_DK_LEN];
    scrypt(password.as_bytes(), &salt, &params, &mut dk)
        .map_err(|e| CryptoError::Scrypt(e.to_string()))?;

    let n = 1u32 << SCRYPT_LOG_N;
    Ok(format!(
        "scrypt${n}${SCRYPT_R}${SCRYPT_P}${}${}",
        hex::encode(salt),
        hex::encode(dk)
    ))
}

/// Verifies a password in constant time against a `scrypt$N$r$p$salt_hex$dk_hex` hash.
#[must_use]
pub fn verify_password(password: &str, stored: &str) -> bool {
    if password.is_empty() || stored.is_empty() {
        return false;
    }
    let mut parts = stored.split('$');
    let (Some("scrypt"), Some(n_s), Some(r_s), Some(p_s), Some(salt_hex), Some(dk_hex), None) = (
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
    ) else {
        return false;
    };

    let (Ok(n), Ok(r), Ok(p)) = (n_s.parse::<u32>(), r_s.parse::<u32>(), p_s.parse::<u32>()) else {
        return false;
    };
    if n < 2 || !n.is_power_of_two() || r == 0 || p == 0 {
        return false;
    }
    let Ok(log_n) = u8::try_from(n.trailing_zeros()) else {
        return false;
    };
    let (Ok(salt), Ok(expected)) = (hex::decode(salt_hex), hex::decode(dk_hex)) else {
        return false;
    };
    if expected.is_empty() || expected.len() > 256 {
        return false;
    }

    let Ok(params) = ScryptParams::new(log_n, r, p, expected.len()) else {
        return false;
    };
    let mut derived = vec![0u8; expected.len()];
    if scrypt(password.as_bytes(), &salt, &params, &mut derived).is_err() {
        return false;
    }
    bool::from(derived.ct_eq(&expected))
}

/// Computes lowercase hex SHA-256 of arbitrary bytes.
#[must_use]
pub fn sha256_hex(data: &[u8]) -> String {
    hex::encode(Sha256::digest(data))
}

/// Hashes a raw HttpOnly session token into its SHA-256 hex digest for `user_sessions`.
#[must_use]
pub fn hash_session_token(raw_token: &str) -> String {
    sha256_hex(raw_token.as_bytes())
}

/// Verifies a raw 64-byte Ed25519 signature with a 32-byte public key.
#[must_use]
pub fn verify_ed25519(public_key: &[u8; 32], signature: &[u8; 64], message: &[u8]) -> bool {
    let Ok(key) = VerifyingKey::from_bytes(public_key) else {
        return false;
    };
    let sig = Signature::from_bytes(signature);
    key.verify_strict(message, &sig).is_ok()
}

/// Verifies a hex-encoded ML-DSA-65 (FIPS 204) signature over `message`.
///
/// `public_key_hex` is the hex-encoded SubjectPublicKeyInfo DER produced by
/// `openssl pkey -pubout -outform DER`, matching the release signing tooling.
/// `signature_hex` is the pure ML-DSA signature over the raw message bytes.
#[must_use]
pub fn verify_ml_dsa_65(public_key_hex: &str, signature_hex: &str, message: &[u8]) -> bool {
    let Ok(public_key) = hex::decode(public_key_hex.trim()) else {
        return false;
    };
    let Ok(signature) = hex::decode(signature_hex.trim()) else {
        return false;
    };
    let Ok(key) = MlDsaVerifyingKey::<MlDsa65>::from_public_key_der(&public_key) else {
        return false;
    };
    let Ok(signature) = MlDsaSignature::<MlDsa65>::try_from(signature.as_slice()) else {
        return false;
    };
    key.verify(message, &signature).is_ok()
}

/// Verifies both the SHA-256 digest and Ed25519 signature of a release bundle payload.
///
/// # Errors
///
/// Returns [`CryptoError`] on malformed hex, digest mismatch, or invalid Ed25519 signature.
pub fn verify_release_bundle(
    public_key_hex: &str,
    signature_hex: &str,
    expected_sha256_hex: &str,
    payload: &[u8],
) -> Result<(), CryptoError> {
    let actual_sha = sha256_hex(payload);
    let expected_norm = expected_sha256_hex.trim().to_ascii_lowercase();
    if actual_sha != expected_norm {
        return Err(CryptoError::DigestMismatch {
            expected: expected_norm,
            actual: actual_sha,
        });
    }

    let pk_bytes = hex::decode(public_key_hex.trim())?;
    let sig_bytes = hex::decode(signature_hex.trim())?;
    let pk: [u8; 32] = pk_bytes
        .try_into()
        .map_err(|_| CryptoError::InvalidSignature)?;
    let sig: [u8; 64] = sig_bytes
        .try_into()
        .map_err(|_| CryptoError::InvalidSignature)?;

    if !verify_ed25519(&pk, &sig, payload) {
        return Err(CryptoError::InvalidSignature);
    }
    Ok(())
}

/// Verifies the SHA-256 digest and **both** the Ed25519 and ML-DSA-65 signatures
/// of a release bundle payload.
///
/// This is the post-quantum-capable variant used once `update.ml_dsa_public_key_hex`
/// is configured. Both signatures must cover the same raw payload bytes.
///
/// # Errors
///
/// Returns [`CryptoError`] on malformed hex, digest mismatch, or either signature
/// failing verification.
pub fn verify_release_bundle_hybrid(
    ed25519_public_key_hex: &str,
    ml_dsa_public_key_hex: &str,
    ed25519_signature_hex: &str,
    ml_dsa_signature_hex: &str,
    expected_sha256_hex: &str,
    payload: &[u8],
) -> Result<(), CryptoError> {
    verify_release_bundle(
        ed25519_public_key_hex,
        ed25519_signature_hex,
        expected_sha256_hex,
        payload,
    )?;
    if !verify_ml_dsa_65(ml_dsa_public_key_hex, ml_dsa_signature_hex, payload) {
        return Err(CryptoError::InvalidMlDsaSignature);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use ed25519_dalek::{Signer, SigningKey};

    use super::*;

    #[test]
    fn xchacha20_round_trip_and_tamper_detection() {
        let cipher = CredentialCipher::from_passphrase("test-master-secret");
        let plaintext = br#"{"cookie":"sid=abc","refresh_token":"rt_123"}"#;
        let token = cipher.encrypt(plaintext).expect("encrypt");
        assert!(token.starts_with("v2:"));

        let decrypted = cipher.decrypt(&token).expect("decrypt");
        assert_eq!(decrypted, plaintext);

        let wrong_cipher = CredentialCipher::from_passphrase("wrong-secret");
        assert!(matches!(
            wrong_cipher.decrypt(&token),
            Err(CryptoError::InvalidCiphertext)
        ));

        let mut tampered = token.into_bytes();
        let last = tampered.len() - 1;
        tampered[last] = if tampered[last] == b'A' { b'B' } else { b'A' };
        let tampered_str = String::from_utf8(tampered).expect("utf8");
        assert!(matches!(
            cipher.decrypt(&tampered_str),
            Err(CryptoError::InvalidCiphertext)
        ));
    }

    #[test]
    fn scrypt_hash_and_verify_roundtrip() {
        assert!(matches!(
            hash_password("12345"),
            Err(CryptoError::PasswordPolicy(_))
        ));
        assert!(matches!(
            hash_password(&"a".repeat(129)),
            Err(CryptoError::PasswordPolicy(_))
        ));

        let hashed = hash_password("correct-horse-battery").expect("hash");
        assert!(hashed.starts_with("scrypt$16384$8$1$"));
        assert!(verify_password("correct-horse-battery", &hashed));
        assert!(!verify_password("wrong-password", &hashed));

        // Known scrypt hash for `glass123` with a fixed salt (n=16384, r=8, p=1, dklen=32)
        let py_salt = [0x01u8; 16];
        let params = ScryptParams::new(14, 8, 1, 32).expect("params");
        let mut py_dk = [0u8; 32];
        scrypt(b"glass123", &py_salt, &params, &mut py_dk).expect("scrypt");
        let py_stored = format!(
            "scrypt$16384$8$1${}${}",
            hex::encode(py_salt),
            hex::encode(py_dk)
        );
        assert!(verify_password("glass123", &py_stored));
        assert!(!verify_password("glass124", &py_stored));
    }

    #[test]
    fn ed25519_and_release_bundle_verification() {
        let signing = SigningKey::from_bytes(&[0x42u8; 32]);
        let verifying = signing.verifying_key();
        let payload = b"glass-host-binary-payload";
        let sig = signing.sign(payload);

        let pk_hex = hex::encode(verifying.to_bytes());
        let sig_hex = hex::encode(sig.to_bytes());
        let sha_hex = sha256_hex(payload);

        verify_release_bundle(&pk_hex, &sig_hex, &sha_hex, payload).expect("valid bundle");
        assert!(matches!(
            verify_release_bundle(&pk_hex, &sig_hex, &sha256_hex(b"other"), payload),
            Err(CryptoError::DigestMismatch { .. })
        ));
        assert!(matches!(
            verify_release_bundle(&pk_hex, &sig_hex, &sha256_hex(b"tampered"), b"tampered"),
            Err(CryptoError::InvalidSignature)
        ));
    }

    #[test]
    fn ml_dsa_and_hybrid_release_bundle_verification() {
        use ml_dsa::{Generate, Keypair, MlDsa65, Signer, pkcs8::EncodePublicKey};

        let ed_signing = SigningKey::from_bytes(&[0x24u8; 32]);
        let ml_signing = ml_dsa::SigningKey::<MlDsa65>::generate();
        let payload = b"glass-host-binary-payload";
        let ed_sig_hex = hex::encode(ed_signing.sign(payload).to_bytes());
        let ml_sig_hex = hex::encode(ml_signing.sign(payload).encode());
        let ed_pk_hex = hex::encode(ed_signing.verifying_key().to_bytes());
        let ml_pk_hex = hex::encode(
            ml_signing
                .verifying_key()
                .to_public_key_der()
                .expect("ml-dsa public key der")
                .as_bytes(),
        );
        let sha_hex = sha256_hex(payload);

        verify_release_bundle_hybrid(
            &ed_pk_hex,
            &ml_pk_hex,
            &ed_sig_hex,
            &ml_sig_hex,
            &sha_hex,
            payload,
        )
        .expect("valid hybrid bundle");

        // Ed25519 valid + ML-DSA signed over other bytes must be rejected.
        let other_ml_sig = hex::encode(ml_signing.sign(b"other").encode());
        assert!(matches!(
            verify_release_bundle_hybrid(
                &ed_pk_hex,
                &ml_pk_hex,
                &ed_sig_hex,
                &other_ml_sig,
                &sha_hex,
                payload
            ),
            Err(CryptoError::InvalidMlDsaSignature)
        ));

        // Legacy Ed25519-only bundle still verifies through the old entry point.
        verify_release_bundle(&ed_pk_hex, &ed_sig_hex, &sha_hex, payload).expect("legacy bundle");
    }

    #[test]
    fn openssl_ml_dsa_65_signature_verifies() {
        let vector: serde_json::Value =
            serde_json::from_str(include_str!("../tests/data/ml_dsa_65_openssl_vector.json"))
                .expect("vector json");
        let message = vector["message"].as_str().expect("message");
        let public_key = vector["public_key_hex"].as_str().expect("public key");
        let signature = vector["signature_hex"].as_str().expect("signature");

        assert!(verify_ml_dsa_65(public_key, signature, message.as_bytes()));
        assert!(!verify_ml_dsa_65(
            public_key,
            signature,
            b"tampered payload"
        ));
    }
}
