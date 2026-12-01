mod keystore;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{OnceLock, RwLock};

use chrono::Utc;
use ed25519_dalek::VerifyingKey;
use pyo3::create_exception;
use pyo3::exceptions::PyException;
use pyo3::prelude::*;
use pyo3::types::PyDict;
use x25519_dalek::PublicKey as X25519PublicKey;
use zeroize::Zeroizing;

use xal_crypto_core::{
    check_and_advance_clock, decode_b64, decode_fixed_32, encode_b64, load_xenc_file_with_edit,
    parse_master_public_key, parse_sign_verifying_key, read_xenc_header_from_file, save_xenc_file,
    seal_directory as core_seal_directory, unlock_license_bytes, verify_license_envelope,
    CryptoError, LicenseEnvelope, LicenseMeta, XencMeta,
};

include!(concat!(env!("OUT_DIR"), "/embedded_keys.rs"));

create_exception!(xal_crypto, XalCryptoError, PyException);
create_exception!(xal_crypto, NotUnlockedError, XalCryptoError);
create_exception!(xal_crypto, InvalidLicenseError, XalCryptoError);
create_exception!(xal_crypto, LicenseExpiredError, XalCryptoError);
create_exception!(xal_crypto, ClockTamperedError, XalCryptoError);
create_exception!(xal_crypto, InvalidPassphraseError, XalCryptoError);
create_exception!(xal_crypto, ProjectMismatchError, XalCryptoError);
create_exception!(xal_crypto, FileSealedError, XalCryptoError);
create_exception!(xal_crypto, IntegrityError, XalCryptoError);

struct KeyConfig {
    master_kid: String,
    master_pk: X25519PublicKey,
    sign_kid: String,
    sign_pk: VerifyingKey,
}

struct ActiveSession {
    meta: LicenseMeta,
    kek_edit: Zeroizing<[u8; 32]>,
}

struct RuntimeState {
    keys: Option<KeyConfig>,
    session: Option<ActiveSession>,
    security_dir_override: Option<PathBuf>,
}

static STATE: OnceLock<RwLock<RuntimeState>> = OnceLock::new();

fn state() -> &'static RwLock<RuntimeState> {
    STATE.get_or_init(|| {
        let keys = if !EMBEDDED_MASTER_PK_B64.is_empty() && !EMBEDDED_SIGN_PK_B64.is_empty() {
            let master_pk = parse_master_public_key(EMBEDDED_MASTER_PK_B64).ok();
            let sign_pk = parse_sign_verifying_key(EMBEDDED_SIGN_PK_B64).ok();
            match (master_pk, sign_pk) {
                (Some(mpk), Some(spk)) => Some(KeyConfig {
                    master_kid: EMBEDDED_MASTER_KID.to_string(),
                    master_pk: mpk,
                    sign_kid: EMBEDDED_SIGN_KID.to_string(),
                    sign_pk: spk,
                }),
                _ => None,
            }
        } else {
            None
        };
        RwLock::new(RuntimeState {
            keys,
            session: None,
            security_dir_override: None,
        })
    })
}

fn map_err(err: CryptoError) -> PyErr {
    match err {
        CryptoError::NotUnlocked => NotUnlockedError::new_err(err.to_string()),
        CryptoError::InvalidSignature(_) | CryptoError::InvalidFormat(_) => {
            InvalidLicenseError::new_err(err.to_string())
        }
        CryptoError::LicenseExpired { .. } => LicenseExpiredError::new_err(err.to_string()),
        CryptoError::ClockTampered { .. } => ClockTamperedError::new_err(err.to_string()),
        CryptoError::InvalidPassphrase => InvalidPassphraseError::new_err(err.to_string()),
        CryptoError::ProjectMismatch { .. } => ProjectMismatchError::new_err(err.to_string()),
        CryptoError::FileSealed { .. } => FileSealedError::new_err(err.to_string()),
        CryptoError::IntegrityError(_) => IntegrityError::new_err(err.to_string()),
        other => XalCryptoError::new_err(other.to_string()),
    }
}

fn meta_to_pydict<'py>(py: Python<'py>, meta: &LicenseMeta) -> PyResult<Bound<'py, PyDict>> {
    let d = PyDict::new(py);
    d.set_item("license_id", &meta.license_id)?;
    d.set_item("project_id", &meta.project_id)?;
    d.set_item("org_name", &meta.org_name)?;
    d.set_item("master_kid", &meta.master_kid)?;
    d.set_item("issued_at", &meta.issued_at)?;
    d.set_item("expires_at", &meta.expires_at)?;
    d.set_item("allow_seal", meta.allow_seal)?;
    Ok(d)
}

