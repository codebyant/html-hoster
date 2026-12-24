//! Where pages live. The layout is shared with the Bun server:
//! `pages/<path>.html` and `meta/<path>.json`, on disk or in a bucket.

mod local;
mod s3;

use std::{error::Error, fmt};

use serde::{Deserialize, Serialize};
use time::{OffsetDateTime, macros::format_description};

use crate::{config::StorageConfig, path::PagePath};
use local::LocalStorage;
use s3::S3Storage;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PageMeta {
    pub path: String,
    #[serde(default)]
    pub updated_at: String,
    /// bcrypt or argon2. Never sent to clients.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub password_hash: Option<String>,
    /// Versions the unlock cookie.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub password_updated_at: Option<String>,
}

impl PageMeta {
    pub fn active_hash(&self) -> Option<&str> {
        self.password_hash.as_deref().filter(|hash| !hash.is_empty())
    }
}

/// Why the storage failed, as far as the person publishing can act on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cause {
    Full,
    AccessDenied,
    BucketNotFound,
    Unavailable,
    Other,
}

#[derive(Debug)]
pub enum StorageError {
    /// The metadata exists but cannot be parsed, so the page may be protected.
    CorruptMeta {
        target: String,
        detail: String,
    },
    Failed {
        cause: Cause,
        target: String,
        detail: String,
    },
}

impl StorageError {
    fn other(target: impl fmt::Display, err: &dyn Error) -> Self {
        Self::Failed { cause: Cause::Other, target: target.to_string(), detail: error_chain(err) }
    }

    /// Safe to send to clients: no file names, bucket names or addresses.
    pub fn public_message(&self) -> &'static str {
        match self {
            Self::CorruptMeta { .. } => {
                "Page metadata is unreadable. Publish again with 'password' set (or null) to repair it"
            }
            Self::Failed { cause, .. } => match cause {
                Cause::Full => "Storage is full",
                Cause::AccessDenied => {
                    "Storage denied access. Check the server's folder permissions or S3 credentials"
                }
                Cause::BucketNotFound => "Storage bucket was not found. Check S3_BUCKET",
                Cause::Unavailable => "Storage is unavailable. Try again in a moment",
                Cause::Other => "Storage failure. See the server log for details",
            },
        }
    }
}

/// The full detail, for the log.
impl fmt::Display for StorageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::CorruptMeta { target, detail } => {
                write!(f, "unreadable metadata in {target}: {detail}")
            }
            Self::Failed { cause, target, detail } => {
                write!(f, "storage failure ({cause:?}) on {target}: {detail}")
            }
        }
    }
}

impl Error for StorageError {}

/// Libraries often keep the real reason in `source()`, behind a generic message.
fn error_chain(err: &dyn Error) -> String {
    let mut text = err.to_string();
    let mut next = err.source();
    while let Some(source) = next {
        let message = source.to_string();
        if !text.contains(&message) {
            text = format!("{text}: {message}");
        }
        next = source.source();
    }
    // One log line per error: S3 answers with multi-line XML.
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub enum Storage {
    /// Reads find nothing and writes are discarded.
    Demo,
    Local(LocalStorage),
    S3(S3Storage),
}

impl Storage {
    pub fn new(config: &StorageConfig) -> Result<Self, StorageError> {
        Ok(match config {
            StorageConfig::Demo => Self::Demo,
            StorageConfig::Local { dir } => Self::Local(LocalStorage::new(dir)),
            StorageConfig::S3(s3) => Self::S3(S3Storage::new(s3)?),
        })
    }

    pub async fn write(
        &self,
        meta: PageMeta,
        path: &PagePath,
        html: String,
    ) -> Result<(), StorageError> {
        match self {
            Self::Demo => Ok(()),
            Self::Local(storage) => storage.write(meta, path, html).await,
            Self::S3(storage) => storage.write(meta, path, html).await,
        }
    }

    pub async fn read(&self, path: &PagePath) -> Result<Option<Vec<u8>>, StorageError> {
        match self {
            Self::Demo => Ok(None),
            Self::Local(storage) => storage.read(path).await,
            Self::S3(storage) => storage.read(path).await,
        }
    }

    pub async fn stat(&self, path: &PagePath) -> Result<Option<PageMeta>, StorageError> {
        match self {
            Self::Demo => Ok(None),
            Self::Local(storage) => storage.stat(path).await,
            Self::S3(storage) => storage.stat(path).await,
        }
    }

    /// Returns false when the page did not exist.
    pub async fn remove(&self, path: &PagePath) -> Result<bool, StorageError> {
        match self {
            Self::Demo => Ok(false),
            Self::Local(storage) => storage.remove(path).await,
            Self::S3(storage) => storage.remove(path).await,
        }
    }

    /// Finds a wrong folder, permission, bucket or key at startup instead of at the
    /// first publish.
    pub async fn check(&self) -> Result<(), StorageError> {
        match self {
            Self::Demo => Ok(()),
            Self::Local(storage) => storage.check().await,
            Self::S3(storage) => storage.check().await,
        }
    }

    /// Unreadable entries are logged and skipped.
    pub async fn list(&self) -> Result<Vec<PageMeta>, StorageError> {
        match self {
            Self::Demo => Ok(Vec::new()),
            Self::Local(storage) => storage.list().await,
            Self::S3(storage) => storage.list().await,
        }
    }
}

fn parse_meta(target: impl fmt::Display, bytes: &[u8]) -> Result<PageMeta, StorageError> {
    serde_json::from_slice(bytes).map_err(|err| StorageError::CorruptMeta {
        target: target.to_string(),
        detail: err.to_string(),
    })
}

/// Same text as JavaScript's `new Date().toISOString()`.
pub fn now_iso() -> String {
    OffsetDateTime::now_utc()
        .format(format_description!(
            "[year]-[month]-[day]T[hour]:[minute]:[second].[subsecond digits:3]Z"
        ))
        .expect("the format is valid for every current date")
}
