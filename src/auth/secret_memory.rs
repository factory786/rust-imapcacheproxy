//! In-memory encryption for runtime credential material.
//!
//! Each credential entry is sealed with a process-local random key. The key is
//! never written to disk or exposed through a public API. This protects the
//! credential map from incidental disclosure; it is not a boundary against an
//! attacker who can read the whole process memory, because the key is present
//! there too.

use rand::RngCore;
use ring::aead::{Aad, LessSafeKey, Nonce, UnboundKey, AES_256_GCM, NONCE_LEN};
use zeroize::{Zeroize, Zeroizing};

use crate::error::{Error, Result};

#[derive(Clone)]
pub(crate) struct SealedSecret {
    nonce: [u8; NONCE_LEN],
    ciphertext: Zeroizing<Vec<u8>>,
}

pub(crate) struct SecretCipher {
    key: Zeroizing<[u8; 32]>,
}

impl SecretCipher {
    pub fn new() -> Self {
        let mut key = Zeroizing::new([0u8; 32]);
        rand::rngs::OsRng.fill_bytes(key.as_mut());
        Self { key }
    }

    pub fn seal(&self, plaintext: &[u8]) -> Result<SealedSecret> {
        let mut nonce = [0u8; NONCE_LEN];
        rand::rngs::OsRng.fill_bytes(&mut nonce);
        let key = self.key()?;
        let mut ciphertext = plaintext.to_vec();
        if key
            .seal_in_place_append_tag(
                Nonce::assume_unique_for_key(nonce),
                Aad::empty(),
                &mut ciphertext,
            )
            .is_err()
        {
            ciphertext.zeroize();
            return Err(Error::Storage(
                "could not encrypt in-memory credential".to_string(),
            ));
        }
        Ok(SealedSecret {
            nonce,
            ciphertext: Zeroizing::new(ciphertext),
        })
    }

    pub fn open(&self, sealed: &SealedSecret) -> Result<Zeroizing<Vec<u8>>> {
        let key = self.key()?;
        let mut plaintext = sealed.ciphertext.to_vec();
        let len = match key.open_in_place(
            Nonce::assume_unique_for_key(sealed.nonce),
            Aad::empty(),
            &mut plaintext,
        ) {
            Ok(opened) => opened.len(),
            Err(_) => {
                plaintext.zeroize();
                return Err(Error::Storage(
                    "could not decrypt in-memory credential".to_string(),
                ));
            }
        };
        plaintext.truncate(len);
        Ok(Zeroizing::new(plaintext))
    }

    fn key(&self) -> Result<LessSafeKey> {
        UnboundKey::new(&AES_256_GCM, self.key.as_ref())
            .map(LessSafeKey::new)
            .map_err(|_| {
                Error::Storage("could not initialize in-memory credential key".to_string())
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sealed_values_round_trip_without_exposing_plaintext() {
        let cipher = SecretCipher::new();
        let sealed = cipher.seal(b"correct horse battery staple").unwrap();
        assert!(!sealed
            .ciphertext
            .windows(b"correct horse".len())
            .any(|window| window == b"correct horse"));
        let opened = cipher.open(&sealed).unwrap();
        assert_eq!(opened.as_slice(), b"correct horse battery staple");
    }

    #[test]
    fn a_different_process_key_cannot_open_the_value() {
        let sealed = SecretCipher::new().seal(b"secret").unwrap();
        let error = SecretCipher::new().open(&sealed).unwrap_err();
        assert!(error.to_string().contains("decrypt"));
    }
}