fn security_dir_and_keyring(guard: &RuntimeState) -> (PathBuf, bool) {
    match &guard.security_dir_override {
        Some(dir) => (dir.clone(), false),
        None => (keystore::default_security_dir(), true),
    }
}

#[pyfunction]
fn is_production_build() -> bool {
    IS_PRODUCTION_BUILD
}

#[pyfunction]
fn is_unlocked() -> PyResult<bool> {
    let guard = state()
        .read()
        .map_err(|_| XalCryptoError::new_err("state lock poisoned"))?;
    Ok(guard.session.is_some())
}

#[pyfunction]
fn get_session_info<'py>(py: Python<'py>) -> PyResult<Option<Bound<'py, PyDict>>> {
    let guard = state()
        .read()
        .map_err(|_| XalCryptoError::new_err("state lock poisoned"))?;
    match &guard.session {
        Some(sess) => Ok(Some(meta_to_pydict(py, &sess.meta)?)),
        None => Ok(None),
    }
}

#[pyfunction]
#[pyo3(signature = (xlic_path, passphrase, remember=false))]
fn unlock_with_license<'py>(
    py: Python<'py>,
    xlic_path: &str,
    passphrase: &str,
    remember: bool,
) -> PyResult<Bound<'py, PyDict>> {
    let xlic_bytes = fs::read(Path::new(xlic_path))
        .map_err(|e| InvalidLicenseError::new_err(format!("failed to read license: {e}")))?;

    let mut guard = state()
        .write()
        .map_err(|_| XalCryptoError::new_err("state lock poisoned"))?;
    let keys = guard.keys.as_ref().ok_or_else(|| {
        XalCryptoError::new_err("embedded public keys are not configured in this build")
    })?;

    let (sec_dir, use_keyring) = security_dir_and_keyring(&guard);
    let clock_path = sec_dir.join("clock.dat");
    let now = Utc::now();
    check_and_advance_clock(&clock_path, &keys.sign_pk, now).map_err(map_err)?;

    let envelope: LicenseEnvelope = serde_json::from_slice(&xlic_bytes)
        .map_err(|e| InvalidLicenseError::new_err(format!("invalid license JSON: {e}")))?;
    if !keys.sign_kid.is_empty() && envelope.sign_kid != keys.sign_kid {
        return Err(InvalidLicenseError::new_err(format!(
            "license sign_kid '{}' does not match build sign_kid '{}'",
            envelope.sign_kid, keys.sign_kid
        )));
    }

    let unlocked = unlock_license_bytes(&xlic_bytes, passphrase, &keys.sign_pk, now)
        .map_err(map_err)?;

    if unlocked.meta.master_kid != keys.master_kid {
        return Err(InvalidLicenseError::new_err(format!(
            "license master_kid '{}' does not match build master_kid '{}'",
            unlocked.meta.master_kid, keys.master_kid
        )));
    }

    if remember {
        let blob = keystore::RememberedBlob {
            xlic_b64: encode_b64(&xlic_bytes),
            kek_b64: encode_b64(&*unlocked.kek_edit),
        };
        let sign_pk_bytes = keys.sign_pk.to_bytes();
        keystore::save_remembered_session(&sec_dir, use_keyring, &sign_pk_bytes, &blob)
            .map_err(map_err)?;
    }

    let info = meta_to_pydict(py, &unlocked.meta)?;
    guard.session = Some(ActiveSession {
        meta: unlocked.meta,
        kek_edit: unlocked.kek_edit,
    });
    Ok(info)
}

