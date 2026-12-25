//! Cryptographic primitives built on `ring` (zero unverified home-grown crypto).

use std::num::NonZeroU32;

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use ring::aead::{Aad, LessSafeKey, Nonce, UnboundKey, AES_256_GCM, NONCE_LEN};
use ring::hkdf;
use ring::pbkdf2::{self, PBKDF2_HMAC_SHA256};
use ring::rand::{SecureRandom, SystemRandom};
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

const PBKDF2_ITERATIONS: u32 = 210_000;
const SALT_LEN: usize = 16;
const HASH_LEN: usize = 32;

pub fn sha256_bytes(input: &[u8]) -> Vec<u8> {
    Sha256::digest(input).to_vec()
}

pub fn random_token() -> Result<String, String> {
    let mut raw = [0u8; 32];
    SystemRandom::new()
        .fill(&mut raw)
        .map_err(|_| "CSPRNG failure".to_string())?;
    Ok(URL_SAFE_NO_PAD.encode(raw))
}

pub fn generate_code_key_b64() -> Result<String, String> {
    random_token()
}

pub struct CodeCipher {
    key: LessSafeKey,
    login_key: LessSafeKey,
}

impl CodeCipher {
    pub fn from_b64(raw: &str) -> Result<Self, String> {
        let bytes = Zeroizing::new(URL_SAFE_NO_PAD.decode(raw.trim()).map_err(|_| {
            "FGO_CODE_KEY must be valid URL-safe base64 (run: fgo-server gen-key)".to_string()
        })?);
        if bytes.len() != 32 {
            return Err("FGO_CODE_KEY must decode to exactly 32 bytes".into());
        }
        let unbound = UnboundKey::new(&AES_256_GCM, &bytes)
            .map_err(|_| "Invalid AES-256-GCM key".to_string())?;
        let salt = hkdf::Salt::new(hkdf::HKDF_SHA256, b"fgo-server");
        let prk = salt.extract(&bytes);
        let okm = prk
            .expand(&[b"order-login-v1"], &AES_256_GCM)
            .map_err(|_| "Login key derivation failed")?;
        Ok(Self {
            login_key: LessSafeKey::new(UnboundKey::from(okm)),
            key: LessSafeKey::new(unbound),
        })
    }

    pub fn seal_login(
        &self,
        id: &str,
        mode: &str,
        input: &impl serde::Serialize,
    ) -> Result<Vec<u8>, ()> {
        let mut nonce = [0u8; NONCE_LEN];
        SystemRandom::new().fill(&mut nonce).map_err(|_| ())?;
        // Bounded printable inputs fit in one allocation, including JSON escaping and tag.
        let mut buf = Zeroizing::new(Vec::with_capacity(1024));
        serde_json::to_writer(&mut *buf, input).map_err(|_| ())?;
        let aad = format!("login:v1:{mode}:{id}");
        self.login_key
            .seal_in_place_append_tag(
                Nonce::assume_unique_for_key(nonce),
                Aad::from(aad.as_bytes()),
                &mut *buf,
            )
            .map_err(|_| ())?;
        buf.extend_from_slice(&nonce);
        Ok(std::mem::take(&mut *buf))
    }

    pub fn open_login(
        &self,
        id: &str,
        mode: &str,
        ciphertext: &[u8],
    ) -> Result<Zeroizing<Vec<u8>>, ()> {
        let (ct, nonce) = ciphertext.split_at(ciphertext.len().checked_sub(NONCE_LEN).ok_or(())?);
        let aad = format!("login:v1:{mode}:{id}");
        let mut buf = Zeroizing::new(ct.to_vec());
        let len = self
            .login_key
            .open_in_place(
                Nonce::try_assume_unique_for_key(nonce).map_err(|_| ())?,
                Aad::from(aad.as_bytes()),
                &mut buf,
            )
            .map_err(|_| ())?
            .len();
        buf.truncate(len);
        Ok(buf)
    }

    /// Encrypt a redemption code bound to `order_id` via AES-256-GCM AAD.
    pub fn encrypt(&self, order_id: &str, plaintext: &str) -> Result<String, String> {
        let mut nonce_bytes = [0u8; NONCE_LEN];
        SystemRandom::new()
            .fill(&mut nonce_bytes)
            .map_err(|_| "CSPRNG failure".to_string())?;
        let nonce = Nonce::assume_unique_for_key(nonce_bytes);
        let mut buf = plaintext.as_bytes().to_vec();
        self.key
            .seal_in_place_append_tag(nonce, Aad::from(order_id.as_bytes()), &mut buf)
            .map_err(|_| "Code encryption failed".to_string())?;
        let mut combined = Vec::with_capacity(NONCE_LEN + buf.len());
        combined.extend_from_slice(&nonce_bytes);
        combined.extend_from_slice(&buf);
        Ok(URL_SAFE_NO_PAD.encode(combined))
    }

