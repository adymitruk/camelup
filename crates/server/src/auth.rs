//! Admin scrypt password storage, HMAC-SHA256 signed cookies, and login rate limiting.
//!
//! Password file format (100% compatible with Node's `camelup-v2/server/auth.js`):
//!   `scrypt$<N>$<r>$<p>$<salt hex>$<hash hex>`
//! with default `N=16384 (log_n=14), r=8, p=1, keylen=64`.

use std::collections::HashMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{bail, Context, Result};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use camelup_core::sha256_hex;
use hmac::{Hmac, Mac};
use rand::RngCore;
use scrypt::{scrypt, Params};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use sha2::Sha256;
use subtle::ConstantTimeEq;

type HmacSha256 = Hmac<Sha256>;

pub const MIN_PASSWORD_LENGTH: usize = 8;
pub const MAX_PASSWORD_LENGTH: usize = 200;
const SCRYPT_N: u32 = 16384;
const SCRYPT_LOG_N: u8 = 14;
const SCRYPT_R: u32 = 8;
const SCRYPT_P: u32 = 1;
const SCRYPT_KEYLEN: usize = 64;

pub const ADMIN_COOKIE: &str = "camelup_admin";
pub const LEGACY_ADMIN_COOKIE: &str = "camelup_v2_admin";
pub const PLAYER_COOKIE: &str = "camelup_player";
pub const LEGACY_PLAYER_COOKIE: &str = "camelup_v2_player";

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub fn random_hex(num_bytes: usize) -> String {
    let mut bytes = vec![0u8; num_bytes];
    rand::rng().fill_bytes(&mut bytes);
    hex::encode(bytes)
}

