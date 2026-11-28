//! Boot configuration.
//!
//! Everything is read once at startup through an injectable lookup function so
//! the fail-closed behaviour can be unit tested without touching the process
//! environment (and without ever exiting from a test).

use std::net::SocketAddr;
use std::path::PathBuf;

use anyhow::{Context, Result};

use crate::token::Token;

pub const DEFAULT_ADDR: &str = "127.0.0.1:8099";
pub const DEFAULT_DATA_DIR: &str = "/var/lib/camelup";
pub const DEFAULT_DIST_DIR: &str = "dist";
pub const DEFAULT_ROOM: &str = "camelup";
pub const DEFAULT_TOKEN_FILE: &str = "~/.hermes/credentials/camelup-token";

/// Resolved, validated boot configuration.
#[derive(Debug, Clone)]
pub struct Config {
    /// Listen address (`CAMELUP_ADDR`, default `127.0.0.1:8099`).
    pub addr: SocketAddr,
    /// The one accepted access token.
    pub token: Token,
    /// Root of the event store (`CAMELUP_DATA`, default `/var/lib/camelup`).
    pub data_dir: PathBuf,
    /// Directory holding the built wasm bundle (`CAMELUP_DIST`, default `dist`).
    pub dist_dir: PathBuf,
    /// Room used when a request omits `?room=`.
    pub default_room: String,
}

impl Config {
    /// Load from the real process environment. Fails closed: no token, a short
    /// token or an unreadable token file is an error (the caller exits 1).
    pub fn load() -> Result<Self> {
        Self::from_lookup(|key| std::env::var(key).ok())
    }

    /// Load through an injected getter (`key -> Option<value>`).
    pub fn from_lookup(lookup: impl Fn(&str) -> Option<String>) -> Result<Self> {
        let token = load_token(&lookup)?;

        let addr_raw = non_empty(lookup("CAMELUP_ADDR")).unwrap_or_else(|| DEFAULT_ADDR.to_string());
        let addr: SocketAddr = addr_raw
            .parse()
            .with_context(|| format!("invalid CAMELUP_ADDR: {addr_raw:?}"))?;

        let data_raw = non_empty(lookup("CAMELUP_DATA")).unwrap_or_else(|| DEFAULT_DATA_DIR.to_string());
        let dist_raw = non_empty(lookup("CAMELUP_DIST")).unwrap_or_else(|| DEFAULT_DIST_DIR.to_string());
        let default_room = non_empty(lookup("CAMELUP_ROOM")).unwrap_or_else(|| DEFAULT_ROOM.to_string());

        crate::store::validate_room_name(&default_room)
            .with_context(|| format!("invalid CAMELUP_ROOM: {default_room:?}"))?;

        Ok(Config {
            addr,
            token,
            data_dir: PathBuf::from(data_raw),
            dist_dir: PathBuf::from(dist_raw),
            default_room,
        })
    }
}

fn non_empty(value: Option<String>) -> Option<String> {
    value.map(|v| v.trim().to_string()).filter(|v| !v.is_empty())
}

fn load_token(lookup: &impl Fn(&str) -> Option<String>) -> Result<Token> {
    if let Some(raw) = non_empty(lookup("CAMELUP_TOKEN")) {
        return Token::parse(&raw).context("CAMELUP_TOKEN is not usable");
    }

    let path = match non_empty(lookup("CAMELUP_TOKEN_FILE")) {
        Some(p) => PathBuf::from(p),
        None => expand_home(DEFAULT_TOKEN_FILE),
    };

    let bytes = std::fs::read(&path).with_context(|| {
        format!(
            "no access token: set CAMELUP_TOKEN or write one to {} \
             (refusing to start without a token)",
            path.display()
        )
    })?;
    let text = String::from_utf8(bytes)
        .with_context(|| format!("token file {} is not valid UTF-8", path.display()))?;
    Token::parse(&text).with_context(|| format!("token file {} is not usable", path.display()))
}

fn expand_home(path: &str) -> PathBuf {
    if let Some(rest) = path.strip_prefix("~/") {
        let home = std::env::var("HOME").unwrap_or_else(|_| "/".to_string());
        return PathBuf::from(home).join(rest);
    }
    PathBuf::from(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn lookup_from(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let map: HashMap<String, String> = pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        move |key: &str| map.get(key).cloned()
    }

    #[test]
    fn fails_closed_when_token_is_missing() {
        let dir = tempfile::tempdir().expect("tempdir");
        let missing = dir.path().join("no-such-token-file");
        let missing = missing.display().to_string();
        let lookup = lookup_from(&[("CAMELUP_TOKEN_FILE", &missing)]);

        let err = Config::from_lookup(lookup).expect_err("missing token must fail closed");
        let rendered = format!("{err:#}");
        assert!(rendered.contains("no access token"), "{rendered}");
        assert!(rendered.contains("no-such-token-file"), "{rendered}");
    }

    #[test]
    fn rejects_short_token_from_env() {
        let lookup = lookup_from(&[("CAMELUP_TOKEN", "hunter2")]);
        let err = Config::from_lookup(lookup).expect_err("short token must fail closed");
        assert!(format!("{err:#}").contains("minimum is 16"), "{err:#}");
    }

    #[test]
    fn accepts_token_file_with_trailing_newline() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("token");
        std::fs::write(&path, "0123456789abcdef\n").expect("write token");
        let path = path.display().to_string();
        let lookup = lookup_from(&[("CAMELUP_TOKEN_FILE", &path), ("CAMELUP_DATA", "/tmp/x")]);
        let config = Config::from_lookup(lookup).expect("config");
        assert_eq!(config.default_room, DEFAULT_ROOM);
        assert_eq!(config.addr, DEFAULT_ADDR.parse().unwrap());
        assert!(config.token.matches("0123456789abcdef"));
    }

    #[test]
    fn env_token_wins_over_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("token");
        std::fs::write(&path, "aaaaaaaaaaaaaaaa\n").expect("write token");
        let path = path.display().to_string();
        let lookup = lookup_from(&[
            ("CAMELUP_TOKEN_FILE", &path),
            ("CAMELUP_TOKEN", "bbbbbbbbbbbbbbbb"),
        ]);
        let config = Config::from_lookup(lookup).expect("config");
        assert!(config.token.matches("bbbbbbbbbbbbbbbb"));
        assert!(!config.token.matches("aaaaaaaaaaaaaaaa"));
    }

    #[test]
    fn rejects_garbage_addr() {
        let lookup = lookup_from(&[
            ("CAMELUP_TOKEN", "0123456789abcdef"),
            ("CAMELUP_ADDR", "not-an-addr"),
        ]);
        let err = Config::from_lookup(lookup).expect_err("bad addr");
        assert!(format!("{err:#}").contains("CAMELUP_ADDR"), "{err:#}");
    }

    #[test]
    fn empty_env_token_falls_through_to_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("token");
        std::fs::write(&path, "0123456789abcdef").expect("write token");
        let path = path.display().to_string();
        let lookup = lookup_from(&[("CAMELUP_TOKEN", "   "), ("CAMELUP_TOKEN_FILE", &path)]);
        let config = Config::from_lookup(lookup).expect("config");
        assert!(config.token.matches("0123456789abcdef"));
    }
}