#[pyfunction]
fn try_auto_unlock<'py>(py: Python<'py>) -> PyResult<Option<Bound<'py, PyDict>>> {
    let mut guard = state()
        .write()
        .map_err(|_| XalCryptoError::new_err("state lock poisoned"))?;
    let Some(keys) = guard.keys.as_ref() else {
        return Ok(None);
    };
    let (sec_dir, use_keyring) = security_dir_and_keyring(&guard);
    let sign_pk_bytes = keys.sign_pk.to_bytes();
    let Some(blob) =
        keystore::load_remembered_session(&sec_dir, use_keyring, &sign_pk_bytes).map_err(map_err)?
    else {
        return Ok(None);
    };

    let clock_path = sec_dir.join("clock.dat");
    let now = Utc::now();
    check_and_advance_clock(&clock_path, &keys.sign_pk, now).map_err(map_err)?;

    let xlic_bytes = decode_b64(&blob.xlic_b64).map_err(map_err)?;
    let envelope: LicenseEnvelope =
        serde_json::from_slice(&xlic_bytes).map_err(|e| InvalidLicenseError::new_err(e.to_string()))?;
    let payload = verify_license_envelope(&envelope, &keys.sign_pk, now).map_err(map_err)?;

    if payload.master_kid != keys.master_kid {
        return Ok(None);
    }

    let kek_arr = Zeroizing::new(decode_fixed_32(&blob.kek_b64, "remembered KEK").map_err(map_err)?);
    let meta = LicenseMeta {
        license_id: payload.license_id,
        project_id: payload.project_id,
        org_name: payload.org_name,
        master_kid: payload.master_kid,
        issued_at: payload.issued_at,
        expires_at: payload.expires_at,
        allow_seal: payload.permissions.allow_seal,
    };
    let info = meta_to_pydict(py, &meta)?;
    guard.session = Some(ActiveSession {
        meta,
        kek_edit: kek_arr,
    });
    Ok(Some(info))
}

#[pyfunction]
#[pyo3(signature = (clear_remembered=false))]
fn lock(clear_remembered: bool) -> PyResult<()> {
    let mut guard = state()
        .write()
        .map_err(|_| XalCryptoError::new_err("state lock poisoned"))?;
    guard.session = None;
    if clear_remembered {
        let (sec_dir, use_keyring) = security_dir_and_keyring(&guard);
        keystore::clear_remembered_session(&sec_dir, use_keyring);
    }
    Ok(())
}

#[pyfunction]
fn read_meta<'py>(py: Python<'py>, xenc_path: &str) -> PyResult<Bound<'py, PyDict>> {
    let hdr = read_xenc_header_from_file(Path::new(xenc_path)).map_err(map_err)?;
    let d = PyDict::new(py);
    d.set_item("project_id", hdr.project_id)?;
    d.set_item("master_kid", hdr.master_kid)?;
    d.set_item("sealed", hdr.sealed)?;
    if let Some(meta) = hdr.meta {
        d.set_item("annotated", meta.annotated)?;
        d.set_item("checked", meta.checked)?;
        d.set_item("shapes", meta.shapes)?;
    } else {
        d.set_item("annotated", false)?;
        d.set_item("checked", false)?;
        d.set_item("shapes", 0u32)?;
    }
    Ok(d)
}

#[pyfunction]
fn load_label_json(xenc_path: &str) -> PyResult<String> {
    let guard = state()
        .read()
        .map_err(|_| XalCryptoError::new_err("state lock poisoned"))?;
    let sess = guard
        .session
        .as_ref()
        .ok_or_else(|| NotUnlockedError::new_err("No active project license is unlocked"))?;
    let (_, plain) =
        load_xenc_file_with_edit(Path::new(xenc_path), &sess.meta.project_id, &sess.kek_edit)
            .map_err(map_err)?;
    String::from_utf8(plain)
        .map_err(|e| IntegrityError::new_err(format!("decrypted payload is not valid UTF-8: {e}")))
}

#[pyfunction]
#[pyo3(signature = (xenc_path, json_str, annotated=false, checked=false, shapes=0))]
fn save_label_json(
    xenc_path: &str,
    json_str: &str,
    annotated: bool,
    checked: bool,
    shapes: u32,
) -> PyResult<()> {
    let guard = state()
        .read()
        .map_err(|_| XalCryptoError::new_err("state lock poisoned"))?;
    let keys = guard.keys.as_ref().ok_or_else(|| {
        XalCryptoError::new_err("embedded public keys are not configured in this build")
    })?;
    let sess = guard
        .session
        .as_ref()
        .ok_or_else(|| NotUnlockedError::new_err("No active project license is unlocked"))?;

    let (sec_dir, _) = security_dir_and_keyring(&guard);
    let clock_path = sec_dir.join("clock.dat");
    check_and_advance_clock(&clock_path, &keys.sign_pk, Utc::now()).map_err(map_err)?;

    let meta = XencMeta {
        annotated,
        checked,
        shapes,
    };
    save_xenc_file(
        Path::new(xenc_path),
        json_str.as_bytes(),
        Some(meta),
        &sess.meta.project_id,
        &keys.master_kid,
        &keys.master_pk,
        &sess.kek_edit,
    )
    .map_err(map_err)
}

