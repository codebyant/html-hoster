use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, PoisonError},
};

use tokio::task::spawn_blocking;
use uuid::Uuid;

use super::{PageMeta, StorageError, parse_meta};
use crate::path::PagePath;

#[derive(Clone)]
pub struct LocalStorage {
    pages: PathBuf,
    meta: PathBuf,
    /// Keeps the HTML and the metadata of one write together.
    write_lock: Arc<Mutex<()>>,
}

impl From<io::Error> for StorageError {
    fn from(err: io::Error) -> Self {
        Self::Backend(err.to_string())
    }
}

impl LocalStorage {
    pub fn new(root: &Path) -> Self {
        Self { pages: root.join("pages"), meta: root.join("meta"), write_lock: Arc::default() }
    }

    // A `PagePath` has no dots, so appending the extension is always safe.
    fn html_file(&self, path: &PagePath) -> PathBuf {
        self.pages.join(format!("{path}.html"))
    }

    fn meta_file(&self, path: &PagePath) -> PathBuf {
        self.meta.join(format!("{path}.json"))
    }

    /// `std::fs` blocks, so every operation runs on tokio's blocking threads.
    async fn run<T: Send + 'static>(
        &self,
        job: impl FnOnce(Self) -> Result<T, StorageError> + Send + 'static,
    ) -> Result<T, StorageError> {
        let storage = self.clone();
        spawn_blocking(move || job(storage))
            .await
            .map_err(|err| StorageError::Backend(err.to_string()))?
    }

    pub async fn write(
        &self,
        meta: PageMeta,
        path: &PagePath,
        html: String,
    ) -> Result<(), StorageError> {
        let (html_file, meta_file) = (self.html_file(path), self.meta_file(path));
        self.run(move |storage| {
            let json =
                serde_json::to_vec(&meta).map_err(|err| StorageError::Backend(err.to_string()))?;
            let _guard = storage.write_lock.lock().unwrap_or_else(PoisonError::into_inner);
            // The order matters: new HTML must never be visible without its password,
            // and old HTML must not lose its password before it is replaced.
            if meta.active_hash().is_some() {
                write_atomic(&meta_file, &json)?;
                write_atomic(&html_file, html.as_bytes())?;
            } else {
                write_atomic(&html_file, html.as_bytes())?;
                write_atomic(&meta_file, &json)?;
            }
            Ok(())
        })
        .await
    }

    pub async fn read(&self, path: &PagePath) -> Result<Option<Vec<u8>>, StorageError> {
        let file = self.html_file(path);
        self.run(move |_| read_optional(&file)).await
    }

    pub async fn stat(&self, path: &PagePath) -> Result<Option<PageMeta>, StorageError> {
        let file = self.meta_file(path);
        self.run(move |_| read_optional(&file)?.map(|bytes| parse_meta(&bytes)).transpose()).await
    }

    pub async fn remove(&self, path: &PagePath) -> Result<bool, StorageError> {
        let (html_file, meta_file) = (self.html_file(path), self.meta_file(path));
        self.run(move |storage| {
            let _guard = storage.write_lock.lock().unwrap_or_else(PoisonError::into_inner);
            if !remove_optional(&html_file)? {
                return Ok(false);
            }
            remove_optional(&meta_file)?;
            Ok(true)
        })
        .await
    }

    pub async fn list(&self) -> Result<Vec<PageMeta>, StorageError> {
        self.run(|storage| {
            let mut pages = Vec::new();
            walk(&storage.meta, &mut pages)?;
            pages.sort_by(|a, b| a.path.cmp(&b.path));
            Ok(pages)
        })
        .await
    }
}

/// Writes to a temporary file and renames it, so readers never see half a file.
fn write_atomic(target: &Path, content: &[u8]) -> io::Result<()> {
    let dir = target.parent().ok_or(io::ErrorKind::InvalidInput)?;
    fs::create_dir_all(dir)?;
    let temp = dir.join(format!(".{}.tmp", Uuid::new_v4()));
    let result = fs::write(&temp, content).and_then(|()| fs::rename(&temp, target));
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

fn is_missing(err: &io::Error) -> bool {
    matches!(
        err.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory | io::ErrorKind::InvalidFilename
    )
}

fn read_optional(file: &Path) -> Result<Option<Vec<u8>>, StorageError> {
    match fs::read(file) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(err) if is_missing(&err) => Ok(None),
        Err(err) => Err(err.into()),
    }
}

fn remove_optional(file: &Path) -> Result<bool, StorageError> {
    match fs::remove_file(file) {
        Ok(()) => Ok(true),
        Err(err) if is_missing(&err) => Ok(false),
        Err(err) => Err(err.into()),
    }
}

fn walk(dir: &Path, pages: &mut Vec<PageMeta>) -> Result<(), StorageError> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(err) if is_missing(&err) => return Ok(()),
        Err(err) => return Err(err.into()),
    };
    for entry in entries {
        let entry = entry?;
        let file = entry.path();
        if entry.file_type()?.is_dir() {
            walk(&file, pages)?;
        } else if file.extension().is_some_and(|ext| ext == "json") {
            match read_optional(&file).and_then(|bytes| bytes.map(|b| parse_meta(&b)).transpose()) {
                Ok(meta) => pages.extend(meta),
                Err(err) => tracing::warn!("Skipping {}: {err}", file.display()),
            }
        }
    }
    Ok(())
}
