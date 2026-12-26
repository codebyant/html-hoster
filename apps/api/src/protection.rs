//! Per-page passwords: hashing, the unlock cookie and the brute-force throttle.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, PoisonError},
    thread::available_parallelism,
    time::{Duration, Instant},
};

use argon2::{Argon2, PasswordHash, PasswordVerifier};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256, Sha512};
use tokio::{sync::Semaphore, task::spawn_blocking};

use crate::{path::PagePath, storage::PageMeta};

const BCRYPT_COST: u32 = 10;
/// bcrypt ignores input past this length.
const BCRYPT_MAX_BYTES: usize = 72;
const PASSWORD_LENGTH: std::ops::RangeInclusive<usize> = 4..=200;

/// What a publish request says about the page password.
#[derive(Debug, PartialEq, Eq)]
pub enum PasswordChange {
    Keep,
    Remove,
    Set(String),
    SetHash(String),
}

impl PasswordChange {
    pub fn set(password: &str) -> Result<Self, String> {
        if password.is_empty() {
            return Ok(Self::Remove);
        }
        // UTF-16 units, because that is what `length` counts in the JavaScript server.
        if !PASSWORD_LENGTH.contains(&password.encode_utf16().count()) {
            return Err(format!(
                "'password' must be {} to {} characters",
                PASSWORD_LENGTH.start(),
                PASSWORD_LENGTH.end()
            ));
        }
        Ok(Self::Set(password.to_owned()))
    }

    pub fn set_hash(hash: &str) -> Result<Self, String> {
        if is_supported_hash(hash) {
            Ok(Self::SetHash(hash.to_owned()))
        } else {
            Err("'password_hash' must be a bcrypt or argon2 hash".to_owned())
        }
    }
}

fn is_supported_hash(hash: &str) -> bool {
    if ["$argon2id$", "$argon2i$", "$argon2d$"]
        .iter()
        .any(|prefix| hash.strip_prefix(prefix).is_some_and(|rest| !rest.is_empty()))
    {
        return !hash.contains(['\n', '\r']);
    }
    // $2b$10$ followed by 53 characters of salt and digest
    let bytes = hash.as_bytes();
    bytes.len() == 60
        && matches!(&bytes[..4], b"$2a$" | b"$2b$" | b"$2y$")
        && bytes[4..6].iter().all(u8::is_ascii_digit)
        && bytes[6] == b'$'
        && bytes[7..].iter().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'/'))
}

/// Bun hashes long passwords with SHA-512 before bcrypt. Stored hashes depend on it.
fn bcrypt_input(password: &str) -> Vec<u8> {
    if password.len() > BCRYPT_MAX_BYTES {
        Sha512::digest(password).to_vec()
    } else {
        password.as_bytes().to_vec()
    }
}

/// Runs password hashing off the async threads, with a cap on parallel work.
pub struct Hasher {
    bcrypt: Arc<Semaphore>,
    /// One at a time: a single argon2 check usually needs 64 MB.
    argon2: Arc<Semaphore>,
}

impl Hasher {
    pub fn new() -> Self {
        let cores = available_parallelism().map_or(1, usize::from);
        Self { bcrypt: Arc::new(Semaphore::new(cores)), argon2: Arc::new(Semaphore::new(1)) }
    }

    pub async fn hash(&self, password: String) -> Result<String, String> {
        run_limited(&self.bcrypt, move || bcrypt::hash(bcrypt_input(&password), BCRYPT_COST))
            .await?
            .map_err(|err| err.to_string())
    }

    pub async fn verify(&self, hash: &str, password: String) -> bool {
        if password.is_empty() {
            return false;
        }
        let hash = hash.to_owned();
        let result = if hash.starts_with("$argon2") {
            run_limited(&self.argon2, move || verify_argon2(&password, &hash)).await
        } else {
            run_limited(&self.bcrypt, move || {
                bcrypt::verify(bcrypt_input(&password), &hash).map_err(|err| err.to_string())
            })
            .await
        };
        result.and_then(|outcome| outcome).unwrap_or_else(|err| {
            // To the visitor this looks like a wrong password, so the owner needs a hint.
            tracing::error!("Cannot check the page password: {err}");
            false
        })
    }
}

fn verify_argon2(password: &str, hash: &str) -> Result<bool, String> {
    let parsed = PasswordHash::new(hash).map_err(|err| err.to_string())?;
    match Argon2::default().verify_password(password.as_bytes(), &parsed) {
        Ok(()) => Ok(true),
        Err(argon2::password_hash::Error::Password) => Ok(false),
        Err(err) => Err(err.to_string()),
    }
}

/// The permit moves into the job, so a client that disconnects does not free it early.
async fn run_limited<T: Send + 'static>(
    slots: &Arc<Semaphore>,
    job: impl FnOnce() -> T + Send + 'static,
) -> Result<T, String> {
    let permit = slots.clone().acquire_owned().await.map_err(|err| err.to_string())?;
    spawn_blocking(move || {
        let _permit = permit;
        job()
    })
    .await
    .map_err(|err| err.to_string())
}

// ── Unlock cookie ───────────────────────────────────────────────────────────

pub fn unlock_cookie_name(path: &PagePath) -> String {
    let digest = Sha256::digest(path.as_str());
    let id: String = digest[..8].iter().map(|byte| format!("{byte:02x}")).collect();
    format!("hh_unlock_{id}")
}