pub fn read_or_create_secret(path: &Path) -> Result<String> {
    if let Ok(raw) = fs::read_to_string(path) {
        let trimmed = raw.trim();
        if trimmed.len() >= 32 {
            return Ok(trimmed.to_string());
        }
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let secret = random_hex(32);
    fs::write(path, format!("{secret}\n"))?;
    let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
    Ok(secret)
}

pub fn is_hashed(value: &str) -> bool {
    value.starts_with("scrypt$")
}

pub fn hash_password(password: &str) -> Result<String> {
    let mut salt = [0u8; 16];
    rand::rng().fill_bytes(&mut salt);
    let params = Params::new(SCRYPT_LOG_N, SCRYPT_R, SCRYPT_P, SCRYPT_KEYLEN)
        .map_err(|e| anyhow::anyhow!("scrypt params: {e}"))?;
    let mut dk = [0u8; SCRYPT_KEYLEN];
    scrypt(password.as_bytes(), &salt, &params, &mut dk)
        .map_err(|e| anyhow::anyhow!("scrypt hash: {e}"))?;
    Ok(format!(
        "scrypt${SCRYPT_N}${SCRYPT_R}${SCRYPT_P}${}${}",
        hex::encode(salt),
        hex::encode(dk)
    ))
}

pub fn verify_password(password: &str, stored: &str) -> bool {
    if !is_hashed(stored) {
        return false;
    }
    let parts: Vec<&str> = stored.split('$').collect();
    if parts.len() != 6 {
        return false;
    }
    let Ok(n) = parts[1].parse::<u32>() else {
        return false;
    };
    if n == 0 || !n.is_power_of_two() {
        return false;
    }
    let log_n = n.trailing_zeros() as u8;
    let Ok(r) = parts[2].parse::<u32>() else {
        return false;
    };
    let Ok(p) = parts[3].parse::<u32>() else {
        return false;
    };
    let Ok(salt) = hex::decode(parts[4]) else {
        return false;
    };
    let Ok(expected) = hex::decode(parts[5]) else {
        return false;
    };
    if expected.is_empty() || expected.len() > 256 {
        return false;
    }
    let Ok(params) = Params::new(log_n, r, p, expected.len()) else {
        return false;
    };
    let mut actual = vec![0u8; expected.len()];
    if scrypt(password.as_bytes(), &salt, &params, &mut actual).is_err() {
        return false;
    }
    bool::from(actual.ct_eq(&expected))
}

fn read_stored_password(file: &Path) -> Option<String> {
    fs::read_to_string(file)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

pub fn ensure_migrated(file: &Path) -> bool {
    let Some(stored) = read_stored_password(file) else {
        return false;
    };
    if is_hashed(&stored) {
        return true;
    }
    if let Ok(hashed) = hash_password(&stored) {
        if let Some(parent) = file.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if fs::write(file, format!("{hashed}\n")).is_ok() {
            let _ = fs::set_permissions(file, fs::Permissions::from_mode(0o600));
            return true;
        }
    }
    false
}

pub fn is_configured(file: &Path) -> bool {
    ensure_migrated(file)
}

pub fn set_password(file: &Path, password: &str) -> Result<()> {
    if password.chars().count() < MIN_PASSWORD_LENGTH {
        bail!("Password must be at least {MIN_PASSWORD_LENGTH} characters.");
    }
    if password.chars().count() > MAX_PASSWORD_LENGTH {
        bail!("Password must be at most {MAX_PASSWORD_LENGTH} characters.");
    }
    let hashed = hash_password(password)?;
    if let Some(parent) = file.parent() {
        fs::create_dir_all(parent).context("create password dir")?;
    }
    fs::write(file, format!("{hashed}\n")).context("write password file")?;
    let _ = fs::set_permissions(file, fs::Permissions::from_mode(0o600));
    Ok(())
}

pub fn check_password(file: &Path, password: &str) -> bool {
    let Some(stored) = read_stored_password(file) else {
        return false;
    };
    verify_password(password, &stored)
}

pub fn password_fingerprint(file: &Path) -> String {
    match read_stored_password(file) {
        Some(raw) => sha256_hex(raw.as_bytes())[..16].to_string(),
        None => "none".to_string(),
    }
}

// ---------------------------------------------------------------------------
// Signed cookies
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlayerCookiePayload {
    pub sid: String,
    pub table_id: String,
    pub iat: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AdminCookiePayload {
    pub admin: bool,
    pub pwf: String,
    pub iat: u64,
}

pub fn sign_cookie<T: Serialize>(secret: &str, obj: &T) -> String {
    let json = serde_json::to_vec(obj).unwrap_or_default();
    let body = URL_SAFE_NO_PAD.encode(json);
    let mut mac =
        HmacSha256::new_from_slice(secret.as_bytes()).expect("HMAC accepts any key length");
    mac.update(body.as_bytes());
    let sig = URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes());
    format!("{body}.{sig}")
}

pub fn verify_cookie<T: DeserializeOwned>(
    secret: &str,
    raw: &str,
    max_age_ms: Option<u64>,
) -> Option<(T, u64)> {
    let (body, sig) = raw.rsplit_once('.')?;
    let mut mac = HmacSha256::new_from_slice(secret.as_bytes()).ok()?;
    mac.update(body.as_bytes());
    let expected = URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes());
    if !bool::from(sig.as_bytes().ct_eq(expected.as_bytes())) {
        return None;
    }
    let decoded = URL_SAFE_NO_PAD.decode(body).ok()?;
    let val: serde_json::Value = serde_json::from_slice(&decoded).ok()?;
    let iat = val.get("iat").and_then(|v| v.as_u64()).unwrap_or(0);
    if let Some(max_age) = max_age_ms {
        if iat > 0 && now_ms().saturating_sub(iat) > max_age {
            return None;
        }
    }
    let parsed: T = serde_json::from_value(val).ok()?;
    Some((parsed, iat))
}

pub fn parse_cookies(header: &str) -> HashMap<String, Vec<String>> {
    let mut out: HashMap<String, Vec<String>> = HashMap::new();
    for part in header.split(';') {
        let Some((k, v)) = part.split_once('=') else {
            continue;
        };
        let key = k.trim().to_string();
        let val = percent_decode(v.trim());
        out.entry(key).or_default().push(val);
    }
    out
}

pub fn cookie_value_any(header: &str, names: &[&str]) -> Option<String> {
    cookie_values_any(header, names).into_iter().last()
}

/// Returns all non-empty values matching any of `names`, preserving header order
/// (per RFC 6265, more specific cookie paths appear earlier).
pub fn cookie_values_any(header: &str, names: &[&str]) -> Vec<String> {
    let map = parse_cookies(header);
    let mut out = Vec::new();
    for name in names {
        if let Some(vals) = map.get(*name) {
            for v in vals {
                if !v.is_empty() {
                    out.push(v.clone());
                }
            }
        }
    }
    out
}

pub fn format_set_cookie(name: &str, value: &str, max_age_sec: u64, secure: bool) -> String {
    let mut s = format!(
        "{name}={}; Path=/; Max-Age={max_age_sec}; SameSite=Lax; HttpOnly",
        percent_encode(value)
    );
    if secure {
        s.push_str("; Secure");
    }
    s
}

fn percent_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            _ => {
                use std::fmt::Write as _;
                let _ = write!(&mut out, "%{b:02X}");
            }
        }
    }
    out
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex_str) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                if let Ok(val) = u8::from_str_radix(hex_str, 16) {
                    out.push(val);
                    i += 3;
                    continue;
                }
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

