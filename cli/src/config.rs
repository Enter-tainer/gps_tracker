use std::fs;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::error::{CliError, Result};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoredCredentials {
    pub url: String,
    pub resource: String,
    pub issuer: String,
    pub client_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub client_secret: Option<String>,
    pub authorization_endpoint: String,
    pub token_endpoint: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub registration_endpoint: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revocation_endpoint: Option<String>,
    pub redirect_uri: String,
    pub access_token: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub refresh_token: Option<String>,
    pub expires_at: i64,
    pub email: Option<String>,
    pub sub: Option<String>,
    pub updated_at: i64,
}

fn home_dir() -> PathBuf {
    #[cfg(windows)]
    {
        if let Ok(v) = std::env::var("USERPROFILE") {
            if !v.trim().is_empty() {
                return PathBuf::from(v);
            }
        }
    }
    if let Ok(v) = std::env::var("HOME") {
        if !v.trim().is_empty() {
            return PathBuf::from(v);
        }
    }
    PathBuf::from(".")
}

pub fn get_data_dir() -> PathBuf {
    if let Ok(v) = std::env::var("TRACEVEIL_CONFIG_DIR") {
        let t = v.trim();
        if !t.is_empty() {
            return PathBuf::from(t);
        }
    }
    #[cfg(target_os = "windows")]
    {
        let base = std::env::var("LOCALAPPDATA")
            .ok()
            .filter(|v| !v.trim().is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| home_dir().join("AppData").join("Local"));
        base.join("traceveil")
    }
    #[cfg(target_os = "macos")]
    {
        home_dir()
            .join("Library")
            .join("Application Support")
            .join("traceveil")
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        let base = std::env::var("XDG_DATA_HOME")
            .ok()
            .filter(|v| !v.trim().is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| home_dir().join(".local").join("share"));
        base.join("traceveil")
    }
}

pub fn get_cache_dir() -> PathBuf {
    if let Ok(v) = std::env::var("TRACEVEIL_CACHE_DIR") {
        let t = v.trim();
        if !t.is_empty() {
            return PathBuf::from(t);
        }
    }
    if let Ok(xdg) = std::env::var("XDG_CACHE_HOME") {
        let t = xdg.trim();
        if !t.is_empty() {
            return PathBuf::from(t).join("traceveil");
        }
    }
    #[cfg(target_os = "windows")]
    {
        let base = std::env::var("LOCALAPPDATA")
            .ok()
            .filter(|v| !v.trim().is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| home_dir().join("AppData").join("Local"));
        base.join("traceveil").join("cache")
    }
    #[cfg(not(target_os = "windows"))]
    {
        home_dir().join(".cache").join("traceveil")
    }
}

pub fn get_credentials_path() -> PathBuf {
    if let Ok(v) = std::env::var("TRACEVEIL_AUTH_FILE") {
        let t = v.trim();
        if !t.is_empty() {
            let p = PathBuf::from(t);
            if p.is_absolute() {
                return p;
            }
            if let Ok(cwd) = std::env::current_dir() {
                return cwd.join(p);
            }
            return p;
        }
    }
    get_data_dir().join("oauth.json")
}

pub fn get_blob_cache_dir() -> PathBuf {
    get_cache_dir().join("blobs")
}

pub fn normalize_base_url(raw: &str) -> Result<String> {
    let trimmed = raw.trim().trim_end_matches('/');
    let lower = trimmed.to_ascii_lowercase();
    if !lower.starts_with("http://") && !lower.starts_with("https://") {
        return Err(CliError::Message(format!(
            "Invalid URL (must start with http:// or https://): {raw}"
        )));
    }
    Ok(trimmed.to_string())
}

pub fn load_credentials() -> Option<StoredCredentials> {
    let path = get_credentials_path();
    let content = fs::read_to_string(&path).ok()?;
    let parsed: StoredCredentials = serde_json::from_str(&content).ok()?;
    if parsed.url.is_empty() || parsed.access_token.is_empty() || parsed.token_endpoint.is_empty() {
        return None;
    }
    Some(parsed)
}

pub fn save_credentials(creds: &StoredCredentials) -> Result<()> {
    let path = get_credentials_path();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
        }
    }
    let json = serde_json::to_string_pretty(creds)
        .map_err(|e| CliError::Message(format!("Failed to serialize credentials: {e}")))?;
    fs::write(&path, format!("{json}\n"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o600));
    }
    Ok(())
}

pub fn remove_credentials() -> bool {
    let path = get_credentials_path();
    if !path.exists() {
        return false;
    }
    fs::remove_file(&path).is_ok()
}