    pub fn decrypt(&self, order_id: &str, encoded: &str) -> Result<String, String> {
        let combined = URL_SAFE_NO_PAD
            .decode(encoded)
            .map_err(|_| "Corrupted ciphertext".to_string())?;
        if combined.len() <= NONCE_LEN {
            return Err("Ciphertext too short".into());
        }
        let (nonce_bytes, ct) = combined.split_at(NONCE_LEN);
        let nonce = Nonce::try_assume_unique_for_key(nonce_bytes)
            .map_err(|_| "Invalid nonce".to_string())?;
        let mut buf = ct.to_vec();
        let plain = self
            .key
            .open_in_place(nonce, Aad::from(order_id.as_bytes()), &mut buf)
            .map_err(|_| "Code decryption failed".to_string())?;
        String::from_utf8(plain.to_vec()).map_err(|_| "Invalid UTF-8 plaintext".into())
    }
}

fn derive_password_hash(password: &str) -> Result<String, String> {
    let mut salt = [0u8; SALT_LEN];
    SystemRandom::new()
        .fill(&mut salt)
        .map_err(|_| "CSPRNG failure".to_string())?;
    let mut derived = [0u8; HASH_LEN];
    let iters = NonZeroU32::new(PBKDF2_ITERATIONS).unwrap();
    pbkdf2::derive(
        PBKDF2_HMAC_SHA256,
        iters,
        &salt,
        password.as_bytes(),
        &mut derived,
    );
    Ok(format!(
        "pbkdf2-sha256${PBKDF2_ITERATIONS}${}${}",
        URL_SAFE_NO_PAD.encode(salt),
        URL_SAFE_NO_PAD.encode(derived)
    ))
}

pub fn hash_password(password: &str) -> Result<String, String> {
    if password.len() < 8 {
        return Err("Admin password must be at least 8 characters".into());
    }
    derive_password_hash(password)
}

/// Strictly for seeding the loopback-only initial `admin` / `admin` account (`must_change_password = true`).
pub fn hash_bootstrap_password(password: &str) -> Result<String, String> {
    derive_password_hash(password)
}

pub fn verify_password(password: &str, stored: &str) -> bool {
    let mut parts = stored.split('$');
    if parts.next() != Some("pbkdf2-sha256") {
        return false;
    }
    let Some(iters) = parts
        .next()
        .and_then(|s| s.parse::<u32>().ok())
        .and_then(NonZeroU32::new)
    else {
        return false;
    };
    let (Some(salt_b64), Some(hash_b64), None) = (parts.next(), parts.next(), parts.next()) else {
        return false;
    };
    let (Ok(salt), Ok(expected)) = (
        URL_SAFE_NO_PAD.decode(salt_b64),
        URL_SAFE_NO_PAD.decode(hash_b64),
    ) else {
        return false;
    };
    pbkdf2::verify(
        PBKDF2_HMAC_SHA256,
        iters,
        &salt,
        password.as_bytes(),
        &expected,
    )
    .is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn password_hash_roundtrips_and_rejects_wrong_password() {
        let hash = hash_password("correct-horse-battery").unwrap();
        assert!(hash.starts_with("pbkdf2-sha256$"));
        assert!(!hash.contains("correct-horse"));
        assert!(verify_password("correct-horse-battery", &hash));
        assert!(!verify_password("wrong-password", &hash));
        assert!(hash_password("short").is_err());
    }

    #[test]
    fn login_binding_survives_restart_and_rejects_swaps() {
        let key = generate_code_key_b64().unwrap();
        let cipher = CodeCipher::from_b64(&key).unwrap();
        let mut enc = cipher
            .seal_login("one", "password", &"test-secret")
            .unwrap();
        let restarted = CodeCipher::from_b64(&key).unwrap();
        assert_eq!(
            &**restarted.open_login("one", "password", &enc).unwrap(),
            br#""test-secret""#
        );
        assert!(cipher.open_login("two", "password", &enc).is_err());
        assert!(cipher.open_login("one", "sms", &enc).is_err());
        assert!(cipher.open_login("one", "password", &[]).is_err());
        let code = cipher
            .encrypt("login:v1:password:one", "test-secret")
            .unwrap();
        let mut bytes = URL_SAFE_NO_PAD.decode(code).unwrap();
        bytes.rotate_left(NONCE_LEN);
        assert!(cipher.open_login("one", "password", &bytes).is_err());
        enc[0] ^= 1;
        assert!(cipher.open_login("one", "password", &enc).is_err());
    }

    #[test]
    fn code_cipher_binds_order_id_aad() {
        let key = generate_code_key_b64().unwrap();
        let cipher = CodeCipher::from_b64(&key).unwrap();
        let enc = cipher.encrypt("order-1", "secret-code-uuid").unwrap();
        assert!(!enc.contains("secret-code"));
        assert_eq!(cipher.decrypt("order-1", &enc).unwrap(), "secret-code-uuid");
        // Swapping ciphertext onto a different order row must fail authentication.
        assert!(cipher.decrypt("order-2", &enc).is_err());
    }
}