// ---------------------------------------------------------------------------
// Login rate limiter (8 failures / 10 min per IP)
// ---------------------------------------------------------------------------

#[derive(Default)]
pub struct LoginRateLimiter {
    inner: Mutex<HashMap<String, (u32, u64)>>,
}

impl LoginRateLimiter {
    pub fn is_limited(&self, ip: &str) -> bool {
        let now = now_ms();
        let guard = self.inner.lock().unwrap();
        if let Some(&(count, reset_at)) = guard.get(ip) {
            return reset_at > now && count >= 8;
        }
        false
    }

    pub fn record_failure(&self, ip: &str) {
        let now = now_ms();
        let mut guard = self.inner.lock().unwrap();
        let count = match guard.get(ip) {
            Some(&(c, reset_at)) if reset_at > now => c + 1,
            _ => 1,
        };
        guard.insert(ip.to_string(), (count, now + 10 * 60 * 1000));
    }

    pub fn clear(&self, ip: &str) {
        self.inner.lock().unwrap().remove(ip);
    }
}

// ---------------------------------------------------------------------------
// Share token generator (CML-XXXX-XXXX)
// ---------------------------------------------------------------------------

const TOKEN_ALPHABET: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";

pub fn new_share_token() -> String {
    let mut rng = rand::rng();
    let mut part = |n: usize| -> String {
        let mut s = String::with_capacity(n);
        for _ in 0..n {
            let mut b = [0u8; 1];
            rng.fill_bytes(&mut b);
            let idx = (b[0] as usize) % TOKEN_ALPHABET.len();
            s.push(TOKEN_ALPHABET[idx] as char);
        }
        s
    };
    format!("CML-{}-{}", part(4), part(4))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scrypt_hash_and_verify_roundtrip() {
        let hashed = hash_password("desert-camels-2026").unwrap();
        assert!(hashed.starts_with("scrypt$16384$8$1$"));
        assert!(verify_password("desert-camels-2026", &hashed));
        assert!(!verify_password("wrong-password", &hashed));
    }

    #[test]
    fn cookie_sign_and_verify_roundtrip() {
        let secret = "0123456789abcdef0123456789abcdef";
        let payload = PlayerCookiePayload {
            sid: "abc123".into(),
            table_id: "G-123".into(),
            iat: now_ms(),
        };
        let signed = sign_cookie(secret, &payload);
        let (decoded, _) = verify_cookie::<PlayerCookiePayload>(secret, &signed, Some(60_000)).unwrap();
        assert_eq!(decoded.sid, "abc123");
        assert_eq!(decoded.table_id, "G-123");
        assert!(verify_cookie::<PlayerCookiePayload>("other-secret", &signed, None).is_none());
    }
}
