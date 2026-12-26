use thiserror::Error;

#[derive(Debug, Error)]
pub enum AppError {
    #[error("libmpv unavailable: {0}")]
    MpvUnavailable(String),

    #[error("libmpv error ({code}): {message}")]
    Mpv { code: i32, message: String },

    #[error("invalid argument: {0}")]
    InvalidArgument(String),

    #[error("invalid path: {0}")]
    InvalidPath(String),

    #[error("platform error: {0}")]
    Platform(String),

    #[error("database error: {0}")]
    Database(#[from] rusqlite::Error),

    #[error("vault error: {0}")]
    Vault(String),

    #[error("crypto error: {0}")]
    Crypto(String),

    #[error("serialization error: {0}")]
    Serialization(#[from] serde_json::Error),

    #[error("io error: {0}")]
    Io(#[from] std::io::Error),

    #[error("network error: {0}")]
    Network(String),

    #[error("http error ({status}): {message}")]
    Http { status: u16, message: String },

    #[error("authentication error: {0}")]
    Auth(String),

    #[error("rate limited (retry after {retry_after_ms}ms)")]
    RateLimited { retry_after_ms: u64 },

    #[error("not found: {0}")]
    NotFound(String),
}
