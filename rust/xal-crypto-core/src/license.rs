use std::fs;
use std::path::Path;

use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use argon2::{Algorithm, Argon2, Params, Version};
use chrono::{DateTime, Utc};
use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use hmac::{Hmac, Mac};
use rand::rngs::OsRng;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

use crate::atomic_fs::atomic_write_bytes;
use crate::error::{CryptoError, CryptoResult};
use crate::keys::{decode_b64, encode_b64};

pub const LICENSE_FORMAT: &str = "xal-license-v1";
const LICENSE_SIGN_PREFIX: &[u8] = b"XAL-LIC-V1:";
const CLOCK_ROLLBACK_TOLERANCE_SECS: i64 = 3600;

type HmacSha256 = Hmac<Sha256>;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LicenseEnvelope {
    pub format: String,
    pub sign_kid: String,
    pub payload_b64: String,
    pub signature_b64: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LicensePermissions {
    pub allow_seal: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LicenseKdfParams {
    pub alg: String,
    pub m_cost: u32,
    pub t_cost: u32,
    pub p_cost: u32,
    pub salt_b64: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LicenseKekWrap {
    pub alg: String,
    pub nonce_b64: String,
    pub ct_b64: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LicensePayload {
    pub license_id: String,
    pub project_id: String,
    pub org_name: String,
    pub master_kid: String,
    pub issued_at: String,
    pub expires_at: String,
    pub permissions: LicensePermissions,
    pub kdf: LicenseKdfParams,
    pub kek_wrap: LicenseKekWrap,
}

#[derive(Debug, Clone)]
pub struct LicenseMeta {
    pub license_id: String,
    pub project_id: String,
    pub org_name: String,
    pub master_kid: String,
    pub issued_at: String,
    pub expires_at: String,
    pub allow_seal: bool,
}

pub struct UnlockedLicense {
    pub meta: LicenseMeta,
    pub kek_edit: Zeroizing<[u8; 32]>,
}

#[derive(Debug, Clone)]
pub struct IssueLicenseOptions {
    pub sign_kid: String,
    pub master_kid: String,
    pub project_id: String,
    pub org_name: String,
    pub expires_at: DateTime<Utc>,
    pub allow_seal: bool,
    pub m_cost: u32,
    pub t_cost: u32,
    pub p_cost: u32,
}

impl IssueLicenseOptions {
    pub fn default_production(
        sign_kid: String,
        master_kid: String,
        project_id: String,
        org_name: String,
        expires_at: DateTime<Utc>,
    ) -> Self {
        Self {
            sign_kid,
            master_kid,
            project_id,
            org_name,
            expires_at,
            allow_seal: true,
            m_cost: 65536,
            t_cost: 3,
            p_cost: 1,
        }
    }
}

fn kek_wrap_aad(license_id: &str, project_id: &str) -> Vec<u8> {
    format!("XAL-LIC-KEK-V1|{license_id}|{project_id}").into_bytes()
}

fn derive_unlock_key(
    passphrase: &str,
    salt: &[u8],
    m_cost: u32,
    t_cost: u32,
    p_cost: u32,
) -> CryptoResult<Zeroizing<[u8; 32]>> {
    let params = Params::new(m_cost, t_cost, p_cost, Some(32))
        .map_err(|e| CryptoError::InvalidFormat(format!("invalid argon2 params: {e}")))?;
    let argon2 = Argon2::new(Algorithm::Argon2id, Version::V0x13, params);
    let mut out = Zeroizing::new([0u8; 32]);
    argon2
        .hash_password_into(passphrase.as_bytes(), salt, &mut *out)
        .map_err(|e| CryptoError::KeyError(format!("argon2 derivation failed: {e}")))?;
    Ok(out)
}

fn random_license_id() -> String {
    let mut raw = [0u8; 12];
    OsRng.fill_bytes(&mut raw);
    format!("lic_{}", encode_b64(&raw))
}

pub fn issue_license(
    sign_sk: &SigningKey,
    passphrase: &str,
    opts: &IssueLicenseOptions,
) -> CryptoResult<(LicenseEnvelope, Zeroizing<[u8; 32]>)> {
    if passphrase.is_empty() {
        return Err(CryptoError::KeyError(
            "license passphrase must not be empty".to_string(),
        ));
    }
    if opts.project_id.trim().is_empty() {
        return Err(CryptoError::InvalidFormat(
            "project_id must not be empty".to_string(),
        ));
    }

    let mut kek_edit = Zeroizing::new([0u8; 32]);
    OsRng.fill_bytes(&mut *kek_edit);

    let mut salt = [0u8; 16];
    OsRng.fill_bytes(&mut salt);

    let mut nonce_bytes = [0u8; 12];
    OsRng.fill_bytes(&mut nonce_bytes);

    let license_id = random_license_id();
    let unlock_key = derive_unlock_key(passphrase, &salt, opts.m_cost, opts.t_cost, opts.p_cost)?;
    let cipher = Aes256Gcm::new_from_slice(&*unlock_key)
        .map_err(|e| CryptoError::KeyError(format!("aes init failed: {e}")))?;
    let aad = kek_wrap_aad(&license_id, &opts.project_id);
    let ct = cipher
        .encrypt(
            Nonce::from_slice(&nonce_bytes),
            Payload {
                msg: &*kek_edit,
                aad: &aad,
            },
        )
        .map_err(|e| CryptoError::KeyError(format!("kek wrap failed: {e}")))?;

    let payload = LicensePayload {
        license_id,
        project_id: opts.project_id.clone(),
        org_name: opts.org_name.clone(),
        master_kid: opts.master_kid.clone(),
        issued_at: Utc::now().to_rfc3339(),
        expires_at: opts.expires_at.to_rfc3339(),
        permissions: LicensePermissions {
            allow_seal: opts.allow_seal,
        },
        kdf: LicenseKdfParams {
            alg: "argon2id".to_string(),
            m_cost: opts.m_cost,
            t_cost: opts.t_cost,
            p_cost: opts.p_cost,
            salt_b64: encode_b64(&salt),
        },
        kek_wrap: LicenseKekWrap {
            alg: "aes-256-gcm".to_string(),
            nonce_b64: encode_b64(&nonce_bytes),
            ct_b64: encode_b64(&ct),
        },
    };

    let payload_bytes = serde_json::to_vec(&payload)?;
    let mut signed_msg = Vec::with_capacity(LICENSE_SIGN_PREFIX.len() + payload_bytes.len());
    signed_msg.extend_from_slice(LICENSE_SIGN_PREFIX);
    signed_msg.extend_from_slice(&payload_bytes);
    let signature: Signature = sign_sk.sign(&signed_msg);

    let envelope = LicenseEnvelope {
        format: LICENSE_FORMAT.to_string(),
        sign_kid: opts.sign_kid.clone(),
        payload_b64: encode_b64(&payload_bytes),
        signature_b64: encode_b64(&signature.to_bytes()),
    };

    Ok((envelope, kek_edit))
}

pub fn verify_license_envelope(
    envelope: &LicenseEnvelope,
    sign_pk: &VerifyingKey,
    now: DateTime<Utc>,
) -> CryptoResult<LicensePayload> {
    if envelope.format != LICENSE_FORMAT {
        return Err(CryptoError::InvalidFormat(format!(
            "unsupported license format '{}'",
            envelope.format
        )));
    }

    let payload_bytes = decode_b64(&envelope.payload_b64)?;
    let sig_bytes = decode_b64(&envelope.signature_b64)?;
    let sig_arr: [u8; 64] = sig_bytes.try_into().map_err(|_| {
        CryptoError::InvalidSignature("signature must be 64 bytes".to_string())
    })?;
    let signature = Signature::from_bytes(&sig_arr);

    let mut signed_msg = Vec::with_capacity(LICENSE_SIGN_PREFIX.len() + payload_bytes.len());
    signed_msg.extend_from_slice(LICENSE_SIGN_PREFIX);
    signed_msg.extend_from_slice(&payload_bytes);

    sign_pk
        .verify(&signed_msg, &signature)
        .map_err(|e| CryptoError::InvalidSignature(format!("Ed25519 verify failed: {e}")))?;

    let payload: LicensePayload = serde_json::from_slice(&payload_bytes)?;
    let expires_at = DateTime::parse_from_rfc3339(&payload.expires_at)
        .map_err(|e| CryptoError::InvalidFormat(format!("invalid expires_at: {e}")))?
        .with_timezone(&Utc);

    if now > expires_at {
        return Err(CryptoError::LicenseExpired {
            project_id: payload.project_id,
            expires_at: payload.expires_at,
        });
    }

    Ok(payload)
}

pub fn unlock_license_bytes(
    xlic_bytes: &[u8],
    passphrase: &str,
    sign_pk: &VerifyingKey,
    now: DateTime<Utc>,
) -> CryptoResult<UnlockedLicense> {
    let envelope: LicenseEnvelope = serde_json::from_slice(xlic_bytes)?;
    let payload = verify_license_envelope(&envelope, sign_pk, now)?;

    if payload.kdf.alg != "argon2id" {
        return Err(CryptoError::InvalidFormat(format!(
            "unsupported KDF algorithm '{}'",
            payload.kdf.alg
        )));
    }
    if payload.kek_wrap.alg != "aes-256-gcm" {
        return Err(CryptoError::InvalidFormat(format!(
            "unsupported KEK wrap algorithm '{}'",
            payload.kek_wrap.alg
        )));
    }

    let salt = decode_b64(&payload.kdf.salt_b64)?;
    let nonce_vec = decode_b64(&payload.kek_wrap.nonce_b64)?;
    if nonce_vec.len() != 12 {
        return Err(CryptoError::InvalidFormat(
            "KEK wrap nonce must be 12 bytes".to_string(),
        ));
    }
    let ct = decode_b64(&payload.kek_wrap.ct_b64)?;

    let unlock_key = derive_unlock_key(
        passphrase,
        &salt,
        payload.kdf.m_cost,
        payload.kdf.t_cost,
        payload.kdf.p_cost,
    )?;
    let cipher = Aes256Gcm::new_from_slice(&*unlock_key)
        .map_err(|e| CryptoError::KeyError(format!("aes init failed: {e}")))?;
    let aad = kek_wrap_aad(&payload.license_id, &payload.project_id);

    let kek_vec = cipher
        .decrypt(
            Nonce::from_slice(&nonce_vec),
            Payload {
                msg: &ct,
                aad: &aad,
            },
        )
        .map_err(|_| CryptoError::InvalidPassphrase)?;

    if kek_vec.len() != 32 {
        return Err(CryptoError::IntegrityError(
            "unwrapped KEK length is not 32 bytes".to_string(),
        ));
    }
    let mut kek_edit = Zeroizing::new([0u8; 32]);
    kek_edit.copy_from_slice(&kek_vec);

    Ok(UnlockedLicense {
        meta: LicenseMeta {
            license_id: payload.license_id,
            project_id: payload.project_id,
            org_name: payload.org_name,
            master_kid: payload.master_kid,
            issued_at: payload.issued_at,
            expires_at: payload.expires_at,
            allow_seal: payload.permissions.allow_seal,
        },
        kek_edit,
    })
}

#[derive(Debug, Serialize, Deserialize)]
struct ClockRecord {
    last_seen_unix: i64,
    mac_b64: String,
}

fn clock_hmac_key(sign_pk: &VerifyingKey) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(b"XAL-CLOCK-V1:");
    hasher.update(sign_pk.as_bytes());
    hasher.finalize().into()
}

fn compute_clock_mac(key: &[u8; 32], ts: i64) -> String {
    let mut mac = <HmacSha256 as Mac>::new_from_slice(key).expect("HMAC accepts any key size");
    mac.update(b"ts:");
    mac.update(&ts.to_be_bytes());
    encode_b64(&mac.finalize().into_bytes())
}

/// Checks and advances a monotonic high-watermark clock record to deter
/// naive offline system-clock rollbacks.
pub fn check_and_advance_clock(
    clock_path: &Path,
    sign_pk: &VerifyingKey,
    now: DateTime<Utc>,
) -> CryptoResult<()> {
    let now_unix = now.timestamp();
    let mac_key = clock_hmac_key(sign_pk);

    let mut new_high = now_unix;
    if clock_path.exists() {
        let raw = fs::read(clock_path)?;
        let record: ClockRecord = serde_json::from_slice(&raw).map_err(|_| {
            CryptoError::ClockTampered {
                now: now.to_rfc3339(),
                last_seen: "<corrupted>".to_string(),
            }
        })?;
        let expected_mac = compute_clock_mac(&mac_key, record.last_seen_unix);
        if record.mac_b64 != expected_mac {
            return Err(CryptoError::ClockTampered {
                now: now.to_rfc3339(),
                last_seen: "<tampered>".to_string(),
            });
        }
        if now_unix + CLOCK_ROLLBACK_TOLERANCE_SECS < record.last_seen_unix {
            let last_dt = DateTime::<Utc>::from_timestamp(record.last_seen_unix, 0)
                .map(|d| d.to_rfc3339())
                .unwrap_or_else(|| record.last_seen_unix.to_string());
            return Err(CryptoError::ClockTampered {
                now: now.to_rfc3339(),
                last_seen: last_dt,
            });
        }
        if record.last_seen_unix > new_high {
            new_high = record.last_seen_unix;
        }
    }

    let updated = ClockRecord {
        last_seen_unix: new_high,
        mac_b64: compute_clock_mac(&mac_key, new_high),
    };
    let encoded = serde_json::to_vec(&updated)?;
    atomic_write_bytes(clock_path, &encoded)?;
    Ok(())
}
