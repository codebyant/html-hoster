//! Publishing rules shared by the REST API and the MCP server.

use std::fmt;

use serde::Serialize;
use serde_json::{Value, json};

use crate::{
    app::AppState,
    path::{PagePath, PathError},
    protection::PasswordChange,
    storage::{PageMeta, StorageError, now_iso},
};

#[derive(Debug)]
pub enum PageError {
    Invalid(String),
    TooLarge {
        limit_mb: f64,
    },
    Storage(StorageError),
    /// A bug or a crashed task. The detail goes to the log, not to the client.
    Internal(String),
}

impl From<PathError> for PageError {
    fn from(err: PathError) -> Self {
        Self::Invalid(err.to_string())
    }
}

impl From<StorageError> for PageError {
    fn from(err: StorageError) -> Self {
        Self::Storage(err)
    }
}

impl fmt::Display for PageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid(message) => f.write_str(message),
            Self::TooLarge { limit_mb } => write!(f, "HTML exceeds size limit of {limit_mb:.1} MB"),
            Self::Storage(err) => f.write_str(err.public_message()),
            Self::Internal(_) => f.write_str("Internal server error"),
        }
    }
}

impl PageError {
    /// Client mistakes are not logged; server problems are, with every detail.
    pub fn log(&self) {
        match self {
            Self::Invalid(_) | Self::TooLarge { .. } => {}
            Self::Storage(err) => tracing::error!("{err}"),
            Self::Internal(detail) => tracing::error!("Internal error: {detail}"),
        }
    }
}

/// Metadata as it may leave the server: a flag replaces the hash.
#[derive(Serialize)]
pub struct PublicMeta {
    path: String,
    updated_at: String,
    password_protected: bool,
    url: String,
}

#[derive(Serialize)]
pub struct Published {
    success: bool,
    url: String,
    path: String,
    password_protected: bool,
}

/// `String.prototype.trim` semantics, which also treat the BOM as blank.
pub fn is_blank(text: &str) -> bool {
    text.chars().all(|c| c.is_whitespace() || c == '\u{feff}')
}

impl AppState {
    pub fn page_url(&self, path: &str) -> String {
        format!("{}/{path}", self.config.public_base_url)
    }

    pub fn public_meta(&self, meta: PageMeta) -> PublicMeta {
        PublicMeta {
            password_protected: meta.active_hash().is_some(),
            url: self.page_url(&meta.path),
            path: meta.path,
            updated_at: meta.updated_at,
        }
    }

    pub fn server_config(&self) -> Value {
        let mb = self.config.max_html_bytes / 1024.0 / 1024.0;
        // JavaScript prints 5, not 5.0.
        let mb = if mb.fract() == 0.0 { json!(mb as u64) } else { json!(mb) };
        json!({ "max_file_size_mb": mb, "base_url": self.config.public_base_url })
    }

    pub fn check_size(&self, html: &str) -> Result<(), PageError> {
        if html.len() as f64 > self.config.max_html_bytes {
            return Err(self.too_large());
        }
        Ok(())
    }

    pub fn too_large(&self) -> PageError {
        PageError::TooLarge { limit_mb: self.config.max_html_bytes / 1024.0 / 1024.0 }
    }

    pub async fn publish(
        &self,
        path: &PagePath,
        html: String,
        password: PasswordChange,
    ) -> Result<Published, PageError> {
        let protection = match password {
            PasswordChange::Remove => None,
            PasswordChange::SetHash(hash) => Some((hash, now_iso())),
            PasswordChange::Set(password) => {
                let hash = self.hasher.hash(password).await.map_err(PageError::Internal)?;
                Some((hash, now_iso()))
            }
            // Updating the HTML never unlocks a page. Unreadable metadata is an error here.
            PasswordChange::Keep => self.storage.stat(path).await?.and_then(|meta| {
                let version = meta.password_updated_at.unwrap_or(meta.updated_at);
                meta.password_hash.filter(|hash| !hash.is_empty()).map(|hash| (hash, version))
            }),
        };

        let password_protected = protection.is_some();
        let (password_hash, password_updated_at) = protection.unzip();
        let meta = PageMeta {
            path: path.to_string(),
            updated_at: now_iso(),
            password_hash,
            password_updated_at,
        };
        self.storage.write(meta, path, html).await?;

        Ok(Published {
            success: true,
            url: self.page_url(path.as_str()),
            path: path.to_string(),
            password_protected,
        })
    }
}
