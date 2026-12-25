use aes_gcm::aead::{Aead, Generate, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce};
use aqt_providers::Tokens;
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

    pub fn seal(&self, tokens: &Tokens) -> String {
        self.encrypt(&serde_json::to_string(tokens).expect("tokens always serialize"))
    }

    /// `None` when they were encrypted with another secret or are damaged.
    pub fn open(&self, stored: &str) -> Option<Tokens> {
        serde_json::from_str(&self.decrypt(stored)?).ok()
    }

    fn encrypt(&self, plaintext: &str) -> String {
        let nonce = Nonce::generate();
        let ciphertext =
            self.0.encrypt(&nonce, plaintext.as_bytes()).expect("a token is far below the size limit");
        format!("{VERSION}:{}:{}", BASE64_STANDARD.encode(nonce), BASE64_STANDARD.encode(ciphertext))
    }

    fn decrypt(&self, stored: &str) -> Option<String> {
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
    fn opens_only_with_the_same_secret() {
        let cipher = TokenCipher::new("secret");
        let tokens = Tokens { access: "a".to_owned(), refresh: "r".to_owned() };
        let sealed = cipher.seal(&tokens);
        assert_ne!(sealed, cipher.seal(&tokens));
        assert!(cipher.open(&sealed) == Some(tokens));
        assert!(TokenCipher::new("other").open(&sealed).is_none());
        assert!(cipher.open("v2:a:b").is_none());
    }
}
