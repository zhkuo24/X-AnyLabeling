use thiserror::Error;

#[derive(Debug, Error)]
pub enum CryptoError {
    #[error("Invalid file format: {0}")]
    InvalidFormat(String),

    #[error("Invalid license signature: {0}")]
    InvalidSignature(String),

    #[error("Project license '{project_id}' expired at {expires_at}")]
    LicenseExpired {
        project_id: String,
        expires_at: String,
    },

    #[error("System clock rollback detected (now={now}, last_seen={last_seen})")]
    ClockTampered { now: String, last_seen: String },

    #[error("Invalid license passphrase")]
    InvalidPassphrase,

    #[error("No active project license is unlocked")]
    NotUnlocked,

    #[error("Project mismatch: file belongs to '{actual}', active license is '{expected}'")]
    ProjectMismatch { expected: String, actual: String },

    #[error("File '{project_id}' is sealed for delivery and can only be decrypted with the master private key")]
    FileSealed { project_id: String },

    #[error("Master private key not found for key id '{master_kid}'")]
    MasterKeyNotFound { master_kid: String },

    #[error("Data integrity or authentication check failed: {0}")]
    IntegrityError(String),

    #[error("Key error: {0}")]
    KeyError(String),

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),
}

pub type CryptoResult<T> = Result<T, CryptoError>;
