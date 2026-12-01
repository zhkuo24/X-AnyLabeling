use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use anyhow::{anyhow, bail, Context, Result};
use chrono::{DateTime, NaiveDate, TimeZone, Utc};
use clap::{Parser, Subcommand};
use rayon::prelude::*;
use walkdir::WalkDir;
use x25519_dalek::StaticSecret;

use xal_crypto_core::atomic_fs::atomic_write_bytes;
use xal_crypto_core::{
    decrypt_xenc_with_master, generate_master_keypair, generate_sign_keypair, issue_license,
    parse_master_secret_key, parse_sign_signing_key, read_xenc_header_from_file,
    write_restricted_file, IssueLicenseOptions, MasterSecretKeyFile, SignSecretKeyFile,
    XENC_EXTENSION,
};

#[derive(Parser)]
#[command(
    name = "xal-admin",
    about = "Offline key management, project licensing, and unified batch decryption for X-AnyLabeling"
)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Initialize company master (X25519) and signing (Ed25519) keypairs
    Init {
        #[arg(long)]
        out_dir: PathBuf,
        #[arg(long, default_value = "master-2026")]
        master_kid: String,
        #[arg(long, default_value = "sign-2026")]
        sign_kid: String,
        #[arg(long, default_value_t = false)]
        force: bool,
    },
    /// Issue a signed project license (*.xlic) encrypted with a project passphrase
    Issue {
        #[arg(long)]
        sign_key: PathBuf,
        #[arg(long)]
        master_kid: String,
        #[arg(long)]
        project: String,
        #[arg(long)]
        org: String,
        /// Expiry date (YYYY-MM-DD or RFC3339 timestamp)
        #[arg(long)]
        expires: String,
        #[arg(long)]
        out: PathBuf,
        #[arg(long, default_value_t = false)]
        no_seal: bool,
        /// Read passphrase from this environment variable instead of interactive prompt
        #[arg(long)]
        passphrase_env: Option<String>,
        /// Read passphrase from stdin (single line) instead of interactive prompt
        #[arg(long, default_value_t = false)]
        passphrase_stdin: bool,
        /// Use low-memory Argon2id parameters (for automated tests only)
        #[arg(long, hide = true, default_value_t = false)]
        fast_kdf_for_test: bool,
    },
    /// Unified batch decryption of *.xenc files using company master private key(s)
    Decrypt {
        /// Path to a master *.key file or a directory containing master *.key files
        #[arg(long)]
        master_keys: PathBuf,
        /// Input .xenc file or directory
        #[arg(long)]
        input: PathBuf,
        /// Output .json file or directory
        #[arg(long)]
        output: PathBuf,
        /// Copy non-.xenc assets (e.g. images) to output directory when decrypting a directory
        #[arg(long, default_value_t = false)]
        copy_assets: bool,
        /// Number of parallel worker threads
        #[arg(long)]
        workers: Option<usize>,
    },
    /// Inspect .xenc header metadata without decrypting
    Inspect {
        #[arg(long)]
        input: PathBuf,
    },
}

fn parse_expiry(input: &str) -> Result<DateTime<Utc>> {
    if let Ok(dt) = DateTime::parse_from_rfc3339(input) {
        return Ok(dt.with_timezone(&Utc));
    }
    if let Ok(date) = NaiveDate::parse_from_str(input, "%Y-%m-%d") {
        let naive_dt = date
            .and_hms_opt(23, 59, 59)
            .ok_or_else(|| anyhow!("invalid date"))?;
        return Ok(Utc.from_utc_datetime(&naive_dt));
    }
    bail!("Invalid --expires value '{input}': expected YYYY-MM-DD or RFC3339 timestamp");
}

