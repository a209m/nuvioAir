use std::fmt;
use std::path::PathBuf;

use nuvio_core::AppError;

/// Errors returned by P2P magnet parsing, pack management, ABI loading, and backend operations.
#[derive(Debug)]
pub enum P2pError {
    NotInstalled {
        searched: Vec<PathBuf>,
    },
    UnsupportedPlatform(String),
    AbiMismatch {
        expected: u32,
        actual: u32,
    },
    LoadFailed {
        path: PathBuf,
        reason: String,
    },
    Native {
        code: i32,
        message: String,
    },
    InvalidInfoHash(String),
    InvalidArgument(String),
    MetadataTimeout,
    Cancelled,
    ActiveSession(String),
    NotFound(String),
    Io(std::io::Error),
    Core(AppError),
    Serialization(serde_json::Error),
}

impl fmt::Display for P2pError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotInstalled { searched } => {
                if searched.is_empty() {
                    write!(f, "nuvio_engine native library is not installed")
                } else {
                    let paths = searched
                        .iter()
                        .map(|p| p.display().to_string())
                        .collect::<Vec<_>>()
                        .join(", ");
                    write!(
                        f,
                        "nuvio_engine native library is not installed (searched: {paths})"
                    )
                }
            }
            Self::UnsupportedPlatform(msg) => write!(f, "unsupported P2P platform: {msg}"),
            Self::AbiMismatch { expected, actual } => write!(
                f,
                "nuvio_engine ABI version mismatch (expected {expected}, got {actual})"
            ),
            Self::LoadFailed { path, reason } => {
                write!(f, "failed to load {}: {reason}", path.display())
            }
            Self::Native { code, message } => {
                write!(f, "nuvio_engine error ({code}): {message}")
            }
            Self::InvalidInfoHash(msg) => write!(f, "invalid infoHash: {msg}"),
            Self::InvalidArgument(msg) => write!(f, "invalid P2P argument: {msg}"),
            Self::MetadataTimeout => write!(f, "Torrent metadata did not arrive in time"),
            Self::Cancelled => write!(f, "P2P stream open was cancelled"),
            Self::ActiveSession(msg) => write!(f, "P2P session still active: {msg}"),
            Self::NotFound(msg) => write!(f, "P2P resource not found: {msg}"),
            Self::Io(err) => write!(f, "P2P I/O error: {err}"),
            Self::Core(err) => write!(f, "{err}"),
            Self::Serialization(err) => write!(f, "P2P serialization error: {err}"),
        }
    }
}

impl std::error::Error for P2pError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(err) => Some(err),
            Self::Core(err) => Some(err),
            Self::Serialization(err) => Some(err),
            _ => None,
        }
    }
}

impl From<std::io::Error> for P2pError {
    fn from(value: std::io::Error) -> Self {
        Self::Io(value)
    }
}

impl From<AppError> for P2pError {
    fn from(value: AppError) -> Self {
        Self::Core(value)
    }
}

impl From<serde_json::Error> for P2pError {
    fn from(value: serde_json::Error) -> Self {
        Self::Serialization(value)
    }
}
