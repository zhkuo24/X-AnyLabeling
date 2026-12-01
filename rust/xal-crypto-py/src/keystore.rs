use std::fs;
use std::path::{Path, PathBuf};

use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use rand::rngs::OsRng;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

use xal_crypto_core::atomic_fs::atomic_write_bytes;
use xal_crypto_core::{decode_b64, encode_b64, CryptoError, CryptoResult};

#[cfg(any(windows, target_os = "macos"))]
const KEYRING_SERVICE: &str = "io.github.zhkuo24.x-anylabeling";
#[cfg(any(windows, target_os = "macos"))]
const KEYRING_ACCOUNT: &str = "remembered_project_session_v1";

#[derive(Debug, Serialize, Deserialize)]
pub struct RememberedBlob {
    pub xlic_b64: String,
    pub kek_b64: String,
}

#[derive(Debug, Serialize, Deserialize)]
struct LocalEncryptedBlob {
    nonce_b64: String,
    ct_b64: String,
}

pub fn default_security_dir() -> PathBuf {
    #[cfg(windows)]
    {
        if let Some(base) = std::env::var_os("LOCALAPPDATA") {
            return PathBuf::from(base).join("X-AnyLabeling").join("security");
        }
    }
    #[cfg(target_os = "macos")]
    {
        if let Some(home) = std::env::var_os("HOME") {
            return PathBuf::from(home)
                .join("Library")
                .join("Application Support")
                .join("X-AnyLabeling")
                .join("security");
        }
    }
    if let Some(xdg) = std::env::var_os("XDG_DATA_HOME") {
        return PathBuf::from(xdg).join("X-AnyLabeling").join("security");
    }
    if let Some(home) = std::env::var_os("HOME") {
        return PathBuf::from(home)
            .join(".local")
            .join("share")
            .join("X-AnyLabeling")
            .join("security");
    }
    PathBuf::from(".xanylabeling_security")
}

fn derive_local_storage_key(sign_pk_bytes: &[u8; 32]) -> Zeroizing<[u8; 32]> {
    let mut hasher = Sha256::new();
    hasher.update(b"XAL-LOCAL-SESSION-V1:");
    hasher.update(sign_pk_bytes);
    if let Ok(mid) = fs::read_to_string("/etc/machine-id") {
        hasher.update(mid.trim().as_bytes());
    }
    if let Ok(user) = std::env::var("USER").or_else(|_| std::env::var("USERNAME")) {
        hasher.update(user.as_bytes());
    }
    Zeroizing::new(hasher.finalize().into())
}

fn save_to_local_file(
    security_dir: &Path,
    sign_pk_bytes: &[u8; 32],
    json_str: &str,
) -> CryptoResult<()> {
    let key = derive_local_storage_key(sign_pk_bytes);
    let cipher = Aes256Gcm::new_from_slice(&*key)
        .map_err(|e| CryptoError::KeyError(format!("aes init failed: {e}")))?;
    let mut nonce = [0u8; 12];
    OsRng.fill_bytes(&mut nonce);
    let ct = cipher
        .encrypt(
            Nonce::from_slice(&nonce),
            Payload {
                msg: json_str.as_bytes(),
                aad: b"XAL-REMEMBERED-V1",
            },
        )
        .map_err(|e| CryptoError::KeyError(format!("session encrypt failed: {e}")))?;

    let wrapped = LocalEncryptedBlob {
        nonce_b64: encode_b64(&nonce),
        ct_b64: encode_b64(&ct),
    };
    let path = security_dir.join("session.dat");
    let encoded = serde_json::to_vec(&wrapped)?;
    atomic_write_bytes(&path, &encoded)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o600));
    }
    Ok(())
}

fn load_from_local_file(
    security_dir: &Path,
    sign_pk_bytes: &[u8; 32],
) -> CryptoResult<Option<String>> {
    let path = security_dir.join("session.dat");
    if !path.exists() {
        return Ok(None);
    }
    let raw = fs::read(&path)?;
    let wrapped: LocalEncryptedBlob = match serde_json::from_slice(&raw) {
        Ok(v) => v,
        Err(_) => return Ok(None),
    };
    let nonce = decode_b64(&wrapped.nonce_b64)?;
    if nonce.len() != 12 {
        return Ok(None);
    }
    let ct = decode_b64(&wrapped.ct_b64)?;
    let key = derive_local_storage_key(sign_pk_bytes);
    let cipher = Aes256Gcm::new_from_slice(&*key)
        .map_err(|e| CryptoError::KeyError(format!("aes init failed: {e}")))?;
    let plain = match cipher.decrypt(
        Nonce::from_slice(&nonce),
        Payload {
            msg: &ct,
            aad: b"XAL-REMEMBERED-V1",
        },
    ) {
        Ok(p) => p,
        Err(_) => return Ok(None),
    };
    Ok(String::from_utf8(plain).ok())
}

fn clear_local_file(security_dir: &Path) {
    let path = security_dir.join("session.dat");
    if path.exists() {
        let _ = fs::remove_file(path);
    }
}

pub fn save_remembered_session(
    security_dir: &Path,
    use_os_keyring: bool,
    sign_pk_bytes: &[u8; 32],
    blob: &RememberedBlob,
) -> CryptoResult<()> {
    let json_str = serde_json::to_string(blob)?;
    #[cfg(any(windows, target_os = "macos"))]
    if use_os_keyring {
        if let Ok(entry) = keyring::Entry::new(KEYRING_SERVICE, KEYRING_ACCOUNT) {
            if entry.set_password(&json_str).is_ok() {
                clear_local_file(security_dir);
                return Ok(());
            }
        }
    }
    let _ = use_os_keyring;
    save_to_local_file(security_dir, sign_pk_bytes, &json_str)
}

pub fn load_remembered_session(
    security_dir: &Path,
    use_os_keyring: bool,
    sign_pk_bytes: &[u8; 32],
) -> CryptoResult<Option<RememberedBlob>> {
    #[cfg(any(windows, target_os = "macos"))]
    if use_os_keyring {
        if let Ok(entry) = keyring::Entry::new(KEYRING_SERVICE, KEYRING_ACCOUNT) {
            if let Ok(secret) = entry.get_password() {
                if let Ok(blob) = serde_json::from_str::<RememberedBlob>(&secret) {
                    return Ok(Some(blob));
                }
            }
        }
    }
    let _ = use_os_keyring;
    if let Some(secret) = load_from_local_file(security_dir, sign_pk_bytes)? {
        if let Ok(blob) = serde_json::from_str::<RememberedBlob>(&secret) {
            return Ok(Some(blob));
        }
    }
    Ok(None)
}

pub fn clear_remembered_session(security_dir: &Path, use_os_keyring: bool) {
    #[cfg(any(windows, target_os = "macos"))]
    if use_os_keyring {
        if let Ok(entry) = keyring::Entry::new(KEYRING_SERVICE, KEYRING_ACCOUNT) {
            let _ = entry.delete_credential();
        }
    }
    let _ = use_os_keyring;
    clear_local_file(security_dir);
}