fn read_passphrase(env_var: Option<&str>, from_stdin: bool) -> Result<String> {
    if let Some(var) = env_var {
        let val = std::env::var(var)
            .with_context(|| format!("environment variable '{var}' is not set"))?;
        if val.is_empty() {
            bail!("Passphrase from '{var}' must not be empty");
        }
        return Ok(val);
    }
    if from_stdin {
        let mut buf = String::new();
        io::stdin().read_to_string(&mut buf)?;
        let pass = buf.trim_end_matches(&['\r', '\n'][..]).to_string();
        if pass.is_empty() {
            bail!("Passphrase from stdin must not be empty");
        }
        return Ok(pass);
    }
    let p1 = rpassword::prompt_password("Enter project passphrase: ")?;
    if p1.len() < 8 {
        bail!("Passphrase must be at least 8 characters long");
    }
    let p2 = rpassword::prompt_password("Confirm project passphrase: ")?;
    if p1 != p2 {
        bail!("Passphrases do not match");
    }
    Ok(p1)
}

fn load_master_keys(path: &Path) -> Result<HashMap<String, String>> {
    let mut keys = HashMap::new();
    let mut load_one = |file: &Path| -> Result<()> {
        let raw = fs::read_to_string(file)
            .with_context(|| format!("failed to read key file {}", file.display()))?;
        if let Ok(sk) = serde_json::from_str::<MasterSecretKeyFile>(&raw) {
            if sk.format == "xal-master-secret-v1" {
                // Validate secret decodes cleanly
                let _ = parse_master_secret_key(&sk.secret_b64)?;
                keys.insert(sk.master_kid, sk.secret_b64);
            }
        }
        Ok(())
    };

    if path.is_file() {
        load_one(path)?;
    } else if path.is_dir() {
        for entry in fs::read_dir(path)? {
            let entry = entry?;
            let p = entry.path();
            if p.is_file()
                && p.extension()
                    .and_then(|s| s.to_str())
                    .map(|s| s.eq_ignore_ascii_case("key"))
                    .unwrap_or(false)
            {
                load_one(&p)?;
            }
        }
    } else {
        bail!("--master-keys path does not exist: {}", path.display());
    }

    if keys.is_empty() {
        bail!("No valid master secret keys found at {}", path.display());
    }
    Ok(keys)
}

fn is_xenc(path: &Path) -> bool {
    path.extension()
        .and_then(|s| s.to_str())
        .map(|s| s.eq_ignore_ascii_case(XENC_EXTENSION))
        .unwrap_or(false)
}

