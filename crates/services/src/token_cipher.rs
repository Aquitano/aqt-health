use aes_gcm::aead::{Aead, Generate, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce};
use base64::Engine;
use base64::prelude::BASE64_STANDARD;
use sha2::{Digest, Sha256};

/// Encrypts provider tokens at rest with AES-256-GCM. The stored form is `v1:<nonce>:<ciphertext>`.
pub struct TokenCipher(Aes256Gcm);

const VERSION: &str = "v1";
const NONCE_LEN: usize = 12;

impl TokenCipher {
    pub fn new(secret: &str) -> Self {
        Self(Aes256Gcm::new(&Sha256::digest(secret)))
    }

    pub fn encrypt(&self, plaintext: &str) -> String {
        let nonce = Nonce::generate();
        let ciphertext =
            self.0.encrypt(&nonce, plaintext.as_bytes()).expect("a token is far below the size limit");
        format!("{VERSION}:{}:{}", BASE64_STANDARD.encode(nonce), BASE64_STANDARD.encode(ciphertext))
    }

    /// `None` when the text was encrypted with another secret or is damaged.
    pub fn decrypt(&self, stored: &str) -> Option<String> {
        let (nonce, ciphertext) = stored.strip_prefix(VERSION)?.strip_prefix(':')?.split_once(':')?;
        let nonce: [u8; NONCE_LEN] = BASE64_STANDARD.decode(nonce).ok()?.try_into().ok()?;
        let ciphertext = BASE64_STANDARD.decode(ciphertext).ok()?;
        String::from_utf8(self.0.decrypt(&nonce.into(), ciphertext.as_slice()).ok()?).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decrypts_only_with_the_same_secret() {
        let cipher = TokenCipher::new("secret");
        let stored = cipher.encrypt("token");
        assert_ne!(stored, cipher.encrypt("token"));
        assert_eq!(cipher.decrypt(&stored).as_deref(), Some("token"));
        assert_eq!(TokenCipher::new("other").decrypt(&stored), None);
        assert_eq!(cipher.decrypt("v2:a:b"), None);
    }

    #[test]
    fn decrypts_tokens_stored_by_earlier_versions() {
        let stored = "v1:AAECAwQFBgcICQoL:yLXH7hqwSPWuPxvxeWqAKRofshnMz1BDNKnFGw==";
        assert_eq!(TokenCipher::new("secret").decrypt(stored).as_deref(), Some("access-token"));
    }
}
