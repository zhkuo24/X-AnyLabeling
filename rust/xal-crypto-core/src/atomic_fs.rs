use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use rand::RngCore;

use crate::error::CryptoResult;

fn temp_path_for(target: &Path) -> PathBuf {
    let mut suffix_bytes = [0u8; 8];
    rand::rngs::OsRng.fill_bytes(&mut suffix_bytes);
    let suffix = hex_encode(&suffix_bytes);
    let parent = target.parent().unwrap_or_else(|| Path::new("."));
    parent.join(format!(".xal_{suffix}.tmp"))
}

fn hex_encode(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut s, "{b:02x}");
    }
    s
}

/// Atomically write ciphertext bytes to `target` without ever writing plaintext
/// to disk. Uses temp file in the same directory + fsync + replace.
pub fn atomic_write_bytes(target: &Path, data: &[u8]) -> CryptoResult<()> {
    if let Some(parent) = target.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }

    let tmp_path = temp_path_for(target);
    let write_res = (|| -> CryptoResult<()> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)?;
        file.write_all(data)?;
        file.sync_all()?;
        drop(file);
        replace_file(&tmp_path, target)?;
        Ok(())
    })();

    if write_res.is_err() {
        let _ = fs::remove_file(&tmp_path);
    }
    write_res
}

#[cfg(not(windows))]
fn replace_file(src: &Path, dst: &Path) -> std::io::Result<()> {
    fs::rename(src, dst)
}

#[cfg(windows)]
fn replace_file(src: &Path, dst: &Path) -> std::io::Result<()> {
    // On Windows, fs::rename fails if dst already exists on some filesystems
    // unless MoveFileExW(MOVEFILE_REPLACE_EXISTING) is used or dst is replaced.
    // std::fs::rename in modern Rust calls MoveFileExW(MOVEFILE_REPLACE_EXISTING),
    // so try rename first and fall back to remove+rename if needed.
    match fs::rename(src, dst) {
        Ok(()) => Ok(()),
        Err(err) if dst.exists() => {
            fs::remove_file(dst)?;
            fs::rename(src, dst).map_err(|_| err)
        }
        Err(err) => Err(err),
    }
}
