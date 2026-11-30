//! Server boot configuration.

use std::net::SocketAddr;
use std::path::PathBuf;

use anyhow::{Context, Result};

pub const DEFAULT_ADDR: &str = "127.0.0.1:8099";
pub const DEFAULT_DATA_DIR: &str = "/var/lib/camelup";
pub const DEFAULT_DIST_DIR: &str = "dist";
pub const DEFAULT_PASSWORD_FILE: &str = "~/.hermes/credentials/camelup-v2-admin-password";

#[derive(Debug, Clone)]
pub struct Config {
    pub addr: SocketAddr,
    pub data_dir: PathBuf,
    pub dist_dir: PathBuf,
    pub password_file: PathBuf,
    pub secret_file: PathBuf,
}

impl Config {
    pub fn load() -> Result<Self> {
        Self::from_lookup(|key| std::env::var(key).ok())
    }

    pub fn from_lookup(lookup: impl Fn(&str) -> Option<String>) -> Result<Self> {
        let addr_raw =
            non_empty(lookup("CAMELUP_ADDR")).unwrap_or_else(|| DEFAULT_ADDR.to_string());
        let addr: SocketAddr = addr_raw
            .parse()
            .with_context(|| format!("invalid CAMELUP_ADDR: {addr_raw:?}"))?;

        let data_dir = PathBuf::from(
            non_empty(lookup("CAMELUP_DATA")).unwrap_or_else(|| DEFAULT_DATA_DIR.to_string()),
        );
        let dist_dir = PathBuf::from(
            non_empty(lookup("CAMELUP_DIST")).unwrap_or_else(|| DEFAULT_DIST_DIR.to_string()),
        );
        let password_file = match non_empty(lookup("CAMELUP_PASSWORD_FILE")) {
            Some(p) => expand_home(&p),
            None => expand_home(DEFAULT_PASSWORD_FILE),
        };
        let secret_file = match non_empty(lookup("CAMELUP_SECRET_FILE")) {
            Some(p) => expand_home(&p),
            None => data_dir.join("secret.key"),
        };

        Ok(Config {
            addr,
            data_dir,
            dist_dir,
            password_file,
            secret_file,
        })
    }
}

fn non_empty(value: Option<String>) -> Option<String> {
    value
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

fn expand_home(path: &str) -> PathBuf {
    if let Some(rest) = path.strip_prefix("~/") {
        let home = std::env::var("HOME").unwrap_or_else(|_| "/".to_string());
        return PathBuf::from(home).join(rest);
    }
    PathBuf::from(path)
}