fn cmd_init(out_dir: &Path, master_kid: &str, sign_kid: &str, force: bool) -> Result<()> {
    fs::create_dir_all(out_dir)?;
    let master_sk_path = out_dir.join(format!("{master_kid}.key"));
    let master_pk_path = out_dir.join(format!("{master_kid}.pub"));
    let sign_sk_path = out_dir.join(format!("{sign_kid}.key"));
    let sign_pk_path = out_dir.join(format!("{sign_kid}.pub"));

    if !force {
        for p in [&master_sk_path, &master_pk_path, &sign_sk_path, &sign_pk_path] {
            if p.exists() {
                bail!(
                    "Refusing to overwrite existing key file {} (pass --force to override)",
                    p.display()
                );
            }
        }
    }

    let (master_sk, master_pk) = generate_master_keypair(master_kid);
    let (sign_sk, sign_pk) = generate_sign_keypair(sign_kid);

    write_restricted_file(
        &master_sk_path,
        &serde_json::to_vec_pretty(&master_sk)?,
    )?;
    fs::write(&master_pk_path, serde_json::to_vec_pretty(&master_pk)?)?;
    write_restricted_file(&sign_sk_path, &serde_json::to_vec_pretty(&sign_sk)?)?;
    fs::write(&sign_pk_path, serde_json::to_vec_pretty(&sign_pk)?)?;

    println!("Initialized company keypairs in {}", out_dir.display());
    println!("  Master secret (KEEP OFFLINE): {}", master_sk_path.display());
    println!("  Sign secret   (KEEP OFFLINE): {}", sign_sk_path.display());
    println!("  Master public:                {}", master_pk_path.display());
    println!("  Sign public:                  {}", sign_pk_path.display());
    println!();
    println!("CI / Secure Build environment variables (public keys only):");
    println!("  XAL_MASTER_KID={}", master_pk.master_kid);
    println!("  XAL_MASTER_PK_B64={}", master_pk.public_b64);
    println!("  XAL_SIGN_KID={}", sign_pk.sign_kid);
    println!("  XAL_SIGN_PK_B64={}", sign_pk.public_b64);
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn cmd_issue(
    sign_key: &Path,
    master_kid: &str,
    project: &str,
    org: &str,
    expires: &str,
    out: &Path,
    no_seal: bool,
    passphrase_env: Option<&str>,
    passphrase_stdin: bool,
    fast_kdf_for_test: bool,
) -> Result<()> {
    let raw = fs::read_to_string(sign_key)
        .with_context(|| format!("failed to read sign key {}", sign_key.display()))?;
    let sign_sk_file: SignSecretKeyFile = serde_json::from_str(&raw)?;
    if sign_sk_file.format != "xal-sign-secret-v1" {
        bail!("Invalid sign secret key format: {}", sign_sk_file.format);
    }
    let sign_sk = parse_sign_signing_key(&sign_sk_file.secret_b64)?;
    let expires_at = parse_expiry(expires)?;
    let passphrase = read_passphrase(passphrase_env, passphrase_stdin)?;

    let mut opts = IssueLicenseOptions::default_production(
        sign_sk_file.sign_kid,
        master_kid.to_string(),
        project.to_string(),
        org.to_string(),
        expires_at,
    );
    opts.allow_seal = !no_seal;
    if fast_kdf_for_test {
        opts.m_cost = 1024;
        opts.t_cost = 1;
        opts.p_cost = 1;
    }

    let (envelope, _kek) = issue_license(&sign_sk, &passphrase, &opts)?;
    let serialized = serde_json::to_vec_pretty(&envelope)?;
    atomic_write_bytes(out, &serialized)?;

    println!("Issued license: {}", out.display());
    println!("  Project:  {project}");
    println!("  Org:      {org}");
    println!("  Expires:  {}", expires_at.to_rfc3339());
    println!("  AllowSeal: {}", opts.allow_seal);
    Ok(())
}

fn cmd_decrypt(
    master_keys_path: &Path,
    input: &Path,
    output: &Path,
    copy_assets: bool,
    workers: Option<usize>,
) -> Result<()> {
    let key_map = load_master_keys(master_keys_path)?;
    let lookup = |kid: &str| -> Option<StaticSecret> {
        key_map
            .get(kid)
            .and_then(|sk_b64| parse_master_secret_key(sk_b64).ok())
    };

    if input.is_file() {
        let bytes = fs::read(input)?;
        let (_hdr, plain) = decrypt_xenc_with_master(&bytes, lookup)?;
        let target = if output.is_dir() {
            let stem = input
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("label");
            output.join(format!("{stem}.json"))
        } else {
            output.to_path_buf()
        };
        atomic_write_bytes(&target, &plain)?;
        println!("Decrypted {} -> {}", input.display(), target.display());
        return Ok(());
    }

    if !input.is_dir() {
        bail!("Input path does not exist: {}", input.display());
    }

    if let Some(n) = workers {
        let _ = rayon::ThreadPoolBuilder::new()
            .num_threads(n.max(1))
            .build_global();
    }

    fs::create_dir_all(output)?;
    let mut xenc_files = Vec::new();
    let mut asset_files = Vec::new();

    for entry in WalkDir::new(input) {
        let entry = entry?;
        let p = entry.path();
        if !p.is_file() {
            continue;
        }
        if is_xenc(p) {
            xenc_files.push(p.to_path_buf());
        } else if copy_assets {
            asset_files.push(p.to_path_buf());
        }
    }

    let decrypted_count = AtomicUsize::new(0);
    let results: Vec<Result<()>> = xenc_files
        .par_iter()
        .map(|src| {
            let rel = src.strip_prefix(input)?;
            let mut dst = output.join(rel);
            dst.set_extension("json");
            let bytes = fs::read(src)?;
            let (_hdr, plain) = decrypt_xenc_with_master(&bytes, |kid| {
                key_map
                    .get(kid)
                    .and_then(|sk_b64| parse_master_secret_key(sk_b64).ok())
            })
            .with_context(|| format!("failed to decrypt {}", src.display()))?;
            atomic_write_bytes(&dst, &plain)?;
            decrypted_count.fetch_add(1, Ordering::Relaxed);
            Ok(())
        })
        .collect();

    for res in results {
        res?;
    }

    let mut copied = 0usize;
    for src in asset_files {
        let rel = src.strip_prefix(input)?;
        let dst = output.join(rel);
        if let Some(parent) = dst.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::copy(&src, &dst)?;
        copied += 1;
    }

    println!(
        "Unified decryption complete: {} .xenc file(s) decrypted, {} asset(s) copied -> {}",
        decrypted_count.load(Ordering::Relaxed),
        copied,
        output.display()
    );
    Ok(())
}

fn cmd_inspect(input: &Path) -> Result<()> {
    let files: Vec<PathBuf> = if input.is_file() {
        vec![input.to_path_buf()]
    } else if input.is_dir() {
        WalkDir::new(input)
            .into_iter()
            .filter_map(|e| e.ok())
            .map(|e| e.into_path())
            .filter(|p| p.is_file() && is_xenc(p))
            .collect()
    } else {
        bail!("Input path does not exist: {}", input.display());
    };

    let mut total = 0usize;
    let mut sealed = 0usize;
    let mut annotated = 0usize;
    let mut checked = 0usize;
    let mut by_project: BTreeMap<String, usize> = BTreeMap::new();
    let mut by_master_kid: BTreeMap<String, usize> = BTreeMap::new();

    for p in files {
        let hdr = read_xenc_header_from_file(&p)
            .with_context(|| format!("failed to inspect {}", p.display()))?;
        total += 1;
        if hdr.sealed {
            sealed += 1;
        }
        if let Some(meta) = hdr.meta {
            if meta.annotated {
                annotated += 1;
            }
            if meta.checked {
                checked += 1;
            }
        }
        *by_project.entry(hdr.project_id).or_insert(0) += 1;
        *by_master_kid.entry(hdr.master_kid).or_insert(0) += 1;
    }

    println!("Inspected {total} .xenc file(s):");
    println!("  Editable:  {}", total - sealed);
    println!("  Sealed:    {sealed}");
    println!("  Annotated: {annotated}");
    println!("  Checked:   {checked}");
    println!("  Projects:");
    for (proj, cnt) in by_project {
        println!("    - {proj}: {cnt}");
    }
    println!("  Master Key IDs:");
    for (kid, cnt) in by_master_kid {
        println!("    - {kid}: {cnt}");
    }
    Ok(())
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    match cli.command {
        Commands::Init {
            out_dir,
            master_kid,
            sign_kid,
            force,
        } => cmd_init(&out_dir, &master_kid, &sign_kid, force),
        Commands::Issue {
            sign_key,
            master_kid,
            project,
            org,
            expires,
            out,
            no_seal,
            passphrase_env,
            passphrase_stdin,
            fast_kdf_for_test,
        } => cmd_issue(
            &sign_key,
            &master_kid,
            &project,
            &org,
            &expires,
            &out,
            no_seal,
            passphrase_env.as_deref(),
            passphrase_stdin,
            fast_kdf_for_test,
        ),
        Commands::Decrypt {
            master_keys,
            input,
            output,
            copy_assets,
            workers,
        } => cmd_decrypt(&master_keys, &input, &output, copy_assets, workers),
        Commands::Inspect { input } => cmd_inspect(&input),
    }
}
