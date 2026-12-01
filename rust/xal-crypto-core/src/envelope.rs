use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::Path;

use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use flate2::read::ZlibDecoder;
use flate2::write::ZlibEncoder;
use flate2::Compression;
use hkdf::Hkdf;
use rand::rngs::OsRng;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use walkdir::WalkDir;
use x25519_dalek::{EphemeralSecret, PublicKey as X25519PublicKey, StaticSecret};
use zeroize::Zeroizing;

use crate::atomic_fs::atomic_write_bytes;
use crate::error::{CryptoError, CryptoResult};
use crate::keys::{decode_b64, decode_fixed_32, encode_b64};

pub const XENC_MAGIC: &[u8; 4] = b"XAL1";
pub const XENC_VERSION: u16 = 1;
pub const FLAG_ZLIB: u16 = 0x0001;
pub const FLAG_SEALED: u16 = 0x0002;
pub const FLAG_HAS_META: u16 = 0x0004;
pub const PREFIX_LEN: usize = 12;
pub const NONCE_LEN: usize = 12;
pub const MAX_HEADER_LEN: usize = 65_536;
pub const XENC_EXTENSION: &str = "xenc";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct XencMeta {
    pub annotated: bool,
    pub checked: bool,
    pub shapes: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MasterSlot {
    pub alg: String,
    pub epk_b64: String,
    pub nonce_b64: String,
    pub ct_b64: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EditSlot {
    pub alg: String,
    pub kid: String,
    pub nonce_b64: String,
    pub ct_b64: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct XencSlots {
    pub master: MasterSlot,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub edit: Option<EditSlot>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct XencHeader {
    pub project_id: String,
    pub master_kid: String,
    pub sealed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub meta: Option<XencMeta>,
    pub slots: XencSlots,
}

#[derive(Debug, Clone, Default)]
pub struct SealStats {
    pub sealed_files: usize,
    pub copied_assets: usize,
    pub skipped_already_sealed: usize,
}

fn master_slot_info(master_kid: &str, project_id: &str) -> Vec<u8> {
    format!("XAL1-MASTER-WRAP|{master_kid}|{project_id}").into_bytes()
}

fn master_slot_aad(master_kid: &str, project_id: &str) -> Vec<u8> {
    format!("XAL1-SLOT-MASTER|{master_kid}|{project_id}").into_bytes()
}

fn edit_slot_aad(project_id: &str) -> Vec<u8> {
    format!("XAL1-SLOT-EDIT|{project_id}").into_bytes()
}

fn derive_master_wrap_key(
    shared: &[u8; 32],
    epk_bytes: &[u8; 32],
    master_pk_bytes: &[u8; 32],
    master_kid: &str,
    project_id: &str,
) -> CryptoResult<Zeroizing<[u8; 32]>> {
    let mut salt = [0u8; 64];
    salt[..32].copy_from_slice(epk_bytes);
    salt[32..].copy_from_slice(master_pk_bytes);
    let hk = Hkdf::<Sha256>::new(Some(&salt), shared);
    let info = master_slot_info(master_kid, project_id);
    let mut wrap_key = Zeroizing::new([0u8; 32]);
    hk.expand(&info, &mut *wrap_key)
        .map_err(|e| CryptoError::KeyError(format!("HKDF expand failed: {e}")))?;
    Ok(wrap_key)
}

fn wrap_master_slot(
    dek: &[u8; 32],
    master_kid: &str,
    project_id: &str,
    master_pk: &X25519PublicKey,
) -> CryptoResult<MasterSlot> {
    let esk = EphemeralSecret::random_from_rng(OsRng);
    let epk = X25519PublicKey::from(&esk);
    let shared = Zeroizing::new(esk.diffie_hellman(master_pk).to_bytes());
    let wrap_key = derive_master_wrap_key(
        &shared,
        epk.as_bytes(),
        master_pk.as_bytes(),
        master_kid,
        project_id,
    )?;

    let mut nonce_bytes = [0u8; NONCE_LEN];
    OsRng.fill_bytes(&mut nonce_bytes);
    let cipher = Aes256Gcm::new_from_slice(&*wrap_key)
        .map_err(|e| CryptoError::KeyError(format!("aes init failed: {e}")))?;
    let aad = master_slot_aad(master_kid, project_id);
    let ct = cipher
        .encrypt(
            Nonce::from_slice(&nonce_bytes),
            Payload {
                msg: dek,
                aad: &aad,
            },
        )
        .map_err(|e| CryptoError::KeyError(format!("master slot wrap failed: {e}")))?;

    Ok(MasterSlot {
        alg: "x25519-hkdf-sha256-aes256gcm".to_string(),
        epk_b64: encode_b64(epk.as_bytes()),
        nonce_b64: encode_b64(&nonce_bytes),
        ct_b64: encode_b64(&ct),
    })
}

fn unwrap_master_slot(
    slot: &MasterSlot,
    master_kid: &str,
    project_id: &str,
    master_sk: &StaticSecret,
) -> CryptoResult<Zeroizing<[u8; 32]>> {
    if slot.alg != "x25519-hkdf-sha256-aes256gcm" {
        return Err(CryptoError::InvalidFormat(format!(
            "unsupported master slot algorithm '{}'",
            slot.alg
        )));
    }
    let epk_bytes = decode_fixed_32(&slot.epk_b64, "master slot epk")?;
    let epk = X25519PublicKey::from(epk_bytes);
    let master_pk = X25519PublicKey::from(master_sk);
    let shared = Zeroizing::new(master_sk.diffie_hellman(&epk).to_bytes());
    let wrap_key = derive_master_wrap_key(
        &shared,
        &epk_bytes,
        master_pk.as_bytes(),
        master_kid,
        project_id,
    )?;

    let nonce_vec = decode_b64(&slot.nonce_b64)?;
    if nonce_vec.len() != NONCE_LEN {
        return Err(CryptoError::InvalidFormat(
            "master slot nonce must be 12 bytes".to_string(),
        ));
    }
    let ct = decode_b64(&slot.ct_b64)?;
    let cipher = Aes256Gcm::new_from_slice(&*wrap_key)
        .map_err(|e| CryptoError::KeyError(format!("aes init failed: {e}")))?;
    let aad = master_slot_aad(master_kid, project_id);

    let dek_vec = cipher
        .decrypt(
            Nonce::from_slice(&nonce_vec),
            Payload {
                msg: &ct,
                aad: &aad,
            },
        )
        .map_err(|_| CryptoError::IntegrityError("master slot unwrap failed".to_string()))?;

    if dek_vec.len() != 32 {
        return Err(CryptoError::IntegrityError(
            "unwrapped DEK length is not 32 bytes".to_string(),
        ));
    }
    let mut dek = Zeroizing::new([0u8; 32]);
    dek.copy_from_slice(&dek_vec);
    Ok(dek)
}

fn wrap_edit_slot(
    dek: &[u8; 32],
    project_id: &str,
    kek_edit: &[u8; 32],
) -> CryptoResult<EditSlot> {
    let mut nonce_bytes = [0u8; NONCE_LEN];
    OsRng.fill_bytes(&mut nonce_bytes);
    let cipher = Aes256Gcm::new_from_slice(kek_edit)
        .map_err(|e| CryptoError::KeyError(format!("aes init failed: {e}")))?;
    let aad = edit_slot_aad(project_id);
    let ct = cipher
        .encrypt(
            Nonce::from_slice(&nonce_bytes),
            Payload {
                msg: dek,
                aad: &aad,
            },
        )
        .map_err(|e| CryptoError::KeyError(format!("edit slot wrap failed: {e}")))?;

    Ok(EditSlot {
        alg: "aes256gcm".to_string(),
        kid: project_id.to_string(),
        nonce_b64: encode_b64(&nonce_bytes),
        ct_b64: encode_b64(&ct),
    })
}

fn unwrap_edit_slot(
    slot: &EditSlot,
    project_id: &str,
    kek_edit: &[u8; 32],
) -> CryptoResult<Zeroizing<[u8; 32]>> {
    if slot.alg != "aes256gcm" {
        return Err(CryptoError::InvalidFormat(format!(
            "unsupported edit slot algorithm '{}'",
            slot.alg
        )));
    }
    let nonce_vec = decode_b64(&slot.nonce_b64)?;
    if nonce_vec.len() != NONCE_LEN {
        return Err(CryptoError::InvalidFormat(
            "edit slot nonce must be 12 bytes".to_string(),
        ));
    }
    let ct = decode_b64(&slot.ct_b64)?;
    let cipher = Aes256Gcm::new_from_slice(kek_edit)
        .map_err(|e| CryptoError::KeyError(format!("aes init failed: {e}")))?;
    let aad = edit_slot_aad(project_id);

    let dek_vec = cipher
        .decrypt(
            Nonce::from_slice(&nonce_vec),
            Payload {
                msg: &ct,
                aad: &aad,
            },
        )
        .map_err(|_| CryptoError::IntegrityError("edit slot unwrap failed".to_string()))?;

    if dek_vec.len() != 32 {
        return Err(CryptoError::IntegrityError(
            "unwrapped DEK length is not 32 bytes".to_string(),
        ));
    }
    let mut dek = Zeroizing::new([0u8; 32]);
    dek.copy_from_slice(&dek_vec);
    Ok(dek)
}

fn compress_zlib(data: &[u8]) -> CryptoResult<Vec<u8>> {
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(data)?;
    Ok(encoder.finish()?)
}

fn decompress_zlib(data: &[u8]) -> CryptoResult<Vec<u8>> {
    let mut decoder = ZlibDecoder::new(data);
    let mut out = Vec::new();
    decoder.read_to_end(&mut out)?;
    Ok(out)
}

pub fn encrypt_xenc_bytes(
    json_bytes: &[u8],
    meta: Option<XencMeta>,
    project_id: &str,
    master_kid: &str,
    master_pk: &X25519PublicKey,
    kek_edit: Option<&[u8; 32]>,
) -> CryptoResult<Vec<u8>> {
    let sealed = kek_edit.is_none();
    let mut dek = Zeroizing::new([0u8; 32]);
    OsRng.fill_bytes(&mut *dek);

    let master_slot = wrap_master_slot(&dek, master_kid, project_id, master_pk)?;
    let edit_slot = match kek_edit {
        Some(kek) => Some(wrap_edit_slot(&dek, project_id, kek)?),
        None => None,
    };

    let mut flags = FLAG_ZLIB;
    if sealed {
        flags |= FLAG_SEALED;
    }
    if meta.is_some() {
        flags |= FLAG_HAS_META;
    }

    let header = XencHeader {
        project_id: project_id.to_string(),
        master_kid: master_kid.to_string(),
        sealed,
        meta,
        slots: XencSlots {
            master: master_slot,
            edit: edit_slot,
        },
    };
    let header_bytes = serde_json::to_vec(&header)?;
    if header_bytes.is_empty() || header_bytes.len() > MAX_HEADER_LEN {
        return Err(CryptoError::InvalidFormat(format!(
            "header length {} out of bounds",
            header_bytes.len()
        )));
    }

    let mut aad = Vec::with_capacity(PREFIX_LEN + header_bytes.len());
    aad.extend_from_slice(XENC_MAGIC);
    aad.extend_from_slice(&XENC_VERSION.to_be_bytes());
    aad.extend_from_slice(&flags.to_be_bytes());
    aad.extend_from_slice(&(header_bytes.len() as u32).to_be_bytes());
    aad.extend_from_slice(&header_bytes);

    let compressed = compress_zlib(json_bytes)?;
    let mut payload_nonce = [0u8; NONCE_LEN];
    OsRng.fill_bytes(&mut payload_nonce);

    let cipher = Aes256Gcm::new_from_slice(&*dek)
        .map_err(|e| CryptoError::KeyError(format!("aes init failed: {e}")))?;
    let payload_ct = cipher
        .encrypt(
            Nonce::from_slice(&payload_nonce),
            Payload {
                msg: &compressed,
                aad: &aad,
            },
        )
        .map_err(|e| CryptoError::KeyError(format!("payload encryption failed: {e}")))?;

    let mut out = Vec::with_capacity(aad.len() + NONCE_LEN + payload_ct.len());
    out.extend_from_slice(&aad);
    out.extend_from_slice(&payload_nonce);
    out.extend_from_slice(&payload_ct);
    Ok(out)
}

fn parse_prefix(prefix: &[u8]) -> CryptoResult<(u16, usize)> {
    if prefix.len() < PREFIX_LEN {
        return Err(CryptoError::InvalidFormat("file too short".to_string()));
    }
    if &prefix[0..4] != XENC_MAGIC {
        return Err(CryptoError::InvalidFormat(
            "invalid magic header (expected XAL1)".to_string(),
        ));
    }
    let version = u16::from_be_bytes([prefix[4], prefix[5]]);
    if version != XENC_VERSION {
        return Err(CryptoError::InvalidFormat(format!(
            "unsupported xenc version {version}"
        )));
    }
    let flags = u16::from_be_bytes([prefix[6], prefix[7]]);
    let header_len = u32::from_be_bytes([prefix[8], prefix[9], prefix[10], prefix[11]]) as usize;
    if header_len == 0 || header_len > MAX_HEADER_LEN {
        return Err(CryptoError::InvalidFormat(format!(
            "invalid header length {header_len}"
        )));
    }
    Ok((flags, header_len))
}

fn parse_xenc_parts(bytes: &[u8]) -> CryptoResult<(u16, XencHeader, &[u8], &[u8], &[u8])> {
    let (flags, header_len) = parse_prefix(bytes)?;
    let header_end = PREFIX_LEN + header_len;
    if bytes.len() < header_end + NONCE_LEN + 16 {
        return Err(CryptoError::InvalidFormat(
            "truncated xenc payload".to_string(),
        ));
    }
    let aad = &bytes[..header_end];
    let header: XencHeader = serde_json::from_slice(&bytes[PREFIX_LEN..header_end])?;
    let payload_nonce = &bytes[header_end..header_end + NONCE_LEN];
    let payload_ct = &bytes[header_end + NONCE_LEN..];

    let flag_sealed = (flags & FLAG_SEALED) != 0;
    if flag_sealed != header.sealed {
        return Err(CryptoError::IntegrityError(
            "header sealed flag mismatch".to_string(),
        ));
    }

    Ok((flags, header, aad, payload_nonce, payload_ct))
}

pub fn read_xenc_header_bytes(bytes: &[u8]) -> CryptoResult<XencHeader> {
    let (flags, header_len) = parse_prefix(bytes)?;
    let header_end = PREFIX_LEN + header_len;
    if bytes.len() < header_end {
        return Err(CryptoError::InvalidFormat(
            "truncated xenc header".to_string(),
        ));
    }
    let header: XencHeader = serde_json::from_slice(&bytes[PREFIX_LEN..header_end])?;
    if ((flags & FLAG_SEALED) != 0) != header.sealed {
        return Err(CryptoError::IntegrityError(
            "header sealed flag mismatch".to_string(),
        ));
    }
    Ok(header)
}

/// Fast header-only read from disk (never reads or decrypts the payload body).
pub fn read_xenc_header_from_file(path: &Path) -> CryptoResult<XencHeader> {
    let mut file = File::open(path)?;
    let mut prefix = [0u8; PREFIX_LEN];
    file.read_exact(&mut prefix).map_err(|_| {
        CryptoError::InvalidFormat("file too short to contain XAL1 prefix".to_string())
    })?;
    let (flags, header_len) = parse_prefix(&prefix)?;
    let mut header_bytes = vec![0u8; header_len];
    file.read_exact(&mut header_bytes).map_err(|_| {
        CryptoError::InvalidFormat("file truncated inside XAL1 header".to_string())
    })?;
    let header: XencHeader = serde_json::from_slice(&header_bytes)?;
    if ((flags & FLAG_SEALED) != 0) != header.sealed {
        return Err(CryptoError::IntegrityError(
            "header sealed flag mismatch".to_string(),
        ));
    }
    Ok(header)
}

fn decrypt_payload_with_dek(
    flags: u16,
    dek: &[u8; 32],
    aad: &[u8],
    payload_nonce: &[u8],
    payload_ct: &[u8],
) -> CryptoResult<Vec<u8>> {
    let cipher = Aes256Gcm::new_from_slice(dek)
        .map_err(|e| CryptoError::KeyError(format!("aes init failed: {e}")))?;
    let raw = cipher
        .decrypt(
            Nonce::from_slice(payload_nonce),
            Payload {
                msg: payload_ct,
                aad,
            },
        )
        .map_err(|_| {
            CryptoError::IntegrityError(
                "payload authentication tag verification failed (file tampered or corrupted)"
                    .to_string(),
            )
        })?;
    if (flags & FLAG_ZLIB) != 0 {
        decompress_zlib(&raw)
    } else {
        Ok(raw)
    }
}

pub fn decrypt_xenc_with_edit(
    bytes: &[u8],
    expected_project_id: &str,
    kek_edit: &[u8; 32],
) -> CryptoResult<(XencHeader, Vec<u8>)> {
    let (flags, header, aad, payload_nonce, payload_ct) = parse_xenc_parts(bytes)?;

    if header.project_id != expected_project_id {
        return Err(CryptoError::ProjectMismatch {
            expected: expected_project_id.to_string(),
            actual: header.project_id,
        });
    }
    if header.sealed {
        return Err(CryptoError::FileSealed {
            project_id: header.project_id,
        });
    }
    let edit_slot = header.slots.edit.as_ref().ok_or_else(|| {
        CryptoError::FileSealed {
            project_id: header.project_id.clone(),
        }
    })?;

    let dek = unwrap_edit_slot(edit_slot, &header.project_id, kek_edit)?;
    let plaintext = decrypt_payload_with_dek(flags, &dek, aad, payload_nonce, payload_ct)?;
    Ok((header, plaintext))
}

pub fn decrypt_xenc_with_master<F>(
    bytes: &[u8],
    lookup_master_sk: F,
) -> CryptoResult<(XencHeader, Vec<u8>)>
where
    F: Fn(&str) -> Option<StaticSecret>,
{
    let (flags, header, aad, payload_nonce, payload_ct) = parse_xenc_parts(bytes)?;
    let master_sk = lookup_master_sk(&header.master_kid).ok_or_else(|| {
        CryptoError::MasterKeyNotFound {
            master_kid: header.master_kid.clone(),
        }
    })?;
    let dek = unwrap_master_slot(
        &header.slots.master,
        &header.master_kid,
        &header.project_id,
        &master_sk,
    )?;
    let plaintext = decrypt_payload_with_dek(flags, &dek, aad, payload_nonce, payload_ct)?;
    Ok((header, plaintext))
}

/// Re-encrypts an editable .xenc file with a brand-new random DEK and strips
/// the edit slot so only the master private key can decrypt the sealed output.
pub fn seal_xenc_bytes(
    bytes: &[u8],
    expected_project_id: &str,
    master_pk: &X25519PublicKey,
    kek_edit: &[u8; 32],
) -> CryptoResult<Vec<u8>> {
    let (header, plaintext) = decrypt_xenc_with_edit(bytes, expected_project_id, kek_edit)?;
    encrypt_xenc_bytes(
        &plaintext,
        header.meta,
        &header.project_id,
        &header.master_kid,
        master_pk,
        None,
    )
}

pub fn save_xenc_file(
    path: &Path,
    json_bytes: &[u8],
    meta: Option<XencMeta>,
    project_id: &str,
    master_kid: &str,
    master_pk: &X25519PublicKey,
    kek_edit: &[u8; 32],
) -> CryptoResult<()> {
    let encrypted = encrypt_xenc_bytes(
        json_bytes,
        meta,
        project_id,
        master_kid,
        master_pk,
        Some(kek_edit),
    )?;
    atomic_write_bytes(path, &encrypted)
}

pub fn load_xenc_file_with_edit(
    path: &Path,
    expected_project_id: &str,
    kek_edit: &[u8; 32],
) -> CryptoResult<(XencHeader, Vec<u8>)> {
    let bytes = fs::read(path)?;
    decrypt_xenc_with_edit(&bytes, expected_project_id, kek_edit)
}

/// Batch-seal a directory into `dst_dir`. Refuses to overwrite `src_dir` in place.
pub fn seal_directory(
    src_dir: &Path,
    dst_dir: &Path,
    recursive: bool,
    copy_assets: bool,
    expected_project_id: &str,
    master_pk: &X25519PublicKey,
    kek_edit: &[u8; 32],
) -> CryptoResult<SealStats> {
    if !src_dir.is_dir() {
        return Err(CryptoError::InvalidFormat(format!(
            "source directory does not exist: {}",
            src_dir.display()
        )));
    }
    let canonical_src = fs::canonicalize(src_dir)?;
    fs::create_dir_all(dst_dir)?;
    let canonical_dst = fs::canonicalize(dst_dir)?;
    if canonical_dst == canonical_src || canonical_dst.starts_with(&canonical_src) {
        return Err(CryptoError::InvalidFormat(
            "destination directory must be outside source directory".to_string(),
        ));
    }

    let mut stats = SealStats::default();
    let walker = if recursive {
        WalkDir::new(&canonical_src)
    } else {
        WalkDir::new(&canonical_src).max_depth(1)
    };

    for entry in walker.into_iter() {
        let entry = entry.map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e))?;
        let path = entry.path();
        if path.is_dir() {
            continue;
        }
        let rel = path
            .strip_prefix(&canonical_src)
            .map_err(|e| CryptoError::InvalidFormat(e.to_string()))?;
        let target = canonical_dst.join(rel);

        let file_name = path.file_name().and_then(|s| s.to_str()).unwrap_or("");
        if file_name.starts_with(".xal_") && file_name.ends_with(".tmp") {
            continue;
        }

        let is_xenc = path
            .extension()
            .and_then(|s| s.to_str())
            .map(|s| s.eq_ignore_ascii_case(XENC_EXTENSION))
            .unwrap_or(false);

        if is_xenc {
            let raw = fs::read(path)?;
            let header = read_xenc_header_bytes(&raw)?;
            if header.project_id != expected_project_id {
                return Err(CryptoError::ProjectMismatch {
                    expected: expected_project_id.to_string(),
                    actual: header.project_id,
                });
            }
            if header.sealed {
                atomic_write_bytes(&target, &raw)?;
                stats.skipped_already_sealed += 1;
            } else {
                let sealed = seal_xenc_bytes(&raw, expected_project_id, master_pk, kek_edit)?;
                atomic_write_bytes(&target, &sealed)?;
                stats.sealed_files += 1;
            }
        } else if copy_assets {
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::copy(path, &target)?;
            stats.copied_assets += 1;
        }
    }

    Ok(stats)
}
