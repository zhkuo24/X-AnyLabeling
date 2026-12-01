use std::fs;
use std::path::Path;

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use ed25519_dalek::{SigningKey, VerifyingKey};
use rand::rngs::OsRng;
use serde::{Deserialize, Serialize};
use x25519_dalek::{PublicKey as X25519PublicKey, StaticSecret};
use zeroize::Zeroizing;

use crate::error::{CryptoError, CryptoResult};

pub fn encode_b64(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

pub fn decode_b64(input: &str) -> CryptoResult<Vec<u8>> {
    URL_SAFE_NO_PAD
        .decode(input.trim())
        .map_err(|e| CryptoError::InvalidFormat(format!("invalid base64url: {e}")))
}

pub fn decode_fixed_32(input: &str, label: &str) -> CryptoResult<[u8; 32]> {
    let raw = decode_b64(input)?;
    if raw.len() != 32 {
        return Err(CryptoError::KeyError(format!(
            "{label} must be 32 bytes, got {}",
            raw.len()
        )));
    }
    let mut out = [0u8; 32];
    out.copy_from_slice(&raw);
    Ok(out)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MasterSecretKeyFile {
    pub format: String,
    pub master_kid: String,
    pub public_b64: String,
    pub secret_b64: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MasterPublicKeyFile {
    pub format: String,
    pub master_kid: String,
    pub public_b64: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SignSecretKeyFile {
    pub format: String,
    pub sign_kid: String,
    pub public_b64: String,
    pub secret_b64: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SignPublicKeyFile {
    pub format: String,
    pub sign_kid: String,
    pub public_b64: String,
}

pub fn generate_master_keypair(
    master_kid: &str,
) -> (MasterSecretKeyFile, MasterPublicKeyFile) {
    let secret = StaticSecret::random_from_rng(OsRng);
    let public = X25519PublicKey::from(&secret);
    let secret_bytes = Zeroizing::new(secret.to_bytes());
    let public_b64 = encode_b64(public.as_bytes());
    let secret_b64 = encode_b64(&*secret_bytes);

    let sk_file = MasterSecretKeyFile {
        format: "xal-master-secret-v1".to_string(),
        master_kid: master_kid.to_string(),
        public_b64: public_b64.clone(),
        secret_b64,
    };
    let pk_file = MasterPublicKeyFile {
        format: "xal-master-public-v1".to_string(),
        master_kid: master_kid.to_string(),
        public_b64,
    };
    (sk_file, pk_file)
}

pub fn generate_sign_keypair(sign_kid: &str) -> (SignSecretKeyFile, SignPublicKeyFile) {
    let signing = SigningKey::generate(&mut OsRng);
    let verifying = signing.verifying_key();
    let secret_bytes = Zeroizing::new(signing.to_bytes());
    let public_b64 = encode_b64(verifying.as_bytes());
    let secret_b64 = encode_b64(&*secret_bytes);

    let sk_file = SignSecretKeyFile {
        format: "xal-sign-secret-v1".to_string(),
        sign_kid: sign_kid.to_string(),
        public_b64: public_b64.clone(),
        secret_b64,
    };
    let pk_file = SignPublicKeyFile {
        format: "xal-sign-public-v1".to_string(),
        sign_kid: sign_kid.to_string(),
        public_b64,
    };
    (sk_file, pk_file)
}

pub fn parse_master_public_key(public_b64: &str) -> CryptoResult<X25519PublicKey> {
    let bytes = decode_fixed_32(public_b64, "master public key")?;
    Ok(X25519PublicKey::from(bytes))
}

pub fn parse_master_secret_key(secret_b64: &str) -> CryptoResult<StaticSecret> {
    let bytes = Zeroizing::new(decode_fixed_32(secret_b64, "master secret key")?);
    Ok(StaticSecret::from(*bytes))
}

pub fn parse_sign_verifying_key(public_b64: &str) -> CryptoResult<VerifyingKey> {
    let bytes = decode_fixed_32(public_b64, "sign public key")?;
    VerifyingKey::from_bytes(&bytes)
        .map_err(|e| CryptoError::KeyError(format!("invalid Ed25519 verifying key: {e}")))
}

pub fn parse_sign_signing_key(secret_b64: &str) -> CryptoResult<SigningKey> {
    let bytes = Zeroizing::new(decode_fixed_32(secret_b64, "sign secret key")?);
    Ok(SigningKey::from_bytes(&bytes))
}

pub fn write_restricted_file(path: &Path, content: &[u8]) -> CryptoResult<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    fs::write(path, content)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let perms = fs::Permissions::from_mode(0o600);
        fs::set_permissions(path, perms)?;
    }
    Ok(())
}
