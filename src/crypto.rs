//! Local encryption at rest using `AES-256-GCM` with a random 256-bit master key
//! protected by Windows DPAPI (`CryptProtectData` / `CryptUnprotectData`), bound to
//! the current Windows user account.

use std::fs;
use std::path::Path;

use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes256Gcm, Key, Nonce};

const TEXT_PREFIX: &str = "enc:v1:";
const MAGIC_BYTES: &[u8; 4] = b"KLV1";
const NONCE_LEN: usize = 12;

#[derive(Clone)]
pub struct Vault {
    cipher: Aes256Gcm,
}

impl Vault {
    /// Load the DPAPI-protected 256-bit master key, or create a new one on first run.
    pub fn load_or_create(key_path: &Path) -> Result<Self, String> {
        let raw_key = if key_path.exists() {
            let protected = fs::read(key_path)
                .map_err(|e| format!("Failed to read vault key file: {e}"))?;
            dpapi_unprotect(&protected)?
        } else {
            let mut key = [0u8; 32];
            getrandom::getrandom(&mut key)
                .map_err(|e| format!("Failed to generate random vault key: {e}"))?;
            let protected = dpapi_protect(&key)?;
            fs::write(key_path, protected)
                .map_err(|e| format!("Failed to write vault key file: {e}"))?;
            key.to_vec()
        };

        if raw_key.len() != 32 {
            return Err("Invalid vault key length (expected 32 bytes)".to_string());
        }
        let key = Key::<Aes256Gcm>::from_slice(&raw_key);
        Ok(Self {
            cipher: Aes256Gcm::new(key),
        })
    }

    pub fn encrypt_bytes(&self, plaintext: &[u8]) -> Result<Vec<u8>, String> {
        let mut nonce_bytes = [0u8; NONCE_LEN];
        getrandom::getrandom(&mut nonce_bytes)
            .map_err(|e| format!("Failed to generate nonce: {e}"))?;
        let nonce = Nonce::from_slice(&nonce_bytes);
        let ct = self
            .cipher
            .encrypt(nonce, plaintext)
            .map_err(|_| "AES-256-GCM encryption failed".to_string())?;
        let mut out = Vec::with_capacity(MAGIC_BYTES.len() + NONCE_LEN + ct.len());
        out.extend_from_slice(MAGIC_BYTES);
        out.extend_from_slice(&nonce_bytes);
        out.extend_from_slice(&ct);
        Ok(out)
    }

    /// Decrypts `KLV1`-prefixed blobs; transparently returns legacy plaintext PNG bytes if unencrypted.
    pub fn decrypt_bytes(&self, data: &[u8]) -> Result<Vec<u8>, String> {
        if data.len() < MAGIC_BYTES.len() + NONCE_LEN || &data[..4] != MAGIC_BYTES {
            // Backward compatibility with unencrypted beta screenshots
            return Ok(data.to_vec());
        }
        let nonce = Nonce::from_slice(&data[4..4 + NONCE_LEN]);
        let ct = &data[4 + NONCE_LEN..];
        self.cipher
            .decrypt(nonce, ct)
            .map_err(|_| "AES-256-GCM decryption failed".to_string())
    }

    pub fn encrypt_text(&self, text: &str) -> Result<String, String> {
        let mut nonce_bytes = [0u8; NONCE_LEN];
        getrandom::getrandom(&mut nonce_bytes)
            .map_err(|e| format!("Failed to generate nonce: {e}"))?;
        let nonce = Nonce::from_slice(&nonce_bytes);
        let ct = self
            .cipher
            .encrypt(nonce, text.as_bytes())
            .map_err(|_| "AES-256-GCM text encryption failed".to_string())?;
        let mut payload = Vec::with_capacity(NONCE_LEN + ct.len());
        payload.extend_from_slice(&nonce_bytes);
        payload.extend_from_slice(&ct);
        Ok(format!("{TEXT_PREFIX}{}", hex::encode(payload)))
    }

    /// Decrypts `enc:v1:...` text; transparently returns legacy plaintext rows from beta DBs.
    pub fn decrypt_text(&self, stored: &str) -> String {
        let Some(hex_body) = stored.strip_prefix(TEXT_PREFIX) else {
            return stored.to_string();
        };
        let Ok(payload) = hex::decode(hex_body) else {
            return String::new();
        };
        if payload.len() < NONCE_LEN {
            return String::new();
        }
        let nonce = Nonce::from_slice(&payload[..NONCE_LEN]);
        let ct = &payload[NONCE_LEN..];
        self.cipher
            .decrypt(nonce, ct)
            .ok()
            .and_then(|b| String::from_utf8(b).ok())
            .unwrap_or_default()
    }
}

#[cfg(windows)]
fn dpapi_protect(data: &[u8]) -> Result<Vec<u8>, String> {
    use windows::Win32::Foundation::LocalFree;
    use windows::Win32::Foundation::HLOCAL;
    use windows::Win32::Security::Cryptography::{
        CryptProtectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    };

    unsafe {
        let input = CRYPT_INTEGER_BLOB {
            cbData: data.len() as u32,
            pbData: data.as_ptr() as *mut u8,
        };
        let mut output = CRYPT_INTEGER_BLOB::default();
        CryptProtectData(
            &input,
            windows::core::w!("Klipvoy Vault Key"),
            None,
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        )
        .map_err(|e| format!("DPAPI CryptProtectData failed: {e}"))?;

        let slice = std::slice::from_raw_parts(output.pbData, output.cbData as usize);
        let result = slice.to_vec();
        let _ = LocalFree(HLOCAL(output.pbData as *mut _));
        Ok(result)
    }
}

#[cfg(windows)]
fn dpapi_unprotect(data: &[u8]) -> Result<Vec<u8>, String> {
    use windows::Win32::Foundation::LocalFree;
    use windows::Win32::Foundation::HLOCAL;
    use windows::Win32::Security::Cryptography::{
        CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    };

    unsafe {
        let input = CRYPT_INTEGER_BLOB {
            cbData: data.len() as u32,
            pbData: data.as_ptr() as *mut u8,
        };
        let mut output = CRYPT_INTEGER_BLOB::default();
        CryptUnprotectData(
            &input,
            None,
            None,
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        )
        .map_err(|e| format!("DPAPI CryptUnprotectData failed: {e}"))?;

        let slice = std::slice::from_raw_parts(output.pbData, output.cbData as usize);
        let result = slice.to_vec();
        let _ = LocalFree(HLOCAL(output.pbData as *mut _));
        Ok(result)
    }
}

#[cfg(not(windows))]
fn dpapi_protect(data: &[u8]) -> Result<Vec<u8>, String> {
    Ok(data.to_vec())
}

#[cfg(not(windows))]
fn dpapi_unprotect(data: &[u8]) -> Result<Vec<u8>, String> {
    Ok(data.to_vec())
}
