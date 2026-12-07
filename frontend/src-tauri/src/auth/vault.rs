//! At-rest encryption for the device key.
//!
//! The device key is stored in the local DB (`app_meta`) encrypted with
//! AES-256-GCM. The data-encryption key (DEK) is a random 32-byte key in
//! `vault.key` next to the database, readable only by the current user
//! (0600 on macOS/Linux; per-user AppData ACLs on Windows). The device id is
//! bound in as associated data, so a ciphertext copied to another install
//! won't decrypt there.
//!
//! This protects against the DB being copied or read on its own (backups,
//! support uploads, another user account). It cannot stop malware running as
//! the same OS user — nothing stored locally can.

use std::io::Write;
use std::path::{Path, PathBuf};

use aes_gcm::aead::{Aead, KeyInit, OsRng, Payload};
use aes_gcm::{AeadCore, Aes256Gcm, Key, Nonce};
use base64::{engine::general_purpose::STANDARD as B64, Engine as _};

pub const DEK_FILE: &str = "vault.key";
const NONCE_LEN: usize = 12;

pub struct Vault {
    cipher: Aes256Gcm,
}

impl Vault {
    /// Load the DEK from `dir/vault.key`, creating it on first use.
    pub fn open(dir: &Path) -> Result<Vault, String> {
        let path = dir.join(DEK_FILE);
        let bytes = match std::fs::read(&path) {
            Ok(b) if b.len() == 32 => b,
            Ok(_) => return Err(format!("{} is corrupt", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => create_dek(&path)?,
            Err(e) => return Err(format!("Cannot read {}: {e}", path.display())),
        };
        let key = Key::<Aes256Gcm>::from_slice(&bytes);
        Ok(Vault {
            cipher: Aes256Gcm::new(key),
        })
    }

    pub fn encrypt(&self, plaintext: &str, aad: &str) -> Result<String, String> {
        let nonce = Aes256Gcm::generate_nonce(&mut OsRng);
        let ct = self
            .cipher
            .encrypt(
                &nonce,
                Payload {
                    msg: plaintext.as_bytes(),
                    aad: aad.as_bytes(),
                },
            )
            .map_err(|_| "Encryption failed".to_string())?;
        let mut out = nonce.to_vec();
        out.extend_from_slice(&ct);
        Ok(B64.encode(out))
    }

    pub fn decrypt(&self, encoded: &str, aad: &str) -> Result<String, String> {
        let raw = B64
            .decode(encoded)
            .map_err(|_| "Stored key is not valid base64".to_string())?;
        if raw.len() <= NONCE_LEN {
            return Err("Stored key is truncated".into());
        }
        let (nonce, ct) = raw.split_at(NONCE_LEN);
        let pt = self
            .cipher
            .decrypt(
                Nonce::from_slice(nonce),
                Payload {
                    msg: ct,
                    aad: aad.as_bytes(),
                },
            )
            .map_err(|_| "Stored key could not be decrypted".to_string())?;
        String::from_utf8(pt).map_err(|_| "Stored key is not UTF-8".to_string())
    }
}

fn create_dek(path: &PathBuf) -> Result<Vec<u8>, String> {
    let key = Aes256Gcm::generate_key(&mut OsRng).to_vec();
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut f = opts
        .open(path)
        .map_err(|e| format!("Cannot create {}: {e}", path.display()))?;
    f.write_all(&key)
        .and_then(|_| f.sync_all())
        .map_err(|e| format!("Cannot write {}: {e}", path.display()))?;
    Ok(key)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("mario_vault_{tag}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn roundtrip_and_reopen() {
        let d = dir("rt");
        let ct = Vault::open(&d)
            .unwrap()
            .encrypt("mdk_secret", "dev-1")
            .unwrap();
        assert!(!ct.contains("mdk_secret"));
        // A new Vault instance reads the same DEK from disk.
        assert_eq!(
            Vault::open(&d).unwrap().decrypt(&ct, "dev-1").unwrap(),
            "mdk_secret"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(d.join(DEK_FILE))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn wrong_device_or_key_cannot_decrypt() {
        let (a, b) = (dir("a"), dir("b"));
        let ct = Vault::open(&a)
            .unwrap()
            .encrypt("mdk_secret", "dev-1")
            .unwrap();
        assert!(Vault::open(&a).unwrap().decrypt(&ct, "dev-2").is_err());
        assert!(Vault::open(&b).unwrap().decrypt(&ct, "dev-1").is_err());
        let _ = std::fs::remove_dir_all(&a);
        let _ = std::fs::remove_dir_all(&b);
    }
}
