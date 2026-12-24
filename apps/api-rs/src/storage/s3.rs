use futures_util::{StreamExt, TryStreamExt, stream};
use object_store::{
    Attribute, Attributes, ObjectStore, PutOptions, PutPayload,
    aws::{AmazonS3, AmazonS3Builder},
    path::Path as Key,
};

use super::{PageMeta, StorageError, parse_meta};
use crate::{config::S3Config, path::PagePath};

const LIST_CONCURRENCY: usize = 8;

pub struct S3Storage {
    store: AmazonS3,
}

impl From<object_store::Error> for StorageError {
    fn from(err: object_store::Error) -> Self {
        Self::Backend(err.to_string())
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
        let mut builder = AmazonS3Builder::new()
            .with_region(&config.region)
            .with_bucket_name(&config.bucket)
            .with_access_key_id(&config.access_key_id)
            .with_secret_access_key(&config.secret_access_key);
        if let Some(endpoint) = &config.endpoint {
            // MinIO and similar: path-style URLs, often plain HTTP on a private network.
            builder = builder
                .with_endpoint(endpoint.trim_end_matches('/'))
                .with_virtual_hosted_style_request(false)
                .with_allow_http(true);
        }
        Ok(Self { store: builder.build()? })
    }

    pub async fn write(
        &self,
        meta: PageMeta,
        path: &PagePath,
        html: String,
    ) -> Result<(), StorageError> {
        let json =
            serde_json::to_vec(&meta).map_err(|err| StorageError::Backend(err.to_string()))?;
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
        self.get(&meta_key(path)).await?.map(|bytes| parse_meta(&bytes)).transpose()
    }

    pub async fn remove(&self, path: &PagePath) -> Result<bool, StorageError> {
        match self.store.head(&html_key(path)).await {
            Ok(_) => {}
            Err(object_store::Error::NotFound { .. }) => return Ok(false),
            Err(err) => return Err(err.into()),
        }
        self.store.delete(&html_key(path)).await?;
        match self.store.delete(&meta_key(path)).await {
            Ok(()) | Err(object_store::Error::NotFound { .. }) => Ok(true),
            Err(err) => Err(err.into()),
        }
    }

    pub async fn list(&self) -> Result<Vec<PageMeta>, StorageError> {
        let keys: Vec<Key> = self
            .store
            .list(Some(&Key::from("meta")))
            .map_ok(|object| object.location)
            .try_filter(|key| std::future::ready(key.as_ref().ends_with(".json")))
            .try_collect()
            .await?;

        let pages = stream::iter(keys)
            .map(|key| async move {
                let result = self
                    .get(&key)
                    .await
                    .and_then(|bytes| bytes.map(|b| parse_meta(&b)).transpose());
                result.unwrap_or_else(|err| {
                    tracing::warn!("Skipping {key}: {err}");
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
            Ok(object) => Ok(Some(object.bytes().await?.into())),
            Err(object_store::Error::NotFound { .. }) => Ok(None),
            Err(err) => Err(err.into()),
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
        self.store.put_opts(&key, PutPayload::from(body), options).await?;
        Ok(())
    }
}
