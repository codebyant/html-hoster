use std::{fmt, time::Duration};

use futures_util::{StreamExt, TryStreamExt, stream};
use object_store::{
    Attribute, Attributes, ClientOptions, ObjectStore, PutOptions, PutPayload, RetryConfig,
    aws::{AmazonS3, AmazonS3Builder},
    path::Path as Key,
};

use super::{Cause, PageMeta, StorageError, error_chain, parse_meta};
use crate::{config::S3Config, path::PagePath};

const LIST_CONCURRENCY: usize = 8;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
/// The library would keep retrying for three minutes while the visitor waits.
const RETRY_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_RETRIES: usize = 2;

pub struct S3Storage {
    store: AmazonS3,
}

/// Adds the key and the likely cause to an S3 error.
fn failed(target: impl fmt::Display) -> impl Fn(object_store::Error) -> StorageError {
    move |err| {
        let detail = error_chain(&err);
        StorageError::Failed { cause: cause(&err, &detail), target: format!("s3 {target}"), detail }
    }
}

fn cause(err: &object_store::Error, detail: &str) -> Cause {
    use object_store::Error;
    match err {
        Error::PermissionDenied { .. } | Error::Unauthenticated { .. } => Cause::AccessDenied,
        // Reads treat a missing object as "no page", so here the bucket is missing.
        Error::NotFound { .. } => Cause::BucketNotFound,
        // Listing reports every HTTP status as `Generic`, with the status only in the text.
        Error::Generic { .. } if detail.contains("403 Forbidden") => Cause::AccessDenied,
        Error::Generic { .. } if detail.contains("404 Not Found") => Cause::BucketNotFound,
        Error::Generic { .. } => Cause::Unavailable,
        _ => Cause::Other,
    }
}

fn html_key(path: &PagePath) -> Key {
    Key::from(format!("pages/{path}.html"))
}

fn meta_key(path: &PagePath) -> Key {
    Key::from(format!("meta/{path}.json"))
}

impl S3Storage {
    pub fn new(config: &S3Config) -> Result<Self, StorageError> {
        let client = ClientOptions::new()
            .with_connect_timeout(CONNECT_TIMEOUT)
            .with_timeout(REQUEST_TIMEOUT)
            // Private endpoints often use plain HTTP.
            .with_allow_http(config.endpoint.is_some());
        let retry = RetryConfig {
            max_retries: MAX_RETRIES,
            retry_timeout: RETRY_TIMEOUT,
            ..Default::default()
        };
        let mut builder = AmazonS3Builder::new()
            .with_client_options(client)
            .with_retry(retry)
            .with_region(&config.region)
            .with_bucket_name(&config.bucket)
            .with_access_key_id(&config.access_key_id)
            .with_secret_access_key(&config.secret_access_key);
        if let Some(endpoint) = &config.endpoint {
            // MinIO and similar need path-style URLs.
            builder = builder
                .with_endpoint(endpoint.trim_end_matches('/'))
                .with_virtual_hosted_style_request(false);
        }
        Ok(Self { store: builder.build().map_err(failed("configuration"))? })
    }

    pub async fn check(&self) -> Result<(), StorageError> {
        let first = self.store.list(Some(&Key::from("meta"))).next().await;
        first.transpose().map(|_| ()).map_err(failed("bucket"))
    }

    pub async fn write(
        &self,
        meta: PageMeta,
        path: &PagePath,
        html: String,
    ) -> Result<(), StorageError> {
        let json =
            serde_json::to_vec(&meta).map_err(|err| StorageError::other("metadata", &err))?;
        let put_html = self.put(html_key(path), html.into_bytes(), "text/html; charset=utf-8");
        let put_meta = self.put(meta_key(path), json, "application/json");
        // Same order as the local driver: HTML is never visible without its password.
        if meta.active_hash().is_some() {
            put_meta.await?;
            put_html.await
        } else {
            put_html.await?;
            put_meta.await
        }
    }

    pub async fn read(&self, path: &PagePath) -> Result<Option<Vec<u8>>, StorageError> {
        self.get(&html_key(path)).await
    }

    pub async fn stat(&self, path: &PagePath) -> Result<Option<PageMeta>, StorageError> {
        {
            let key = meta_key(path);
            self.get(&key).await?.map(|bytes| parse_meta(&key, &bytes)).transpose()
        }
    }

    pub async fn remove(&self, path: &PagePath) -> Result<bool, StorageError> {
        let (html, meta) = (html_key(path), meta_key(path));
        match self.store.head(&html).await {
            Ok(_) => {}
            Err(object_store::Error::NotFound { .. }) => return Ok(false),
            Err(err) => return Err(failed(&html)(err)),
        }
        self.store.delete(&html).await.map_err(failed(&html))?;
        match self.store.delete(&meta).await {
            Ok(()) | Err(object_store::Error::NotFound { .. }) => Ok(true),
            Err(err) => Err(failed(&meta)(err)),
        }
    }

    pub async fn list(&self) -> Result<Vec<PageMeta>, StorageError> {
        let keys: Vec<Key> = self
            .store
            .list(Some(&Key::from("meta")))
            .map_ok(|object| object.location)
            .try_filter(|key| std::future::ready(key.as_ref().ends_with(".json")))
            .try_collect()
            .await
            .map_err(failed("list"))?;

        let pages = stream::iter(keys)
            .map(|key| async move {
                let result = self
                    .get(&key)
                    .await
                    .and_then(|bytes| bytes.map(|b| parse_meta(&key, &b)).transpose());
                result.unwrap_or_else(|err| {
                    tracing::warn!("Page left out of the list: {err}");
                    None
                })
            })
            .buffered(LIST_CONCURRENCY)
            .filter_map(std::future::ready)
            .collect()
            .await;
        Ok(pages)
    }

    async fn get(&self, key: &Key) -> Result<Option<Vec<u8>>, StorageError> {
        match self.store.get(key).await {
            Ok(object) => Ok(Some(object.bytes().await.map_err(failed(key))?.into())),
            Err(object_store::Error::NotFound { .. }) => Ok(None),
            Err(err) => Err(failed(key)(err)),
        }
    }

    async fn put(
        &self,
        key: Key,
        body: Vec<u8>,
        content_type: &'static str,
    ) -> Result<(), StorageError> {
        let attributes = Attributes::from_iter([(Attribute::ContentType, content_type)]);
        let options = PutOptions { attributes, ..Default::default() };
        self.store.put_opts(&key, PutPayload::from(body), options).await.map_err(failed(&key))?;
        Ok(())
    }
}