/// Bound to the password version, so changing the password logs everyone out.
fn unlock_mac(secret: &str, meta: &PageMeta) -> Hmac<Sha256> {
    let version = meta.password_updated_at.as_deref().unwrap_or(&meta.updated_at);
    let mut mac =
        Hmac::<Sha256>::new_from_slice(secret.as_bytes()).expect("HMAC accepts keys of any size");
    mac.update(format!("{}:{version}", meta.path).as_bytes());
    mac
}

pub fn make_unlock_token(secret: &str, meta: &PageMeta) -> String {
    URL_SAFE_NO_PAD.encode(unlock_mac(secret, meta).finalize().into_bytes())
}

pub fn verify_unlock_token(secret: &str, meta: &PageMeta, token: &str) -> bool {
    // `verify_slice` compares in constant time.
    URL_SAFE_NO_PAD
        .decode(token)
        .is_ok_and(|bytes| unlock_mac(secret, meta).verify_slice(&bytes).is_ok())
}

// ── Brute-force throttle (in memory, per IP + page) ─────────────────────────

const MAX_ATTEMPTS: u32 = 8;
const ATTEMPT_WINDOW: Duration = Duration::from_secs(10 * 60);
const MAX_TRACKED: usize = 10_000;

struct Attempts {
    count: u32,
    reset_at: Instant,
}

#[derive(Default)]
pub struct Throttle(Mutex<HashMap<(String, PagePath), Attempts>>);

impl Throttle {
    /// Counts an attempt before its password is checked, so parallel requests cannot
    /// slip past the limit. Returns false when the visitor has none left.
    pub fn try_attempt(&self, ip: &str, path: &PagePath, now: Instant) -> bool {
        let mut map = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let key = (ip.to_owned(), path.clone());

        if let Some(entry) = map.get_mut(&key)
            && entry.reset_at > now
        {
            if entry.count >= MAX_ATTEMPTS {
                return false;
            }
            entry.count += 1;
            return true;
        }

        if map.len() >= MAX_TRACKED {
            map.retain(|_, entry| entry.reset_at > now);
            // Still full: under attack. Forget one entry instead of growing forever.
            if map.len() >= MAX_TRACKED
                && let Some(victim) = map.keys().next().cloned()
            {
                map.remove(&victim);
            }
        }
        map.insert(key, Attempts { count: 1, reset_at: now + ATTEMPT_WINDOW });
        true
    }

    pub fn clear(&self, ip: &str, path: &PagePath) {
        let mut map = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        map.remove(&(ip.to_owned(), path.clone()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn meta(password_updated_at: Option<&str>) -> PageMeta {
        PageMeta {
            path: "sec".into(),
            updated_at: "2026-01-01T00:00:00.000Z".into(),
            password_hash: Some("hash".into()),
            password_updated_at: password_updated_at.map(str::to_owned),
        }
    }

    #[test]
    fn validates_passwords_and_hashes() {
        assert_eq!(PasswordChange::set(""), Ok(PasswordChange::Remove));
        assert!(PasswordChange::set("abc").is_err());
        assert!(PasswordChange::set("abcd").is_ok());
        assert!(PasswordChange::set(&"a".repeat(200)).is_ok());
        assert!(PasswordChange::set(&"a".repeat(201)).is_err());

        assert!(is_supported_hash(&format!("$2y$10${}", "a".repeat(53))));
        assert!(!is_supported_hash(&format!("$2x$10${}", "a".repeat(53))));
        assert!(!is_supported_hash(&format!("$2b$10${}", "a".repeat(52))));
        assert!(!is_supported_hash("$argon2id$"));
        assert!(!is_supported_hash("$5$plain"));
    }

    #[tokio::test]
    async fn long_passwords_are_not_truncated() {
        let hasher = Hasher::new();
        let hash = hasher.hash("a".repeat(80)).await.unwrap();
        assert!(hash.starts_with("$2b$10$"));
        assert!(hasher.verify(&hash, "a".repeat(80)).await);
        assert!(!hasher.verify(&hash, "a".repeat(72)).await);
        assert!(!hasher.verify("garbage", "abcd".into()).await);
    }

    #[test]
    fn token_changes_with_password_version_and_secret() {
        let old = meta(Some("1"));
        let token = make_unlock_token("s", &old);
        assert!(verify_unlock_token("s", &old, &token));
        assert!(!verify_unlock_token("s", &meta(Some("2")), &token));
        assert!(!verify_unlock_token("other", &old, &token));
        assert!(!verify_unlock_token("s", &old, ""));
    }

    #[test]
    fn throttle_blocks_after_eight_attempts_and_expires() {
        let throttle = Throttle::default();
        let path = PagePath::parse("sec").unwrap();
        let now = Instant::now();
        for _ in 0..MAX_ATTEMPTS {
            assert!(throttle.try_attempt("ip", &path, now));
        }
        assert!(!throttle.try_attempt("ip", &path, now));
        assert!(throttle.try_attempt("other", &path, now));
        assert!(throttle.try_attempt("ip", &path, now + ATTEMPT_WINDOW));
        throttle.clear("ip", &path);
        assert!(throttle.try_attempt("ip", &path, now));
    }

    #[test]
    fn throttle_memory_is_bounded() {
        let throttle = Throttle::default();
        let path = PagePath::parse("sec").unwrap();
        let now = Instant::now();
        for i in 0..MAX_TRACKED + 50 {
            throttle.try_attempt(&i.to_string(), &path, now);
        }
        assert_eq!(throttle.0.lock().unwrap().len(), MAX_TRACKED);
    }
}
