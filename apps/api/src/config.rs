//! Typed configuration, read once from environment variables at startup.

use std::{fmt, path::PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppEnv {
    Development,
    Demo,
    Production,
}

impl AppEnv {
    pub fn as_str(self) -> &'static str {
        match self {
            AppEnv::Development => "development",
            AppEnv::Demo => "demo",
            AppEnv::Production => "production",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StorageConfig {
    Demo,
    Local { dir: PathBuf },
    S3(S3Config),
}

#[derive(Clone, PartialEq, Eq)]
pub struct S3Config {
    pub endpoint: Option<String>,
    pub region: String,
    pub bucket: String,
    pub access_key_id: String,
    pub secret_access_key: String,
}

// Written by hand so that credentials never reach the logs.
impl fmt::Debug for S3Config {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("S3Config")
            .field("endpoint", &self.endpoint)
            .field("region", &self.region)
            .field("bucket", &self.bucket)
            .finish_non_exhaustive()
    }
}

/// No `Debug` here on purpose: it holds secrets.
pub struct Config {
    pub app_env: AppEnv,
    pub api_key: String,
    /// Signs the cookie of unlocked pages. Falls back to `api_key`.
    pub unlock_secret: String,
    pub public_base_url: String,
    pub port: u16,
    pub storage: StorageConfig,
    pub max_html_bytes: f64,
    pub root_redirect: Option<String>,
    pub landing_disabled: bool,
    /// Landing page, assets and translations.
    pub public_dir: PathBuf,
}

#[derive(Debug, PartialEq, Eq)]
pub enum ConfigError {
    Missing(&'static str),
    Invalid { name: &'static str, value: String },
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ConfigError::Missing(name) => write!(f, "Missing required env var: {name}"),
            ConfigError::Invalid { name, value } => {
                write!(f, "Invalid value for env var {name}: {value:?}")
            }
        }
    }
}

impl std::error::Error for ConfigError {}

impl Config {
    pub fn from_env() -> Result<Self, ConfigError> {
        Self::from_lookup(|name| std::env::var(name).ok())
    }

    /// Takes the lookup as a parameter so tests do not touch the real environment.
    pub fn from_lookup(get: impl Fn(&str) -> Option<String>) -> Result<Self, ConfigError> {
        let non_empty = |name: &str| get(name).filter(|value| !value.is_empty());

        let api_key = non_empty("API_KEY").ok_or(ConfigError::Missing("API_KEY"))?;
        let unlock_secret = non_empty("PAGE_UNLOCK_SECRET").unwrap_or_else(|| api_key.clone());

        let app_env = match non_empty("APP_ENV").as_deref() {
            Some("development") => AppEnv::Development,
            Some("demo") => AppEnv::Demo,
            Some("production") | None => AppEnv::Production,
            Some(other) => {
                tracing::warn!("Unknown APP_ENV {other:?}, using production");
                AppEnv::Production
            }
        };

        let port = match non_empty("PORT") {
            None => 3000,
            Some(value) => match value.trim().parse() {
                Ok(port) => port,
                Err(_) => {
                    return Err(ConfigError::Invalid { name: "PORT", value });
                }
            },
        };

        let max_html_mb = match non_empty("MAX_HTML_SIZE_MB") {
            None => 5.0,
            Some(value) => match leading_number(&value).parse::<f64>() {
                Ok(mb) if mb.is_finite() && mb > 0.0 => mb,
                _ => {
                    return Err(ConfigError::Invalid { name: "MAX_HTML_SIZE_MB", value });
                }
            },
        };

        let public_base_url =
            get("PUBLIC_BASE_URL").unwrap_or_else(|| "http://localhost:3000".to_owned());
        let root_redirect = get("ROOT_REDIRECT")
            .map(|url| strip_trailing_slash(&url).to_owned())
            .filter(|url| !url.is_empty());

        Ok(Self {
            app_env,
            api_key,
            unlock_secret,
            public_base_url: strip_trailing_slash(&public_base_url).to_owned(),
            port,
            storage: storage_config(app_env, &get)?,
            max_html_bytes: max_html_mb * 1024.0 * 1024.0,
            root_redirect,
            landing_disabled: get("DISABLE_LANDING").as_deref() == Some("true"),
            public_dir: "public".into(),
        })
    }
}

fn storage_config(
    app_env: AppEnv,
    get: &impl Fn(&str) -> Option<String>,
) -> Result<StorageConfig, ConfigError> {
    if app_env == AppEnv::Demo {
        return Ok(StorageConfig::Demo);
    }

    let driver = get("STORAGE_DRIVER").unwrap_or_default();
    if driver == "s3" {
        return Ok(StorageConfig::S3(S3Config {
            endpoint: get("S3_ENDPOINT").filter(|value| !value.is_empty()),
            region: get("S3_REGION").unwrap_or_else(|| "us-east-1".to_owned()),
            bucket: get("S3_BUCKET")
                .filter(|value| !value.is_empty())
                .ok_or(ConfigError::Missing("S3_BUCKET"))?,
            access_key_id: get("S3_ACCESS_KEY_ID").unwrap_or_default(),
            secret_access_key: get("S3_SECRET_ACCESS_KEY").unwrap_or_default(),
        }));
    }

    if !driver.is_empty() && driver != "local" {
        tracing::warn!("Unknown STORAGE_DRIVER {driver:?}, using local");
    }
    let dir = get("LOCAL_STORAGE_DIR").unwrap_or_else(|| "./data".to_owned());
    Ok(StorageConfig::Local { dir: dir.into() })
}

/// The number at the start of the text, so that `"5MB"` keeps meaning 5 as it did in the
/// Bun server.
fn leading_number(text: &str) -> &str {
    let text = text.trim();
    let end = text.find(|c: char| !c.is_ascii_digit() && c != '.').unwrap_or(text.len());
    &text[..end]
}

/// Removes one trailing slash, if there is one.
///
/// `"https://a.com/"` becomes `"https://a.com"`; text without a slash is returned as is.
fn strip_trailing_slash(url: &str) -> &str {
    url.strip_suffix('/').unwrap_or(url)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn load(vars: &[(&str, &str)]) -> Result<Config, ConfigError> {
        Config::from_lookup(|name| {
            vars.iter().find(|(key, _)| *key == name).map(|(_, value)| (*value).to_owned())
        })
    }

    #[test]
    fn strips_only_one_trailing_slash() {
        assert_eq!(strip_trailing_slash("https://a.com/"), "https://a.com");
        assert_eq!(strip_trailing_slash("https://a.com"), "https://a.com");
        assert_eq!(strip_trailing_slash("https://a.com//"), "https://a.com/");
        assert_eq!(strip_trailing_slash("/"), "");
        assert_eq!(strip_trailing_slash(""), "");
    }

    #[test]
    fn api_key_is_required() {
        assert_eq!(load(&[]).err(), Some(ConfigError::Missing("API_KEY")));
        assert_eq!(load(&[("API_KEY", "")]).err(), Some(ConfigError::Missing("API_KEY")));
    }

    #[test]
    fn defaults_match_the_bun_server() {
        let config = load(&[("API_KEY", "k")]).unwrap();
        assert_eq!(config.app_env, AppEnv::Production);
        assert_eq!(config.unlock_secret, "k");
        assert_eq!(config.public_base_url, "http://localhost:3000");
        assert_eq!(config.port, 3000);
        assert_eq!(config.storage, StorageConfig::Local { dir: "./data".into() });
        assert_eq!(config.max_html_bytes, 5.0 * 1024.0 * 1024.0);
        assert_eq!(config.root_redirect, None);
        assert!(!config.landing_disabled);
    }

    #[test]
    fn reads_custom_values() {
        let config = load(&[
            ("API_KEY", "k"),
            ("PAGE_UNLOCK_SECRET", "s"),
            ("PUBLIC_BASE_URL", "https://a.com/"),
            ("ROOT_REDIRECT", "https://b.com/"),
            ("DISABLE_LANDING", "true"),
            ("LOCAL_STORAGE_DIR", "/data"),
        ])
        .unwrap();
        assert_eq!(config.unlock_secret, "s");
        assert_eq!(config.public_base_url, "https://a.com");
        assert_eq!(config.root_redirect.as_deref(), Some("https://b.com"));
        assert!(config.landing_disabled);
        assert_eq!(config.storage, StorageConfig::Local { dir: "/data".into() });
    }

    #[test]
    fn rejects_invalid_numbers() {
        for name in ["PORT", "MAX_HTML_SIZE_MB"] {
            let err = load(&[("API_KEY", "k"), (name, "abc")]).err();
            assert_eq!(err, Some(ConfigError::Invalid { name, value: "abc".into() }));
        }
    }

    #[test]
    fn page_size_accepts_a_unit() {
        for (value, mb) in [("5", 5.0), ("5MB", 5.0), (" 0.5 mb", 0.5)] {
            let config = load(&[("API_KEY", "k"), ("MAX_HTML_SIZE_MB", value)]).unwrap();
            assert_eq!(config.max_html_bytes, mb * 1024.0 * 1024.0);
        }
    }

    #[test]
    fn s3_requires_a_bucket_except_in_demo() {
        let s3 = [("API_KEY", "k"), ("STORAGE_DRIVER", "s3")];
        assert_eq!(load(&s3).err(), Some(ConfigError::Missing("S3_BUCKET")));

        let demo = [s3[0], s3[1], ("APP_ENV", "demo")];
        assert_eq!(load(&demo).unwrap().storage, StorageConfig::Demo);
    }

    #[test]
    fn s3_debug_output_hides_credentials() {
        let config = load(&[
            ("API_KEY", "k"),
            ("STORAGE_DRIVER", "s3"),
            ("S3_BUCKET", "b"),
            ("S3_ACCESS_KEY_ID", "my-id"),
            ("S3_SECRET_ACCESS_KEY", "my-secret"),
        ])
        .unwrap();
        let text = format!("{:?}", config.storage);
        assert!(!text.contains("my-id") && !text.contains("my-secret"));
    }
}
