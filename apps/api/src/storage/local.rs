use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, PoisonError},
};

use tokio::task::spawn_blocking;
use uuid::Uuid;

use super::{Cause, PageMeta, StorageError, parse_meta};
use crate::path::PagePath;

#[derive(Clone)]
pub struct LocalStorage {
    pages: PathBuf,
    meta: PathBuf,
    /// Keeps the HTML and the metadata of one write together.
    write_lock: Arc<Mutex<()>>,
}

/// Adds the file and the likely cause to a bare `io::Error`.
fn failed(file: &Path) -> impl Fn(io::Error) -> StorageError {
    move |err| StorageError::Failed {
        cause: match err.kind() {
            io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded => Cause::Full,
            io::ErrorKind::PermissionDenied | io::ErrorKind::ReadOnlyFilesystem => {
                Cause::AccessDenied
            }
            _ => Cause::Other,
        },
        target: file.display().to_string(),
        detail: err.to_string(),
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
            .map_err(|err| StorageError::other("background task", &err))?
    }

    pub async fn check(&self) -> Result<(), StorageError> {
        self.run(|storage| {
            for dir in [&storage.pages, &storage.meta] {
                let probe = dir.join(format!(".{}.tmp", Uuid::new_v4()));
                write_atomic(&probe, b"")?;
                remove_optional(&probe)?;
            }
            Ok(())
        })
        .await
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
                serde_json::to_vec(&meta).map_err(|err| StorageError::other("metadata", &err))?;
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
        self.run(move |_| {
            read_optional(&file)?.map(|bytes| parse_meta(file.display(), &bytes)).transpose()
        })
        .await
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
fn write_atomic(target: &Path, content: &[u8]) -> Result<(), StorageError> {
    let dir = target.parent().unwrap_or(Path::new("."));
    fs::create_dir_all(dir).map_err(failed(dir))?;
    let temp = dir.join(format!(".{}.tmp", Uuid::new_v4()));
    let result = fs::write(&temp, content).and_then(|()| fs::rename(&temp, target));
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result.map_err(failed(target))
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
        Err(err) => Err(failed(file)(err)),
    }
}

fn remove_optional(file: &Path) -> Result<bool, StorageError> {
    match fs::remove_file(file) {
        Ok(()) => Ok(true),
        Err(err) if is_missing(&err) => Ok(false),
        Err(err) => Err(failed(file)(err)),
    }
}

fn walk(dir: &Path, pages: &mut Vec<PageMeta>) -> Result<(), StorageError> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(err) if is_missing(&err) => return Ok(()),
        Err(err) => return Err(failed(dir)(err)),
    };
    for entry in entries {
        let entry = entry.map_err(failed(dir))?;
        let file = entry.path();
        if entry.file_type().map_err(failed(&file))?.is_dir() {
            walk(&file, pages)?;
        } else if file.extension().is_some_and(|ext| ext == "json") {
            match read_optional(&file)
                .and_then(|bytes| bytes.map(|b| parse_meta(file.display(), &b)).transpose())
            {
                Ok(meta) => pages.extend(meta),
                Err(err) => tracing::warn!("Page left out of the list: {err}"),
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn io_errors_keep_the_file_in_the_log_but_not_in_the_answer() {
        for (kind, message) in [
            (io::ErrorKind::StorageFull, "Storage is full"),
            (io::ErrorKind::PermissionDenied, "Storage denied access"),
            (io::ErrorKind::ReadOnlyFilesystem, "Storage denied access"),
            (io::ErrorKind::Other, "Storage failure"),
        ] {
            let err = failed(Path::new("/data/pages/x.html"))(kind.into());
            assert!(err.public_message().starts_with(message));
            assert!(!err.public_message().contains("/data"));
            assert!(err.to_string().contains("/data/pages/x.html"));
        }
    }
}