#[pyfunction]
#[pyo3(signature = (src_dir, dst_dir, recursive=true, copy_assets=true))]
fn seal_directory<'py>(
    py: Python<'py>,
    src_dir: &str,
    dst_dir: &str,
    recursive: bool,
    copy_assets: bool,
) -> PyResult<Bound<'py, PyDict>> {
    let guard = state()
        .read()
        .map_err(|_| XalCryptoError::new_err("state lock poisoned"))?;
    let keys = guard.keys.as_ref().ok_or_else(|| {
        XalCryptoError::new_err("embedded public keys are not configured in this build")
    })?;
    let sess = guard
        .session
        .as_ref()
        .ok_or_else(|| NotUnlockedError::new_err("No active project license is unlocked"))?;
    if !sess.meta.allow_seal {
        return Err(InvalidLicenseError::new_err(
            "Current project license does not permit sealing",
        ));
    }

    let stats = core_seal_directory(
        Path::new(src_dir),
        Path::new(dst_dir),
        recursive,
        copy_assets,
        &sess.meta.project_id,
        &keys.master_pk,
        &sess.kek_edit,
    )
    .map_err(map_err)?;

    let d = PyDict::new(py);
    d.set_item("sealed_files", stats.sealed_files)?;
    d.set_item("copied_assets", stats.copied_assets)?;
    d.set_item("skipped_already_sealed", stats.skipped_already_sealed)?;
    Ok(d)
}

#[cfg(not(feature = "production"))]
#[pyfunction]
#[pyo3(signature = (master_kid, master_pk_b64, sign_kid, sign_pk_b64, security_dir=None))]
fn configure_for_test(
    master_kid: &str,
    master_pk_b64: &str,
    sign_kid: &str,
    sign_pk_b64: &str,
    security_dir: Option<&str>,
) -> PyResult<()> {
    let master_pk = parse_master_public_key(master_pk_b64).map_err(map_err)?;
    let sign_pk = parse_sign_verifying_key(sign_pk_b64).map_err(map_err)?;
    let mut guard = state()
        .write()
        .map_err(|_| XalCryptoError::new_err("state lock poisoned"))?;
    guard.keys = Some(KeyConfig {
        master_kid: master_kid.to_string(),
        master_pk,
        sign_kid: sign_kid.to_string(),
        sign_pk,
    });
    guard.session = None;
    guard.security_dir_override = security_dir.map(PathBuf::from);
    Ok(())
}

#[pymodule]
fn xal_crypto(py: Python<'_>, m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add("XalCryptoError", py.get_type::<XalCryptoError>())?;
    m.add("NotUnlockedError", py.get_type::<NotUnlockedError>())?;
    m.add("InvalidLicenseError", py.get_type::<InvalidLicenseError>())?;
    m.add("LicenseExpiredError", py.get_type::<LicenseExpiredError>())?;
    m.add("ClockTamperedError", py.get_type::<ClockTamperedError>())?;
    m.add("InvalidPassphraseError", py.get_type::<InvalidPassphraseError>())?;
    m.add("ProjectMismatchError", py.get_type::<ProjectMismatchError>())?;
    m.add("FileSealedError", py.get_type::<FileSealedError>())?;
    m.add("IntegrityError", py.get_type::<IntegrityError>())?;

    m.add_function(wrap_pyfunction!(is_production_build, m)?)?;
    m.add_function(wrap_pyfunction!(is_unlocked, m)?)?;
    m.add_function(wrap_pyfunction!(get_session_info, m)?)?;
    m.add_function(wrap_pyfunction!(unlock_with_license, m)?)?;
    m.add_function(wrap_pyfunction!(try_auto_unlock, m)?)?;
    m.add_function(wrap_pyfunction!(lock, m)?)?;
    m.add_function(wrap_pyfunction!(read_meta, m)?)?;
    m.add_function(wrap_pyfunction!(load_label_json, m)?)?;
    m.add_function(wrap_pyfunction!(save_label_json, m)?)?;
    m.add_function(wrap_pyfunction!(seal_directory, m)?)?;

    #[cfg(not(feature = "production"))]
    m.add_function(wrap_pyfunction!(configure_for_test, m)?)?;

    Ok(())
}
