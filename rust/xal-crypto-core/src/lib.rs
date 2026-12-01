pub mod atomic_fs;
pub mod envelope;
pub mod error;
pub mod keys;
pub mod license;

pub use envelope::{
    decrypt_xenc_with_edit, decrypt_xenc_with_master, encrypt_xenc_bytes,
    load_xenc_file_with_edit, read_xenc_header_bytes, read_xenc_header_from_file,
    save_xenc_file, seal_directory, seal_xenc_bytes, SealStats, XencHeader, XencMeta,
    XENC_EXTENSION,
};
pub use error::{CryptoError, CryptoResult};
pub use keys::{
    decode_b64, decode_fixed_32, encode_b64, generate_master_keypair, generate_sign_keypair,
    parse_master_public_key, parse_master_secret_key, parse_sign_signing_key,
    parse_sign_verifying_key, write_restricted_file, MasterPublicKeyFile, MasterSecretKeyFile,
    SignPublicKeyFile, SignSecretKeyFile,
};
pub use license::{
    check_and_advance_clock, issue_license, unlock_license_bytes, verify_license_envelope,
    IssueLicenseOptions, LicenseEnvelope, LicenseMeta, LicensePayload, UnlockedLicense,
};

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{Duration, Utc};
    use tempfile::tempdir;

    fn fast_issue_opts(project_id: &str, expires_at: chrono::DateTime<Utc>) -> IssueLicenseOptions {
        IssueLicenseOptions {
            sign_kid: "sign-test".to_string(),
            master_kid: "master-test".to_string(),
            project_id: project_id.to_string(),
            org_name: "Test Hospital".to_string(),
            expires_at,
            allow_seal: true,
            m_cost: 1024,
            t_cost: 1,
            p_cost: 1,
        }
    }

    #[test]
    fn roundtrip_encrypt_decrypt_edit_and_master() {
        let (master_sk_file, master_pk_file) = generate_master_keypair("master-test");
        let (sign_sk_file, sign_pk_file) = generate_sign_keypair("sign-test");

        let master_pk = parse_master_public_key(&master_pk_file.public_b64).unwrap();
        let master_sk = parse_master_secret_key(&master_sk_file.secret_b64).unwrap();
        let sign_sk = parse_sign_signing_key(&sign_sk_file.secret_b64).unwrap();
        let sign_pk = parse_sign_verifying_key(&sign_pk_file.public_b64).unwrap();

        let opts = fast_issue_opts("proj-alpha", Utc::now() + Duration::days(30));
        let (lic_env, _) = issue_license(&sign_sk, "StrongPass!123", &opts).unwrap();
        let lic_bytes = serde_json::to_vec(&lic_env).unwrap();

        let unlocked =
            unlock_license_bytes(&lic_bytes, "StrongPass!123", &sign_pk, Utc::now()).unwrap();
        assert_eq!(unlocked.meta.project_id, "proj-alpha");

        let sample_json = br#"{"version":"4.0.0","shapes":[{"label":"\u6591\u5757","points":[[10,20],[30,40]]}],"checked":true}"#;
        let meta = XencMeta {
            annotated: true,
            checked: true,
            shapes: 1,
        };
        let xenc = encrypt_xenc_bytes(
            sample_json,
            Some(meta.clone()),
            "proj-alpha",
            "master-test",
            &master_pk,
            Some(&*unlocked.kek_edit),
        )
        .unwrap();

        // Header-only read
        let hdr = read_xenc_header_bytes(&xenc).unwrap();
        assert_eq!(hdr.project_id, "proj-alpha");
        assert!(!hdr.sealed);
        assert_eq!(hdr.meta, Some(meta));

        // Edit-key decryption
        let (_, plain_edit) =
            decrypt_xenc_with_edit(&xenc, "proj-alpha", &*unlocked.kek_edit).unwrap();
        assert_eq!(plain_edit, sample_json);

        // Master-key decryption
        let (_, plain_master) = decrypt_xenc_with_master(&xenc, |kid| {
            if kid == "master-test" {
                Some(parse_master_secret_key(&master_sk_file.secret_b64).unwrap())
            } else {
                None
            }
        })
        .unwrap();
        assert_eq!(plain_master, sample_json);
        let _ = master_sk;
    }

    #[test]
    fn tamper_header_and_ciphertext_rejected() {
        let (master_sk_file, master_pk_file) = generate_master_keypair("master-test");
        let master_pk = parse_master_public_key(&master_pk_file.public_b64).unwrap();
        let kek = [7u8; 32];
        let xenc = encrypt_xenc_bytes(
            br#"{"shapes":[],"checked":false}"#,
            Some(XencMeta {
                annotated: false,
                checked: false,
                shapes: 0,
            }),
            "proj-tamper",
            "master-test",
            &master_pk,
            Some(&kek),
        )
        .unwrap();

        // Tamper ciphertext last byte
        let mut tampered_ct = xenc.clone();
        let last = tampered_ct.len() - 1;
        tampered_ct[last] ^= 0x01;
        assert!(matches!(
            decrypt_xenc_with_edit(&tampered_ct, "proj-tamper", &kek),
            Err(CryptoError::IntegrityError(_))
        ));
        assert!(matches!(
            decrypt_xenc_with_master(&tampered_ct, |_| Some(
                parse_master_secret_key(&master_sk_file.secret_b64).unwrap()
            )),
            Err(CryptoError::IntegrityError(_))
        ));

        // Tamper checked:false -> checked:true inside JSON header (AAD protection)
        let mut tampered_hdr = xenc.clone();
        let needle = b"\"checked\":false";
        if let Some(pos) = tampered_hdr
            .windows(needle.len())
            .position(|w| w == needle)
        {
            tampered_hdr[pos..pos + needle.len()].copy_from_slice(b"\"checked\": true");
        }
        assert!(matches!(
            decrypt_xenc_with_edit(&tampered_hdr, "proj-tamper", &kek),
            Err(CryptoError::IntegrityError(_))
        ));
    }

    #[test]
    fn cross_project_isolation_and_sealing() {
        let (master_sk_file, master_pk_file) = generate_master_keypair("master-test");
        let master_pk = parse_master_public_key(&master_pk_file.public_b64).unwrap();
        let kek_a = [1u8; 32];
        let kek_b = [2u8; 32];

        let xenc_a = encrypt_xenc_bytes(
            br#"{"project":"A"}"#,
            None,
            "proj-A",
            "master-test",
            &master_pk,
            Some(&kek_a),
        )
        .unwrap();

        // Project B cannot decrypt Project A
        assert!(matches!(
            decrypt_xenc_with_edit(&xenc_a, "proj-B", &kek_b),
            Err(CryptoError::ProjectMismatch { .. })
        ));

        // Seal strips edit slot and rotates DEK
        let sealed = seal_xenc_bytes(&xenc_a, "proj-A", &master_pk, &kek_a).unwrap();
        let hdr = read_xenc_header_bytes(&sealed).unwrap();
        assert!(hdr.sealed);
        assert!(hdr.slots.edit.is_none());

        // Project A can no longer open sealed file
        assert!(matches!(
            decrypt_xenc_with_edit(&sealed, "proj-A", &kek_a),
            Err(CryptoError::FileSealed { .. })
        ));

        // Master key still decrypts sealed file cleanly
        let (_, plain) = decrypt_xenc_with_master(&sealed, |_| {
            Some(parse_master_secret_key(&master_sk_file.secret_b64).unwrap())
        })
        .unwrap();
        assert_eq!(plain, br#"{"project":"A"}"#);
    }

    #[test]
    fn license_signature_expiry_passphrase_and_clock_guard() {
        let (sign_sk_file, sign_pk_file) = generate_sign_keypair("sign-test");
        let sign_sk = parse_sign_signing_key(&sign_sk_file.secret_b64).unwrap();
        let sign_pk = parse_sign_verifying_key(&sign_pk_file.public_b64).unwrap();

        // Wrong passphrase
        let opts = fast_issue_opts("proj-lic", Utc::now() + Duration::days(10));
        let (env, _) = issue_license(&sign_sk, "CorrectPass", &opts).unwrap();
        let bytes = serde_json::to_vec(&env).unwrap();
        assert!(matches!(
            unlock_license_bytes(&bytes, "WrongPass", &sign_pk, Utc::now()),
            Err(CryptoError::InvalidPassphrase)
        ));

        // Tampered signature
        let mut bad_env = env.clone();
        bad_env.payload_b64.push('A');
        let bad_bytes = serde_json::to_vec(&bad_env).unwrap();
        assert!(matches!(
            unlock_license_bytes(&bad_bytes, "CorrectPass", &sign_pk, Utc::now()),
            Err(CryptoError::InvalidSignature(_) | CryptoError::InvalidFormat(_))
        ));

        // Expired license
        let expired_opts = fast_issue_opts("proj-exp", Utc::now() - Duration::hours(1));
        let (exp_env, _) = issue_license(&sign_sk, "CorrectPass", &expired_opts).unwrap();
        let exp_bytes = serde_json::to_vec(&exp_env).unwrap();
        assert!(matches!(
            unlock_license_bytes(&exp_bytes, "CorrectPass", &sign_pk, Utc::now()),
            Err(CryptoError::LicenseExpired { .. })
        ));

        // Clock rollback guard
        let dir = tempdir().unwrap();
        let clock_path = dir.path().join("clock.dat");
        let t0 = Utc::now();
        check_and_advance_clock(&clock_path, &sign_pk, t0).unwrap();
        // Slight jitter within tolerance OK
        check_and_advance_clock(&clock_path, &sign_pk, t0 - Duration::minutes(10)).unwrap();
        // Rollback > 1h rejected
        assert!(matches!(
            check_and_advance_clock(&clock_path, &sign_pk, t0 - Duration::hours(3)),
            Err(CryptoError::ClockTampered { .. })
        ));
    }

    #[test]
    fn seal_directory_roundtrip() {
        let (master_sk_file, master_pk_file) = generate_master_keypair("master-test");
        let master_pk = parse_master_public_key(&master_pk_file.public_b64).unwrap();
        let kek = [9u8; 32];

        let tmp = tempdir().unwrap();
        let src = tmp.path().join("work");
        let dst = tmp.path().join("delivery");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("img1.png"), b"fake-png").unwrap();
        save_xenc_file(
            &src.join("img1.xenc"),
            br#"{"imagePath":"img1.png","shapes":[]}"#,
            Some(XencMeta {
                annotated: false,
                checked: false,
                shapes: 0,
            }),
            "proj-dir",
            "master-test",
            &master_pk,
            &kek,
        )
        .unwrap();

        let stats =
            seal_directory(&src, &dst, true, true, "proj-dir", &master_pk, &kek).unwrap();
        assert_eq!(stats.sealed_files, 1);
        assert_eq!(stats.copied_assets, 1);
        assert!(dst.join("img1.png").exists());

        // Original work file still editable
        let (_, plain_work) = load_xenc_file_with_edit(&src.join("img1.xenc"), "proj-dir", &kek).unwrap();
        assert_eq!(plain_work, br#"{"imagePath":"img1.png","shapes":[]}"#);

        // Sealed delivery file locked for client, readable by master
        assert!(matches!(
            load_xenc_file_with_edit(&dst.join("img1.xenc"), "proj-dir", &kek),
            Err(CryptoError::FileSealed { .. })
        ));
        let sealed_bytes = std::fs::read(dst.join("img1.xenc")).unwrap();
        let (_, plain_master) = decrypt_xenc_with_master(&sealed_bytes, |_| {
            Some(parse_master_secret_key(&master_sk_file.secret_b64).unwrap())
        })
        .unwrap();
        assert_eq!(plain_master, br#"{"imagePath":"img1.png","shapes":[]}"#);
    }
}
