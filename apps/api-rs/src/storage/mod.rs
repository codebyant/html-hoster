//! Where pages live. The layout is shared with the Bun server:
//! `pages/<path>.html` and `meta/<path>.json`, on disk or in a bucket.

mod local;
mod s3;

use std::fmt;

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

#[derive(Debug)]
pub enum StorageError {
    /// The metadata exists but cannot be parsed, so the page may be protected.
    CorruptMeta(String),
    Backend(String),
}

impl fmt::Display for StorageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::CorruptMeta(detail) => write!(f, "corrupt page metadata: {detail}"),
            Self::Backend(detail) => write!(f, "storage failure: {detail}"),
        }
    }
}

impl std::error::Error for StorageError {}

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

    /// Unreadable entries are logged and skipped.
    pub async fn list(&self) -> Result<Vec<PageMeta>, StorageError> {
        match self {
            Self::Demo => Ok(Vec::new()),
            Self::Local(storage) => storage.list().await,
            Self::S3(storage) => storage.list().await,
        }
    }
}

fn parse_meta(bytes: &[u8]) -> Result<PageMeta, StorageError> {
    serde_json::from_slice(bytes).map_err(|err| StorageError::CorruptMeta(err.to_string()))
}

/// Same text as JavaScript's `new Date().toISOString()`.
pub fn now_iso() -> String {
    OffsetDateTime::now_utc()
        .format(format_description!(
            "[year]-[month]-[day]T[hour]:[minute]:[second].[subsecond digits:3]Z"
        ))
        .expect("the format is valid for every current date")
}
