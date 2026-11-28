//! The shared access token.
//!
//! Rules (see `docs/API.md`):
//! * fail closed — a missing/empty/short token is a boot error, never a bypass;
//! * compare in constant time (`subtle::ConstantTimeEq`);
//! * never log, print or serialise the value.

use std::fmt;

use subtle::ConstantTimeEq;
use thiserror::Error;

/// Minimum accepted token length in bytes.
pub const MIN_TOKEN_LEN: usize = 16;

#[derive(Debug, Error, PartialEq, Eq)]
pub enum TokenError {
    #[error("token is empty")]
    Empty,
    #[error("token is {} bytes, minimum is {MIN_TOKEN_LEN}", .0.len())]
    TooShort(Vec<u8>),
}

/// A validated access token. `Debug` is redacted on purpose.
#[derive(Clone)]
pub struct Token(Vec<u8>);

impl Token {
    /// Validate raw token material (a file's contents or an env var value).
    ///
    /// Surrounding whitespace/newlines are trimmed first, so a token file
    /// written by `openssl rand -hex 32 > file` works as-is.
    pub fn parse(raw: &str) -> Result<Self, TokenError> {
        let trimmed = raw.trim();
        let bytes = trimmed.as_bytes();
        if bytes.is_empty() {
            return Err(TokenError::Empty);
        }
        if bytes.len() < MIN_TOKEN_LEN {
            return Err(TokenError::TooShort(bytes.to_vec()));
        }
        Ok(Self(bytes.to_vec()))
    }

    /// Build from already-validated bytes (used by tests).
    pub fn from_bytes(bytes: impl Into<Vec<u8>>) -> Result<Self, TokenError> {
        let bytes = bytes.into();
        match std::str::from_utf8(&bytes) {
            Ok(text) => Self::parse(text),
            Err(_) => Err(TokenError::TooShort(Vec::new())),
        }
    }

    /// Constant-time comparison. Length mismatch is the only early exit, and it
    /// leaks nothing beyond the token length (which is not secret material).
    pub fn matches(&self, candidate: &str) -> bool {
        self.0.ct_eq(candidate.as_bytes()).into()
    }

    /// Number of bytes in the token (never the bytes themselves).
    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl fmt::Debug for Token {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Token(<redacted; {} bytes>)", self.0.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_short_and_empty_tokens() {
        assert_eq!(Token::parse("").unwrap_err(), TokenError::Empty);
        assert_eq!(Token::parse("   \n").unwrap_err(), TokenError::Empty);
        assert!(Token::parse("short").is_err());
        assert!(Token::parse("123456789012345").is_err()); // 15 bytes
        assert!(Token::parse("1234567890123456").is_ok()); // 16 bytes
    }

    #[test]
    fn trims_trailing_newline_from_files() {
        let token = Token::parse("0123456789abcdef\n").expect("token");
        assert_eq!(token.len(), 16);
        assert!(token.matches("0123456789abcdef"));
        // Only the trimmed secret is accepted: the file's newline is not part of
        // the token, and a presented value is compared byte for byte.
        assert!(!token.matches("0123456789abcdef\n"));
    }

    #[test]
    fn comparison_rejects_wrong_values() {
        let token = Token::parse("0123456789abcdef").expect("token");
        assert!(!token.matches("0123456789abcdee"));
        assert!(!token.matches("0123456789abcde"));
        assert!(!token.matches(""));
    }

    #[test]
    fn debug_is_redacted() {
        let token = Token::parse("0123456789abcdef").expect("token");
        let rendered = format!("{token:?}");
        assert!(!rendered.contains("0123456789abcdef"));
        assert!(rendered.contains("redacted"));
    }
}
