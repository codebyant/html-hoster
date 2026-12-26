//! Validation of public page paths.

use std::fmt;

use percent_encoding::percent_decode_str;

const MAX_SEGMENTS: usize = 5;

#[derive(Debug, PartialEq, Eq)]
pub enum PathError {
    Empty,
    EmptyAfterNormalization,
    TooDeep,
    Traversal,
    InvalidSegment(String),
    ApiReserved,
    Reserved(String),
}

impl fmt::Display for PathError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => write!(f, "Path must be a non-empty string"),
            Self::EmptyAfterNormalization => write!(f, "Path is empty after normalization"),
            Self::TooDeep => write!(f, "Path too deep (max {MAX_SEGMENTS} segments)"),
            Self::Traversal => write!(f, "Path traversal not allowed"),
            Self::InvalidSegment(segment) => {
                write!(f, "Invalid characters in segment: \"{segment}\"")
            }
            Self::ApiReserved => write!(f, "Path cannot start with \"api\" (reserved)"),
            Self::Reserved(path) => write!(f, "Path \"{path}\" is reserved by the server"),
        }
    }
}

/// A validated path. Holding one proves it is safe to use as a file name or S3 key.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PagePath(String);

impl PagePath {
    /// Collapses slashes, then allows 1 to 5 segments of `[a-zA-Z0-9_-]`.
    pub fn parse(raw: &str) -> Result<Self, PathError> {
        if raw.is_empty() {
            return Err(PathError::Empty);
        }

        let segments: Vec<&str> = raw.split('/').filter(|s| !s.is_empty()).collect();
        if segments.is_empty() {
            return Err(PathError::EmptyAfterNormalization);
        }
        if segments.len() > MAX_SEGMENTS {
            return Err(PathError::TooDeep);
        }
        for segment in &segments {
            if matches!(*segment, "." | "..") {
                return Err(PathError::Traversal);
            }
            let safe = |b: u8| b.is_ascii_alphanumeric() || b == b'-' || b == b'_';
            if !segment.bytes().all(safe) {
                return Err(PathError::InvalidSegment((*segment).to_owned()));
            }
        }
        if segments[0].eq_ignore_ascii_case("api") {
            return Err(PathError::ApiReserved);
        }

        Ok(Self(segments.join("/")))
    }

    /// `parse` plus the paths taken by the server's own routes. For writes only, so
    /// pages published before this rule existed can still be read and deleted.
    pub fn parse_for_publish(raw: &str) -> Result<Self, PathError> {
        let path = Self::parse(raw)?;
        let first = path.0.split('/').next().unwrap_or_default();
        if matches!(path.as_str(), "health" | "mcp") || matches!(first, "assets" | "i18n") {
            return Err(PathError::Reserved(path.0));
        }
        Ok(path)
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for PagePath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Percent-decodes a URL path. `%2F` stays encoded, so it cannot create a segment.
pub fn decode_url_path(raw: &str) -> String {
    raw.split('/')
        .map(|segment| {
            let decoded = percent_decode_str(segment).decode_utf8_lossy();
            if decoded.contains('/') { segment.to_owned() } else { decoded.into_owned() }
        })
        .collect::<Vec<_>>()
        .join("/")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(raw: &str) -> Result<String, PathError> {
        PagePath::parse(raw).map(|path| path.0)
    }

    #[test]
    fn normalizes_slashes() {
        assert_eq!(parse("//a///b_1/c-2/"), Ok("a/b_1/c-2".into()));
    }

    #[test]
    fn rejects_unsafe_paths() {
        assert_eq!(parse(""), Err(PathError::Empty));
        assert_eq!(parse("//"), Err(PathError::EmptyAfterNormalization));
        assert_eq!(parse("a/b/c/d/e/f"), Err(PathError::TooDeep));
        assert_eq!(parse("a/../b"), Err(PathError::Traversal));
        assert_eq!(parse("a.html"), Err(PathError::InvalidSegment("a.html".into())));
        assert_eq!(parse("a\\b"), Err(PathError::InvalidSegment("a\\b".into())));
        assert_eq!(parse("página"), Err(PathError::InvalidSegment("página".into())));
        assert_eq!(parse("API/x"), Err(PathError::ApiReserved));
    }

    #[test]
    fn reserves_server_routes_for_writes_only() {
        for raw in ["health", "mcp", "assets/x", "i18n"] {
            assert!(PagePath::parse(raw).is_ok());
            assert!(matches!(PagePath::parse_for_publish(raw), Err(PathError::Reserved(_))));
        }
        assert!(PagePath::parse_for_publish("health/x").is_ok());
        assert!(PagePath::parse_for_publish("mcp-docs").is_ok());
    }

    #[test]
    fn decodes_urls_without_creating_segments() {
        assert_eq!(decode_url_path("/%61/b%20c"), "/a/b c");
        assert_eq!(decode_url_path("/a%2Fb"), "/a%2Fb");
    }
}
