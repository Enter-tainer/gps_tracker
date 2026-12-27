use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::Stdio;
use std::time::{Duration, Instant};

use base64::Engine;
use chrono::Utc;
use rand::rngs::OsRng;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use url::Url;

use crate::config::{normalize_base_url, save_credentials, StoredCredentials};
use crate::error::{CliError, Result};
use crate::http::{http_request, HttpRequestInit};

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct ProtectedResourceMetadata {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resource: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protected: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub team_domain: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub authorization_servers: Option<Vec<String>>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct OAuthAsMetadata {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub issuer: Option<String>,
    #[serde(default)]
    pub authorization_endpoint: String,
    #[serde(default)]
    pub token_endpoint: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_authorization_endpoint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub registration_endpoint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revocation_endpoint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code_challenge_methods_supported: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grant_types_supported: Option<Vec<String>>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct DeviceAuthResponse {
    #[serde(default)]
    pub device_code: String,
    #[serde(default)]
    pub user_code: String,
    #[serde(default)]
    pub verification_uri: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verification_uri_complete: Option<String>,
    #[serde(default)]
    pub expires_in: Option<u64>,
    #[serde(default)]
    pub interval: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_description: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct TokenEndpointResponse {
    #[serde(default)]
    pub access_token: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refresh_token: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_in: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_description: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PkcePair {
    pub verifier: String,
    pub challenge: String,
}

#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone)]
pub enum ManagedDiscoveryResult {
    LocalDev {
        base_url: String,
    },
    Managed {
        base_url: String,
        resource: String,
        authorization_server: String,
        as_meta: OAuthAsMetadata,
    },
}

impl ManagedDiscoveryResult {
    pub fn is_local_dev(&self) -> bool {
        matches!(self, ManagedDiscoveryResult::LocalDev { .. })
    }
}

#[derive(Debug, Clone, Default)]
pub struct LoginOptions {
    pub url: String,
    pub port: Option<u16>,
    pub redirect_host: Option<String>,
    pub redirect_uri: Option<String>,
    pub resource: Option<String>,
    pub scope: Option<String>,
    pub pkce: bool,
    pub manual: bool,
    pub no_browser: bool,
    pub timeout_sec: Option<u64>,
    pub client_id: Option<String>,
}

impl LoginOptions {
    pub fn new(url: impl Into<String>) -> Self {
        Self {
            url: url.into(),
            ..Self::default()
        }
    }
}

pub fn generate_code_challenge_s256(verifier: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(verifier.as_bytes());
    let digest = hasher.finalize();
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(digest)
}

pub fn generate_pkce_pair() -> PkcePair {
    // Cloudflare Access Managed OAuth requires code_challenge to start with [a-zA-Z0-9].
    loop {
        let mut bytes = [0u8; 48];
        let mut rng = OsRng;
        rng.fill_bytes(&mut bytes);
        let verifier = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes);
        let challenge = generate_code_challenge_s256(&verifier);
        if challenge
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphanumeric())
        {
            return PkcePair {
                verifier,
                challenge,
            };
        }
    }
}

pub fn generate_state() -> String {
    let mut bytes = [0u8; 16];
    let mut rng = OsRng;
    rng.fill_bytes(&mut bytes);
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

pub fn decode_jwt_payload(token: &str) -> Option<Value> {
    let parts: Vec<&str> = token.split('.').collect();
    if parts.len() != 3 {
        return None;
    }
    let payload_b64 = parts[1].trim_end_matches('=');
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(payload_b64)
        .ok()?;
    let parsed: Value = serde_json::from_slice(&bytes).ok()?;
    match parsed {
        Value::Object(_) | Value::Array(_) => Some(parsed),
        _ => None,
    }
}

pub fn open_browser_url(url: &str) -> bool {
    // On Windows, `cmd /c start` splits on `&` and corrupts OAuth query params.
    // `rundll32 url.dll,FileProtocolHandler` passes the URL as a single argv safely.
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        std::process::Command::new("rundll32")
            .args(["url.dll,FileProtocolHandler", url])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .is_ok()
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg(url)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .is_ok()
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        std::process::Command::new("xdg-open")
            .arg(url)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .is_ok()
    }
}

fn escape_html(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

fn parse_resource_metadata_url(www_authenticate: &str) -> Option<String> {
    let lower = www_authenticate.to_ascii_lowercase();
    let key = "resource_metadata=\"";
    let mut search_from = 0usize;
    while let Some(rel) = lower[search_from..].find(key) {
        let start = search_from + rel + key.len();
        let end_rel = www_authenticate[start..].find('"')?;
        if end_rel > 0 {
            return Some(www_authenticate[start..start + end_rel].to_string());
        }
        search_from = start + 1;
    }
    None
}

fn json_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

fn default_http_headers(accept: &str) -> HashMap<String, String> {
    let mut headers = HashMap::new();
    headers.insert("Accept".to_string(), accept.to_string());
    headers
}

pub fn discover_managed_oauth(raw_url: &str) -> Result<ManagedDiscoveryResult> {
    let base_url = normalize_base_url(raw_url)?;
    let probe_url = format!("{base_url}/api/agent/me");
    let probe = http_request(
        &probe_url,
        HttpRequestInit {
            method: "GET".to_string(),
            headers: default_http_headers("application/json"),
            body: None,
            follow_redirects: false,
            timeout_ms: 30_000,
            attempts: 3,
        },
    )?;

    if probe.status == 200 {
        let mut local_dev = false;
        if let Ok(value) = probe.json::<Value>() {
            if let Some(v) = value.get("local_dev") {
                local_dev = json_truthy(v);
            }
        }
        if local_dev {
            return Ok(ManagedDiscoveryResult::LocalDev { base_url });
        }
        return Err(CliError::Message(format!(
            "{base_url} returned HTTP 200 without Cloudflare Access protection. Ensure Cloudflare Access is enabled on this hostname."
        )));
    }

    let mut resource_metadata_url =
        format!("{base_url}/.well-known/cloudflare-access-protected-resource/");
    let www_auth = probe.header("www-authenticate").unwrap_or("");
    if let Some(matched) = parse_resource_metadata_url(www_auth) {
        resource_metadata_url = matched;
    } else if (300..400).contains(&probe.status) {
        return Err(CliError::Message(format!(
            "Received HTTP {} redirect without OAuth metadata. Enable \"Managed OAuth (Beta)\" in Cloudflare Zero Trust -> Access -> Applications -> Settings -> OAuth.",
            probe.status
        )));
    }

    let pr_resp = http_request(
        &resource_metadata_url,
        HttpRequestInit {
            method: "GET".to_string(),
            headers: default_http_headers("application/json"),
            body: None,
            follow_redirects: true,
            timeout_ms: 30_000,
            attempts: 3,
        },
    )?;
    if !pr_resp.ok() {
        return Err(CliError::Message(format!(
            "Failed to fetch protected resource metadata from {resource_metadata_url} (HTTP {})",
            pr_resp.status
        )));
    }
    let pr_text = pr_resp.text();
    let pr_meta: ProtectedResourceMetadata = serde_json::from_str(&pr_text).map_err(|e| {
        CliError::Message(format!(
            "Invalid protected resource metadata from {resource_metadata_url}: {e}"
        ))
    })?;

    let auth_server = pr_meta
        .authorization_servers
        .as_ref()
        .and_then(|servers| servers.first())
        .map(String::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| {
            pr_meta
                .team_domain
                .as_deref()
                .filter(|d| !d.is_empty())
                .map(|domain| format!("https://{domain}"))
        })
        .unwrap_or_default();
    if auth_server.is_empty() {
        return Err(CliError::Message(format!(
            "Protected resource metadata missing authorization_servers: {}",
            serde_json::to_string(&pr_meta).unwrap_or_else(|_| "{}".to_string())
        )));
    }

    let normalized_as = auth_server.trim_end_matches('/').to_string();
    let as_meta_url = format!("{normalized_as}/.well-known/oauth-authorization-server");
    let as_resp = http_request(
        &as_meta_url,
        HttpRequestInit {
            method: "GET".to_string(),
            headers: default_http_headers("application/json"),
            body: None,
            follow_redirects: true,
            timeout_ms: 30_000,
            attempts: 3,
        },
    )?;
    if !as_resp.ok() {
        return Err(CliError::Message(format!(
            "Failed to fetch OAuth authorization server metadata from {as_meta_url} (HTTP {})",
            as_resp.status
        )));
    }
    let as_text = as_resp.text();
    let as_meta: OAuthAsMetadata = serde_json::from_str(&as_text).map_err(|e| {
        CliError::Message(format!(
            "Invalid OAuth authorization server metadata from {as_meta_url}: {e}"
        ))
    })?;
    let has_device = as_meta
        .device_authorization_endpoint
        .as_deref()
        .is_some_and(|s| !s.is_empty());
    if as_meta.token_endpoint.is_empty()
        || (as_meta.authorization_endpoint.is_empty() && !has_device)
    {
        return Err(CliError::Message(format!(
            "OAuth authorization server metadata missing required endpoints at {as_meta_url}"
        )));
    }

    let mut resource = base_url.clone();
    if let Some(raw_resource) = pr_meta
        .resource
        .as_deref()
        .map(str::trim)
        .filter(|r| !r.is_empty())
    {
        if let Ok(url) = Url::parse(raw_resource) {
            resource = url.origin().ascii_serialization();
        }
    }

    Ok(ManagedDiscoveryResult::Managed {
        base_url,
        resource,
        authorization_server: normalized_as,
        as_meta,
    })
}

struct RegisteredClient {
    client_id: String,
    client_secret: Option<String>,
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    text.chars().take(max_chars).collect()
}

const DEVICE_GRANT_TYPE: &str = "urn:ietf:params:oauth:grant-type:device_code";

fn register_device_client(registration_endpoint: &str, resource: &str) -> Result<RegisteredClient> {
    let attempts = [
        serde_json::json!({
            "token_endpoint_auth_method": "none",
            "grant_types": [DEVICE_GRANT_TYPE, "refresh_token"],
            "client_name": "Traceveil CLI",
            "resource": resource
        }),
        serde_json::json!({
            "token_endpoint_auth_method": "none",
            "grant_types": [DEVICE_GRANT_TYPE, "refresh_token"],
            "client_name": "Traceveil CLI"
        }),
        serde_json::json!({
            "token_endpoint_auth_method": "none",
            "grant_types": [DEVICE_GRANT_TYPE],
            "client_name": "Traceveil CLI"
        }),
        serde_json::json!({
            "redirect_uris": ["http://localhost:8400/callback"],
            "token_endpoint_auth_method": "none",
            "grant_types": [DEVICE_GRANT_TYPE, "authorization_code", "refresh_token"],
            "response_types": ["code"],
            "client_name": "Traceveil CLI",
            "resource": resource
        }),
    ];

    let mut last_err = String::new();
    for body in attempts {
        let body_text = serde_json::to_string(&body).map_err(|e| {
            CliError::Message(format!(
                "Failed to serialize device client registration: {e}"
            ))
        })?;
        let mut headers = HashMap::new();
        headers.insert("Content-Type".to_string(), "application/json".to_string());
        headers.insert("Accept".to_string(), "application/json".to_string());
        let resp = http_request(
            registration_endpoint,
            HttpRequestInit {
                method: "POST".to_string(),
                headers,
                body: Some(body_text.into_bytes()),
                follow_redirects: true,
                timeout_ms: 30_000,
                attempts: 3,
            },
        )?;
        let text = resp.text();
        if resp.ok() {
            if let Ok(value) = serde_json::from_str::<Value>(&text) {
                if let Some(client_id) = value
                    .get("client_id")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.is_empty())
                {
                    return Ok(RegisteredClient {
                        client_id: client_id.to_string(),
                        client_secret: value
                            .get("client_secret")
                            .and_then(|v| v.as_str())
                            .map(str::to_string),
                    });
                }
            }
        }
        last_err = format!("HTTP {}: {}", resp.status, truncate_chars(&text, 300));
    }

    Err(CliError::Message(format!(
        "Dynamic Client Registration for Device Flow failed ({last_err}). Ensure Managed OAuth and Device Authorization are enabled in Cloudflare Access."
    )))
}

fn request_device_code(
    device_endpoint: &str,
    client_id: &str,
    resource: &str,
    scope: Option<&str>,
) -> Result<DeviceAuthResponse> {
    let mut form = url::form_urlencoded::Serializer::new(String::new());
    form.append_pair("client_id", client_id);
    form.append_pair("resource", resource);
    if let Some(sc) = scope.map(str::trim).filter(|s| !s.is_empty()) {
        form.append_pair("scope", sc);
    }
    let body = form.finish();

    let mut headers = HashMap::new();
    headers.insert(
        "Content-Type".to_string(),
        "application/x-www-form-urlencoded".to_string(),
    );
    headers.insert("Accept".to_string(), "application/json".to_string());
    let resp = http_request(
        device_endpoint,
        HttpRequestInit {
            method: "POST".to_string(),
            headers,
            body: Some(body.into_bytes()),
            follow_redirects: true,
            timeout_ms: 30_000,
            attempts: 3,
        },
    )?;
    let text = resp.text();
    let data: DeviceAuthResponse = serde_json::from_str(&text).map_err(|_| {
        CliError::Message(format!(
            "Device authorization endpoint returned non-JSON (HTTP {}): {}",
            resp.status,
            truncate_chars(&text, 300)
        ))
    })?;
    if !resp.ok()
        || data.error.as_deref().is_some_and(|e| !e.is_empty())
        || data.device_code.is_empty()
        || data.user_code.is_empty()
        || data.verification_uri.is_empty()
    {
        let detail = data
            .error_description
            .as_deref()
            .filter(|s| !s.is_empty())
            .or_else(|| data.error.as_deref().filter(|s| !s.is_empty()))
            .map(str::to_string)
            .unwrap_or_else(|| truncate_chars(&text, 300));
        return Err(CliError::Message(format!(
            "Device authorization failed ({}): {detail}",
            resp.status
        )));
    }
    Ok(data)
}

fn poll_device_token(
    token_endpoint: &str,
    client_id: &str,
    client_secret: Option<&str>,
    device_code: &str,
    resource: &str,
    interval_sec: u64,
    expires_in_sec: u64,
) -> Result<TokenEndpointResponse> {
    let mut poll_interval = Duration::from_secs(interval_sec.max(1));
    let deadline = Instant::now() + Duration::from_secs(expires_in_sec.max(10));

    loop {
        if Instant::now() >= deadline {
            return Err(CliError::Message(
                "Device authorization timed out before approval. Please run `traceveil auth login` again."
                    .to_string(),
            ));
        }
        let sleep_dur = poll_interval.min(deadline.saturating_duration_since(Instant::now()));
        if !sleep_dur.is_zero() {
            std::thread::sleep(sleep_dur);
        }

        let mut form = url::form_urlencoded::Serializer::new(String::new());
        form.append_pair("grant_type", DEVICE_GRANT_TYPE);
        form.append_pair("device_code", device_code);
        form.append_pair("client_id", client_id);
        form.append_pair("resource", resource);
        if let Some(secret) = client_secret.filter(|s| !s.is_empty()) {
            form.append_pair("client_secret", secret);
        }
        let body = form.finish();

        let mut headers = HashMap::new();
        headers.insert(
            "Content-Type".to_string(),
            "application/x-www-form-urlencoded".to_string(),
        );
        headers.insert("Accept".to_string(), "application/json".to_string());
        let resp = http_request(
            token_endpoint,
            HttpRequestInit {
                method: "POST".to_string(),
                headers,
                body: Some(body.into_bytes()),
                follow_redirects: true,
                timeout_ms: 30_000,
                attempts: 2,
            },
        )?;
        let text = resp.text();
        let data: TokenEndpointResponse = match serde_json::from_str(&text) {
            Ok(d) => d,
            Err(_) => {
                return Err(CliError::Message(format!(
                    "Token endpoint returned non-JSON (HTTP {}): {}",
                    resp.status,
                    truncate_chars(&text, 300)
                )));
            }
        };

        if resp.ok() && !data.access_token.is_empty() {
            return Ok(data);
        }

        match data.error.as_deref() {
            Some("authorization_pending") => continue,
            Some("slow_down") => {
                poll_interval += Duration::from_secs(5);
                continue;
            }
            Some("expired_token") => {
                return Err(CliError::Message(
                    "Device authorization code expired. Please run `traceveil auth login` again."
                        .to_string(),
                ));
            }
            Some("access_denied") => {
                return Err(CliError::Message(
                    "Device authorization was denied by user.".to_string(),
                ));
            }
            _ => {
                let detail = data
                    .error_description
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .or_else(|| data.error.as_deref().filter(|s| !s.is_empty()))
                    .map(str::to_string)
                    .unwrap_or_else(|| truncate_chars(&text, 300));
                return Err(CliError::Message(format!(
                    "Device token polling failed ({}): {detail}",
                    resp.status
                )));
            }
        }
    }
}

fn register_dynamic_client(
    registration_endpoint: &str,
    redirect_uri: &str,
    resource: &str,
) -> Result<RegisteredClient> {
    let attempts = [
        serde_json::json!({
            "redirect_uris": [redirect_uri],
            "token_endpoint_auth_method": "none",
            "grant_types": ["authorization_code", "refresh_token"],
            "response_types": ["code"],
            "client_name": "Traceveil CLI",
            "resource": resource
        }),
        serde_json::json!({
            "redirect_uris": [redirect_uri],
            "token_endpoint_auth_method": "none",
            "grant_types": ["authorization_code"],
            "response_types": ["code"],
            "client_name": "Traceveil CLI"
        }),
    ];

    let mut last_err = String::new();
    for body in attempts {
        let body_text = serde_json::to_string(&body).map_err(|e| {
            CliError::Message(format!("Failed to serialize client registration: {e}"))
        })?;
        let mut headers = HashMap::new();
        headers.insert("Content-Type".to_string(), "application/json".to_string());
        headers.insert("Accept".to_string(), "application/json".to_string());
        let resp = http_request(
            registration_endpoint,
            HttpRequestInit {
                method: "POST".to_string(),
                headers,
                body: Some(body_text.into_bytes()),
                follow_redirects: true,
                timeout_ms: 30_000,
                attempts: 3,
            },
        )?;
        let text = resp.text();
        let mut parsed: Option<RegisteredClient> = None;
        if let Ok(value) = serde_json::from_str::<Value>(&text) {
            if let Some(client_id) = value
                .get("client_id")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
            {
                parsed = Some(RegisteredClient {
                    client_id: client_id.to_string(),
                    client_secret: value
                        .get("client_secret")
                        .and_then(|v| v.as_str())
                        .map(str::to_string),
                });
            }
        }
        if resp.ok() {
            if let Some(client) = parsed {
                return Ok(client);
            }
        }
        last_err = format!("HTTP {}: {}", resp.status, truncate_chars(&text, 300));
    }

    Err(CliError::Message(format!(
        "Dynamic Client Registration failed ({last_err}). Ensure Managed OAuth and localhost/loopback clients are enabled in Cloudflare Access."
    )))
}

fn listen_on_port_range(preferred_port: u16) -> Result<(TcpListener, u16)> {
    if preferred_port == 0 {
        let listener = TcpListener::bind(("127.0.0.1", 0))
            .map_err(|e| CliError::Message(format!("Failed to bind loopback listener: {e}")))?;
        let port = listener
            .local_addr()
            .map_err(|e| CliError::Message(format!("Failed to read listener address: {e}")))?
            .port();
        return Ok((listener, port));
    }

    let tries = 10u32;
    let mut attempt = 0u32;
    loop {
        let port = preferred_port as u32 + attempt;
        if port > u16::MAX as u32 {
            return Err(CliError::Message(format!(
                "Failed to bind loopback listener: port out of range ({port})"
            )));
        }
        match TcpListener::bind(("127.0.0.1", port as u16)) {
            Ok(listener) => return Ok((listener, port as u16)),
            Err(err) if err.kind() == io::ErrorKind::AddrInUse && attempt < tries => {
                attempt += 1;
            }
            Err(err) => {
                return Err(CliError::Message(format!(
                    "Failed to bind loopback listener: {err}"
                )));
            }
        }
    }
}

fn query_param(url: &Url, name: &str) -> Option<String> {
    url.query_pairs()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.into_owned())
}

fn send_http_response(stream: &mut TcpStream, status: u16, content_type: Option<&str>, body: &str) {
    let reason = match status {
        200 => "OK",
        400 => "Bad Request",
        404 => "Not Found",
        _ => "Status",
    };
    let mut head = format!("HTTP/1.1 {status} {reason}\r\n");
    if let Some(ct) = content_type {
        head.push_str(&format!("Content-Type: {ct}\r\n"));
    }
    head.push_str(&format!(
        "Content-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    ));
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(body.as_bytes());
    let _ = stream.flush();
}

fn read_request_target(stream: &mut TcpStream) -> Option<String> {
    let mut buf: Vec<u8> = Vec::new();
    let mut tmp = [0u8; 4096];
    loop {
        match stream.read(&mut tmp) {
            Ok(0) => return None,
            Ok(n) => {
                buf.extend_from_slice(&tmp[..n]);
                if buf.windows(4).any(|w| w == b"\r\n\r\n") {
                    break;
                }
                if buf.len() > 64 * 1024 {
                    break;
                }
            }
            Err(_) => return None,
        }
    }
    let line_end = buf
        .windows(2)
        .position(|w| w == b"\r\n")
        .unwrap_or(buf.len());
    let line = String::from_utf8_lossy(&buf[..line_end]).into_owned();
    line.split_whitespace().nth(1).map(str::to_string)
}

enum CallbackOutcome {
    Continue,
    Success(String),
    Failed(String),
}

fn handle_callback_connection(
    mut stream: TcpStream,
    callback_path: &str,
    expected_state: &str,
) -> CallbackOutcome {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    let Some(target) = read_request_target(&mut stream) else {
        return CallbackOutcome::Continue;
    };
    let full = if target.starts_with("http://") || target.starts_with("https://") {
        target.clone()
    } else if target.starts_with('/') {
        format!("http://127.0.0.1{target}")
    } else {
        format!("http://127.0.0.1/{target}")
    };
    let Ok(url) = Url::parse(&full) else {
        send_http_response(
            &mut stream,
            400,
            Some("text/html; charset=utf-8"),
            "<h2>Missing authorization code</h2>",
        );
        return CallbackOutcome::Continue;
    };

    if url.path() != callback_path {
        send_http_response(&mut stream, 404, None, "Not found");
        return CallbackOutcome::Continue;
    }

    let code = query_param(&url, "code");
    let state = query_param(&url, "state");
    let err = query_param(&url, "error");
    let err_desc = query_param(&url, "error_description").unwrap_or_default();

    if let Some(err) = err.filter(|e| !e.is_empty()) {
        let html = format!(
            "<h2>Authorization Failed</h2><p>{}: {}</p>",
            escape_html(&err),
            escape_html(&err_desc)
        );
        send_http_response(&mut stream, 400, Some("text/html; charset=utf-8"), &html);
        return CallbackOutcome::Failed(format!("OAuth error ({err}): {err_desc}"));
    }

    let Some(code_value) = code.filter(|c| !c.is_empty()) else {
        send_http_response(
            &mut stream,
            400,
            Some("text/html; charset=utf-8"),
            "<h2>Missing authorization code</h2>",
        );
        return CallbackOutcome::Continue;
    };

    if !expected_state.is_empty() && state.as_deref() != Some(expected_state) {
        send_http_response(
            &mut stream,
            400,
            Some("text/html; charset=utf-8"),
            "<h2>OAuth state mismatch</h2>",
        );
        return CallbackOutcome::Failed("OAuth callback state mismatch".to_string());
    }

    send_http_response(
        &mut stream,
        200,
        Some("text/html; charset=utf-8"),
        "<h2>Traceveil CLI Authorized</h2><p>Login succeeded. You can close this page and return to your terminal.</p>",
    );
    CallbackOutcome::Success(code_value)
}

pub fn wait_for_callback_code(
    listener: TcpListener,
    callback_path: &str,
    expected_state: &str,
    timeout_ms: u64,
) -> Result<String> {
    listener
        .set_nonblocking(true)
        .map_err(|e| CliError::Message(format!("Failed to configure loopback listener: {e}")))?;
    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    loop {
        match listener.accept() {
            Ok((stream, _)) => {
                match handle_callback_connection(stream, callback_path, expected_state) {
                    CallbackOutcome::Continue => {}
                    CallbackOutcome::Success(code) => return Ok(code),
                    CallbackOutcome::Failed(message) => return Err(CliError::Message(message)),
                }
            }
            Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
                if Instant::now() >= deadline {
                    let seconds = ((timeout_ms as f64) / 1000.0).round() as i64;
                    return Err(CliError::Message(format!(
                        "Timed out waiting for OAuth browser callback ({seconds}s)"
                    )));
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(_) => {
                if Instant::now() >= deadline {
                    let seconds = ((timeout_ms as f64) / 1000.0).round() as i64;
                    return Err(CliError::Message(format!(
                        "Timed out waiting for OAuth browser callback ({seconds}s)"
                    )));
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        }
    }
}

fn exchange_authorization_code(
    token_endpoint: &str,
    client_id: &str,
    client_secret: Option<&str>,
    code: &str,
    redirect_uri: &str,
    code_verifier: &str,
    resource: &str,
) -> Result<TokenEndpointResponse> {
    let mut form = url::form_urlencoded::Serializer::new(String::new());
    form.append_pair("grant_type", "authorization_code");
    form.append_pair("code", code);
    form.append_pair("client_id", client_id);
    form.append_pair("redirect_uri", redirect_uri);
    form.append_pair("code_verifier", code_verifier);
    form.append_pair("resource", resource);
    if let Some(secret) = client_secret.filter(|s| !s.is_empty()) {
        form.append_pair("client_secret", secret);
    }
    let body = form.finish();

    let mut headers = HashMap::new();
    headers.insert(
        "Content-Type".to_string(),
        "application/x-www-form-urlencoded".to_string(),
    );
    headers.insert("Accept".to_string(), "application/json".to_string());
    let resp = http_request(
        token_endpoint,
        HttpRequestInit {
            method: "POST".to_string(),
            headers,
            body: Some(body.into_bytes()),
            follow_redirects: true,
            timeout_ms: 30_000,
            attempts: 3,
        },
    )?;
    let text = resp.text();
    let data: TokenEndpointResponse = serde_json::from_str(&text).map_err(|_| {
        CliError::Message(format!(
            "Token endpoint returned non-JSON (HTTP {}): {}",
            resp.status,
            truncate_chars(&text, 300)
        ))
    })?;
    let error_truthy = data.error.as_deref().is_some_and(|e| !e.is_empty());
    if !resp.ok() || error_truthy || data.access_token.is_empty() {
        let detail = data
            .error_description
            .as_deref()
            .filter(|s| !s.is_empty())
            .or_else(|| data.error.as_deref().filter(|s| !s.is_empty()))
            .map(str::to_string)
            .unwrap_or_else(|| truncate_chars(&text, 300));
        return Err(CliError::Message(format!(
            "Token exchange failed ({}): {detail}",
            resp.status
        )));
    }
    Ok(data)
}

fn fetch_user_identity(base_url: &str, access_token: &str) -> (Option<String>, Option<String>) {
    let mut headers = HashMap::new();
    headers.insert(
        "Authorization".to_string(),
        format!("Bearer {access_token}"),
    );
    headers.insert("Accept".to_string(), "application/json".to_string());
    let resp = http_request(
        &format!("{base_url}/api/agent/me"),
        HttpRequestInit {
            method: "GET".to_string(),
            headers,
            body: None,
            follow_redirects: false,
            timeout_ms: 10_000,
            attempts: 1,
        },
    );
    if let Ok(resp) = resp {
        if resp.ok() {
            if let Ok(value) = resp.json::<Value>() {
                let email = value
                    .get("email")
                    .and_then(|v| v.as_str())
                    .map(str::to_string);
                let sub = value
                    .get("sub")
                    .and_then(|v| v.as_str())
                    .map(str::to_string);
                return (email, sub);
            }
        }
    }
    (None, None)
}

struct BuildCredentialsParams<'a> {
    base_url: &'a str,
    resource: &'a str,
    issuer: &'a str,
    client_id: &'a str,
    client_secret: Option<&'a str>,
    authorization_endpoint: &'a str,
    token_endpoint: &'a str,
    registration_endpoint: Option<&'a str>,
    revocation_endpoint: Option<&'a str>,
    redirect_uri: &'a str,
    tokens: &'a TokenEndpointResponse,
    previous_refresh_token: Option<&'a str>,
    identity: (&'a Option<String>, &'a Option<String>),
}

fn build_credentials(params: BuildCredentialsParams<'_>) -> Result<StoredCredentials> {
    let now_sec = Utc::now().timestamp();
    let payload = decode_jwt_payload(&params.tokens.access_token);
    let exp_from_jwt = payload
        .as_ref()
        .and_then(|value| value.get("exp"))
        .and_then(|v| v.as_f64())
        .map(|n| n as i64);
    let expires_in = params
        .tokens
        .expires_in
        .filter(|v| v.is_finite() && *v > 0.0)
        .map(|v| v as i64)
        .unwrap_or(900);
    let expires_at = exp_from_jwt.unwrap_or(now_sec + expires_in);

    let payload_email = payload
        .as_ref()
        .and_then(|value| value.get("email"))
        .and_then(|v| v.as_str())
        .map(str::to_string);
    let payload_sub = payload
        .as_ref()
        .and_then(|value| value.get("sub"))
        .and_then(|v| v.as_str())
        .map(str::to_string);
    let email = params.identity.0.clone().or(payload_email);
    let sub = params.identity.1.clone().or(payload_sub);

    let refresh_token = params
        .tokens
        .refresh_token
        .clone()
        .or_else(|| params.previous_refresh_token.map(str::to_string));

    Ok(StoredCredentials {
        url: normalize_base_url(params.base_url)?,
        resource: params.resource.to_string(),
        issuer: params.issuer.to_string(),
        client_id: params.client_id.to_string(),
        client_secret: params
            .client_secret
            .filter(|s| !s.is_empty())
            .map(str::to_string),
        authorization_endpoint: params.authorization_endpoint.to_string(),
        token_endpoint: params.token_endpoint.to_string(),
        registration_endpoint: params
            .registration_endpoint
            .filter(|s| !s.is_empty())
            .map(str::to_string),
        revocation_endpoint: params
            .revocation_endpoint
            .filter(|s| !s.is_empty())
            .map(str::to_string),
        redirect_uri: params.redirect_uri.to_string(),
        access_token: params.tokens.access_token.clone(),
        refresh_token,
        expires_at,
        email,
        sub,
        updated_at: now_sec,
    })
}

pub fn login_with_managed_oauth(opts: LoginOptions) -> Result<StoredCredentials> {
    let disc = discover_managed_oauth(&opts.url)?;
    let (base_url, disc_resource, authorization_server, as_meta) = match disc {
        ManagedDiscoveryResult::LocalDev { base_url } => {
            return Err(CliError::Message(format!(
                "Target {base_url} is running in local Vite dev mode (no Cloudflare Access auth required). Pass --url directly to query commands."
            )));
        }
        ManagedDiscoveryResult::Managed {
            base_url,
            resource,
            authorization_server,
            as_meta,
        } => (base_url, resource, authorization_server, as_meta),
    };

    let resource = opts
        .resource
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or(disc_resource);

    let wants_pkce = opts.pkce
        || opts.manual
        || opts.port.is_some()
        || opts
            .redirect_uri
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty())
        || opts
            .redirect_host
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty());

    if !wants_pkce {
        if let Some(device_endpoint) = as_meta
            .device_authorization_endpoint
            .as_deref()
            .filter(|s| !s.is_empty())
        {
            return login_with_device_flow(
                &base_url,
                &resource,
                &authorization_server,
                &as_meta,
                device_endpoint,
                &opts,
            );
        }
    }

    if as_meta.authorization_endpoint.is_empty() {
        return Err(CliError::Message(
            "Authorization server does not advertise authorization_endpoint for PKCE login."
                .to_string(),
        ));
    }

    let pkce = generate_pkce_pair();
    let state = generate_state();

    let mut listener: Option<TcpListener> = None;
    let mut redirect_uri = opts
        .redirect_uri
        .as_deref()
        .map(str::trim)
        .unwrap_or("")
        .to_string();
    let mut callback_path = "/callback".to_string();
    let mut listen_port = opts.port.unwrap_or(8400);
    let mut host = opts
        .redirect_host
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("localhost")
        .to_string();

    if !opts.manual {
        if !redirect_uri.is_empty() {
            let parsed = Url::parse(&redirect_uri)
                .map_err(|e| CliError::Message(format!("Invalid --redirect-uri: {e}")))?;
            let parsed_path = parsed.path();
            callback_path = if parsed_path.is_empty() {
                "/callback".to_string()
            } else {
                parsed_path.to_string()
            };
            if let Some(port) = parsed.port() {
                listen_port = port;
            }
            if let Some(parsed_host) = parsed.host_str() {
                if !parsed_host.is_empty() {
                    host = parsed_host.to_string();
                }
            }
        }
        let (bound_listener, bound_port) = listen_on_port_range(listen_port)?;
        listener = Some(bound_listener);
        if redirect_uri.is_empty() {
            redirect_uri = format!("http://{host}:{bound_port}{callback_path}");
        }
    } else if redirect_uri.is_empty() {
        let port = opts.port.filter(|&p| p > 0).unwrap_or(8400);
        redirect_uri = format!("http://{host}:{port}/callback");
    }

    let mut client_id = opts
        .client_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_default();
    let mut client_secret: Option<String> = None;
    if client_id.is_empty() {
        let Some(registration_endpoint) = as_meta
            .registration_endpoint
            .as_deref()
            .filter(|s| !s.is_empty())
        else {
            drop(listener);
            return Err(CliError::Message(
                "Authorization server does not advertise registration_endpoint and no --client-id was supplied."
                    .to_string(),
            ));
        };
        let registered =
            match register_dynamic_client(registration_endpoint, &redirect_uri, &resource) {
                Ok(reg) => reg,
                Err(err) => {
                    drop(listener);
                    return Err(err);
                }
            };
        client_id = registered.client_id;
        client_secret = registered.client_secret;
    }

    let mut auth_url = Url::parse(&as_meta.authorization_endpoint)
        .map_err(|e| CliError::Message(format!("Invalid authorization endpoint: {e}")))?;
    {
        let mut pairs = auth_url.query_pairs_mut();
        pairs.append_pair("client_id", &client_id);
        pairs.append_pair("redirect_uri", &redirect_uri);
        pairs.append_pair("response_type", "code");
        pairs.append_pair("code_challenge", &pkce.challenge);
        pairs.append_pair("code_challenge_method", "S256");
        pairs.append_pair("resource", &resource);
        pairs.append_pair("state", &state);
        if let Some(scope) = opts
            .scope
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            pairs.append_pair("scope", scope);
        }
    }
    let auth_url_str = auth_url.to_string();

    let code: String;
    if opts.manual {
        {
            let mut err_out = io::stderr().lock();
            let _ = write!(
                err_out,
                "\n1. Open this URL in any browser and complete Cloudflare Access login:\n\n  {auth_url_str}\n\n\
2. After login, your browser will redirect to {redirect_uri}?code=... (it is normal if that localhost page fails to load on another device).\n\
3. Copy the full redirected URL from the browser address bar.\n\n"
            );
            let _ = err_out.flush();
        }
        {
            let mut err_out = io::stderr().lock();
            let _ = write!(
                err_out,
                "Paste the redirected callback URL (or authorization code): "
            );
            let _ = err_out.flush();
        }
        let mut line = String::new();
        io::stdin().read_line(&mut line)?;
        let pasted = line.trim().to_string();
        if pasted.starts_with("http://") || pasted.starts_with("https://") {
            let cb = Url::parse(&pasted)
                .map_err(|e| CliError::Message(format!("Invalid callback URL: {e}")))?;
            if let Some(cb_err) = query_param(&cb, "error").filter(|e| !e.is_empty()) {
                let cb_desc = query_param(&cb, "error_description").unwrap_or_default();
                return Err(CliError::Message(format!(
                    "OAuth error ({cb_err}): {cb_desc}"
                )));
            }
            let cb_state = query_param(&cb, "state");
            if !state.is_empty() && cb_state.as_deref() != Some(state.as_str()) {
                return Err(CliError::Message("Callback state mismatch".to_string()));
            }
            code = query_param(&cb, "code").unwrap_or_default();
        } else {
            code = pasted;
        }
        if code.is_empty() {
            return Err(CliError::Message(
                "No authorization code found in input".to_string(),
            ));
        }
    } else if let Some(server_listener) = listener.take() {
        {
            let mut err_out = io::stderr().lock();
            let _ = write!(
                err_out,
                "\nOpen this URL in your browser to authorize Traceveil CLI:\n\n  {auth_url_str}\n\n"
            );
            let _ = err_out.flush();
        }
        if !opts.no_browser {
            open_browser_url(&auth_url_str);
        }
        {
            let mut err_out = io::stderr().lock();
            let _ = writeln!(err_out, "Waiting for browser callback on {redirect_uri}...");
            let _ = err_out.flush();
        }
        let timeout_sec = opts.timeout_sec.unwrap_or(300);
        code = wait_for_callback_code(
            server_listener,
            &callback_path,
            &state,
            timeout_sec.saturating_mul(1000),
        )?;
    } else {
        return Err(CliError::Message(
            "Internal error: no loopback callback listener".to_string(),
        ));
    }

    let tokens = exchange_authorization_code(
        &as_meta.token_endpoint,
        &client_id,
        client_secret.as_deref(),
        &code,
        &redirect_uri,
        &pkce.verifier,
        &resource,
    )?;

    let (email, sub) = fetch_user_identity(&base_url, &tokens.access_token);
    let issuer = as_meta
        .issuer
        .as_deref()
        .filter(|s| !s.is_empty())
        .unwrap_or(&authorization_server);
    let creds = build_credentials(BuildCredentialsParams {
        base_url: &base_url,
        resource: &resource,
        issuer,
        client_id: &client_id,
        client_secret: client_secret.as_deref(),
        authorization_endpoint: &as_meta.authorization_endpoint,
        token_endpoint: &as_meta.token_endpoint,
        registration_endpoint: as_meta.registration_endpoint.as_deref(),
        revocation_endpoint: as_meta.revocation_endpoint.as_deref(),
        redirect_uri: &redirect_uri,
        tokens: &tokens,
        previous_refresh_token: None,
        identity: (&email, &sub),
    })?;
    save_credentials(&creds)?;
    Ok(creds)
}

fn login_with_device_flow(
    base_url: &str,
    resource: &str,
    authorization_server: &str,
    as_meta: &OAuthAsMetadata,
    device_endpoint: &str,
    opts: &LoginOptions,
) -> Result<StoredCredentials> {
    let mut client_id = opts
        .client_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_default();
    let mut client_secret: Option<String> = None;

    if client_id.is_empty() {
        let Some(registration_endpoint) = as_meta
            .registration_endpoint
            .as_deref()
            .filter(|s| !s.is_empty())
        else {
            return Err(CliError::Message(
                "Authorization server does not advertise registration_endpoint and no --client-id was supplied."
                    .to_string(),
            ));
        };
        let registered = register_device_client(registration_endpoint, resource)?;
        client_id = registered.client_id;
        client_secret = registered.client_secret;
    }

    let device = request_device_code(device_endpoint, &client_id, resource, opts.scope.as_deref())?;
    let interval = device.interval.unwrap_or(5).max(1);
    let expires_in = opts
        .timeout_sec
        .unwrap_or_else(|| device.expires_in.unwrap_or(600));
    let browser_url = device
        .verification_uri_complete
        .as_deref()
        .filter(|s| !s.is_empty())
        .unwrap_or(&device.verification_uri);

    {
        let mut err_out = io::stderr().lock();
        let _ = writeln!(
            err_out,
            "\nAuthorize Traceveil CLI via Device Flow (RFC 8628):"
        );
        let _ = writeln!(err_out, "  Verification URL : {}", device.verification_uri);
        let _ = writeln!(err_out, "  User Code        : {}", device.user_code);
        if let Some(complete) = device
            .verification_uri_complete
            .as_deref()
            .filter(|s| !s.is_empty())
        {
            let _ = writeln!(err_out, "  Direct Link      : {complete}");
        }
        let _ = writeln!(
            err_out,
            "\nWaiting for browser approval (expires in {expires_in}s, polling every {interval}s)..."
        );
        let _ = err_out.flush();
    }

    if !opts.no_browser {
        open_browser_url(browser_url);
    }

    let tokens = poll_device_token(
        &as_meta.token_endpoint,
        &client_id,
        client_secret.as_deref(),
        &device.device_code,
        resource,
        interval,
        expires_in,
    )?;

    let (email, sub) = fetch_user_identity(base_url, &tokens.access_token);
    let issuer = as_meta
        .issuer
        .as_deref()
        .filter(|s| !s.is_empty())
        .unwrap_or(authorization_server);
    let creds = build_credentials(BuildCredentialsParams {
        base_url,
        resource,
        issuer,
        client_id: &client_id,
        client_secret: client_secret.as_deref(),
        authorization_endpoint: &as_meta.authorization_endpoint,
        token_endpoint: &as_meta.token_endpoint,
        registration_endpoint: as_meta.registration_endpoint.as_deref(),
        revocation_endpoint: as_meta.revocation_endpoint.as_deref(),
        redirect_uri: "",
        tokens: &tokens,
        previous_refresh_token: None,
        identity: (&email, &sub),
    })?;
    save_credentials(&creds)?;
    Ok(creds)
}

pub fn refresh_credentials(creds: &StoredCredentials) -> Result<StoredCredentials> {
    let Some(refresh_token) = creds.refresh_token.as_deref().filter(|t| !t.is_empty()) else {
        return Err(CliError::Message(
            "No refresh_token available; run `traceveil auth login`".to_string(),
        ));
    };

    let resource = if creds.resource.is_empty() {
        creds.url.as_str()
    } else {
        creds.resource.as_str()
    };
    let mut form = url::form_urlencoded::Serializer::new(String::new());
    form.append_pair("grant_type", "refresh_token");
    form.append_pair("refresh_token", refresh_token);
    form.append_pair("client_id", &creds.client_id);
    form.append_pair("resource", resource);
    if let Some(secret) = creds.client_secret.as_deref().filter(|s| !s.is_empty()) {
        form.append_pair("client_secret", secret);
    }
    let body = form.finish();

    let mut headers = HashMap::new();
    headers.insert(
        "Content-Type".to_string(),
        "application/x-www-form-urlencoded".to_string(),
    );
    headers.insert("Accept".to_string(), "application/json".to_string());
    let resp = http_request(
        &creds.token_endpoint,
        HttpRequestInit {
            method: "POST".to_string(),
            headers,
            body: Some(body.into_bytes()),
            follow_redirects: true,
            timeout_ms: 30_000,
            attempts: 3,
        },
    )?;
    let text = resp.text();
    let data: TokenEndpointResponse = serde_json::from_str(&text).map_err(|_| {
        CliError::Message(format!(
            "Token refresh returned non-JSON (HTTP {}): {}",
            resp.status,
            truncate_chars(&text, 300)
        ))
    })?;
    let error_truthy = data.error.as_deref().is_some_and(|e| !e.is_empty());
    if !resp.ok() || error_truthy || data.access_token.is_empty() {
        let detail = data
            .error_description
            .as_deref()
            .filter(|s| !s.is_empty())
            .or_else(|| data.error.as_deref().filter(|s| !s.is_empty()))
            .map(str::to_string)
            .unwrap_or_else(|| truncate_chars(&text, 300));
        return Err(CliError::Message(format!(
            "Token refresh failed ({}): {detail}",
            resp.status
        )));
    }

    let (email, sub) = if creds.email.as_deref().is_some_and(|v| !v.is_empty())
        || creds.sub.as_deref().is_some_and(|v| !v.is_empty())
    {
        (creds.email.clone(), creds.sub.clone())
    } else {
        fetch_user_identity(&creds.url, &data.access_token)
    };

    let updated = build_credentials(BuildCredentialsParams {
        base_url: &creds.url,
        resource,
        issuer: &creds.issuer,
        client_id: &creds.client_id,
        client_secret: creds.client_secret.as_deref(),
        authorization_endpoint: &creds.authorization_endpoint,
        token_endpoint: &creds.token_endpoint,
        registration_endpoint: creds.registration_endpoint.as_deref(),
        revocation_endpoint: creds.revocation_endpoint.as_deref(),
        redirect_uri: &creds.redirect_uri,
        tokens: &data,
        previous_refresh_token: creds.refresh_token.as_deref(),
        identity: (&email, &sub),
    })?;
    save_credentials(&updated)?;
    Ok(updated)
}

pub fn revoke_credentials(creds: &StoredCredentials) -> bool {
    let Some(revocation_endpoint) = creds
        .revocation_endpoint
        .as_deref()
        .filter(|s| !s.is_empty())
    else {
        return false;
    };
    let token = creds
        .refresh_token
        .as_deref()
        .filter(|s| !s.is_empty())
        .or_else(|| Some(creds.access_token.as_str()).filter(|s| !s.is_empty()));
    let Some(token) = token else {
        return false;
    };

    let mut form = url::form_urlencoded::Serializer::new(String::new());
    form.append_pair("token", token);
    form.append_pair("client_id", &creds.client_id);
    if creds
        .refresh_token
        .as_deref()
        .is_some_and(|s| !s.is_empty())
    {
        form.append_pair("token_type_hint", "refresh_token");
    }
    let body = form.finish();

    let mut headers = HashMap::new();
    headers.insert(
        "Content-Type".to_string(),
        "application/x-www-form-urlencoded".to_string(),
    );
    headers.insert("Accept".to_string(), "application/json".to_string());
    match http_request(
        revocation_endpoint,
        HttpRequestInit {
            method: "POST".to_string(),
            headers,
            body: Some(body.into_bytes()),
            follow_redirects: true,
            timeout_ms: 10_000,
            attempts: 1,
        },
    ) {
        Ok(resp) => resp.ok(),
        Err(_) => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::test_http::{MockRequest, MockResponse, MockServer, TempTestDir};
    use std::sync::{Arc, Mutex};

    struct EnvVarGuard {
        key: &'static str,
        old: Option<std::ffi::OsString>,
    }

    impl EnvVarGuard {
        fn set(key: &'static str, value: impl AsRef<std::ffi::OsStr>) -> Self {
            let old = std::env::var_os(key);
            std::env::set_var(key, value);
            Self { key, old }
        }
    }

    impl Drop for EnvVarGuard {
        fn drop(&mut self) {
            match &self.old {
                Some(v) => std::env::set_var(self.key, v),
                None => std::env::remove_var(self.key),
            }
        }
    }

    #[test]
    fn pkce_challenge_known_vector_and_alphanumeric_prefix() {
        assert_eq!(
            generate_code_challenge_s256("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
        for _ in 0..256 {
            let pair = generate_pkce_pair();
            assert_eq!(pair.verifier.len(), 64);
            assert!(pair
                .challenge
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_alphanumeric()));
            assert_eq!(generate_code_challenge_s256(&pair.verifier), pair.challenge);
            assert!(!pair.verifier.contains('='));
            assert!(!pair.challenge.contains('='));
        }
        let st = generate_state();
        assert_eq!(st.len(), 22);
        assert!(!st.contains('='));
    }

    #[test]
    fn jwt_payload_decoding() {
        let payload = serde_json::json!({"sub":"user-1","email":"a@example.com","exp":123});
        let encoded = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .encode(serde_json::to_vec(&payload).unwrap());
        let token = format!("header.{encoded}.sig");
        let decoded = decode_jwt_payload(&token).expect("payload");
        assert_eq!(decoded["sub"], "user-1");
        assert_eq!(decoded["exp"], 123);

        assert!(decode_jwt_payload("only.two").is_none());
        assert!(decode_jwt_payload("a.!!!.c").is_none());
        let scalar = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode("123");
        assert!(decode_jwt_payload(&format!("h.{scalar}.s")).is_none());
    }

    fn send_callback(addr: std::net::SocketAddr, target: &str) -> String {
        use std::io::{Read, Write};
        let mut stream = TcpStream::connect(addr).expect("connect callback");
        stream
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        write!(
            stream,
            "GET {target} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n"
        )
        .unwrap();
        let mut response = String::new();
        let _ = stream.read_to_string(&mut response);
        response
    }

    #[test]
    fn loopback_callback_rejects_missing_or_mismatched_state() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let client = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(30));
            send_callback(addr, "/callback?code=injected-code")
        });
        let result = wait_for_callback_code(listener, "/callback", "expected-state", 5_000);
        let response = client.join().unwrap();
        let err = result.expect_err("missing state must be rejected");
        assert!(err.to_string().contains("state mismatch"));
        assert!(response.starts_with("HTTP/1.1 400"));
        assert!(response.contains("OAuth state mismatch"));

        // Missing code keeps waiting, then a valid code+state completes.
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let client = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(30));
            let missing_code = send_callback(addr, "/callback?state=expected-state");
            let wrong_path = send_callback(addr, "/other?code=x&state=expected-state");
            let ok = send_callback(addr, "/callback?code=good-code&state=expected-state");
            (missing_code, wrong_path, ok)
        });
        let code = wait_for_callback_code(listener, "/callback", "expected-state", 5_000).unwrap();
        let (missing_code, wrong_path, ok) = client.join().unwrap();
        assert_eq!(code, "good-code");
        assert!(missing_code.contains("Missing authorization code"));
        assert!(wrong_path.contains("Not found"));
        assert!(ok.starts_with("HTTP/1.1 200"));
        assert!(ok.contains("Traceveil CLI Authorized"));
    }

    #[test]
    fn callback_timeout_and_error_param() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let err = wait_for_callback_code(listener, "/callback", "st", 120).unwrap_err();
        assert!(err
            .to_string()
            .contains("Timed out waiting for OAuth browser callback"));

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let client = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(20));
            send_callback(
                addr,
                "/callback?error=access_denied&error_description=denied",
            )
        });
        let err = wait_for_callback_code(listener, "/callback", "st", 5_000).unwrap_err();
        let response = client.join().unwrap();
        assert!(err
            .to_string()
            .contains("OAuth error (access_denied): denied"));
        assert!(response.contains("Authorization Failed"));
    }

    #[test]
    fn refresh_credentials_includes_resource_and_updates_credentials() {
        let _guard = crate::api::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let tmp = TempTestDir::new("refresh");
        let _env = EnvVarGuard::set("TRACEVEIL_AUTH_FILE", tmp.path().join("oauth.json"));

        let captured_form = Arc::new(Mutex::new(String::new()));
        let form_state = Arc::clone(&captured_form);
        let token_server = MockServer::start(move |req: MockRequest| {
            if req.target == "/token" {
                *form_state.lock().unwrap() = String::from_utf8_lossy(&req.body).into_owned();
                return MockResponse::json(
                    200,
                    &serde_json::json!({
                        "token_type": "Bearer",
                        "access_token": "new-access",
                        "refresh_token": "new-refresh",
                        "expires_in": 900
                    }),
                );
            }
            MockResponse::new(404, Vec::new())
        });

        let creds = StoredCredentials {
            url: "https://app.example.com".to_string(),
            resource: "https://app.example.com".to_string(),
            issuer: "https://team.cloudflareaccess.com".to_string(),
            client_id: "client-1".to_string(),
            client_secret: Some("secret-1".to_string()),
            authorization_endpoint: "https://team.cloudflareaccess.com/auth".to_string(),
            token_endpoint: format!("{}/token", token_server.base_url),
            registration_endpoint: None,
            revocation_endpoint: None,
            redirect_uri: "http://localhost:8400/callback".to_string(),
            access_token: "old-access".to_string(),
            refresh_token: Some("old-refresh".to_string()),
            expires_at: 1,
            email: Some("traveler@example.com".to_string()),
            sub: Some("user-1".to_string()),
            updated_at: 1,
        };
        let updated = refresh_credentials(&creds).expect("refresh");
        assert_eq!(updated.access_token, "new-access");
        assert_eq!(updated.refresh_token.as_deref(), Some("new-refresh"));
        assert_eq!(updated.email.as_deref(), Some("traveler@example.com"));
        let form = captured_form.lock().unwrap().clone();
        assert!(form.contains("grant_type=refresh_token"));
        assert!(form.contains("refresh_token=old-refresh"));
        assert!(form.contains("client_id=client-1"));
        assert!(form.contains("resource=https%3A%2F%2Fapp.example.com"));
        assert!(form.contains("client_secret=secret-1"));

        let saved = std::fs::read_to_string(tmp.path().join("oauth.json")).unwrap();
        let saved_value: Value = serde_json::from_str(&saved).unwrap();
        assert_eq!(saved_value["access_token"], "new-access");
        assert_eq!(saved_value["refresh_token"], "new-refresh");
    }

    #[test]
    fn revoke_credentials_posts_refresh_token_hint() {
        let captured = Arc::new(Mutex::new(String::new()));
        let cap_state = Arc::clone(&captured);
        let server = MockServer::start(move |req: MockRequest| {
            if req.target == "/revoke" {
                *cap_state.lock().unwrap() = String::from_utf8_lossy(&req.body).into_owned();
                return MockResponse::json(200, &serde_json::json!({"revoked": true}));
            }
            MockResponse::new(404, Vec::new())
        });
        let creds = StoredCredentials {
            url: "https://app.example.com".to_string(),
            resource: "https://app.example.com".to_string(),
            issuer: "iss".to_string(),
            client_id: "client-1".to_string(),
            client_secret: None,
            authorization_endpoint: "https://as/auth".to_string(),
            token_endpoint: "https://as/token".to_string(),
            registration_endpoint: None,
            revocation_endpoint: Some(format!("{}/revoke", server.base_url)),
            redirect_uri: "http://localhost:8400/callback".to_string(),
            access_token: "access".to_string(),
            refresh_token: Some("refresh".to_string()),
            expires_at: 0,
            email: None,
            sub: None,
            updated_at: 0,
        };
        assert!(revoke_credentials(&creds));
        let form = captured.lock().unwrap().clone();
        assert!(form.contains("token=refresh"));
        assert!(form.contains("client_id=client-1"));
        assert!(form.contains("token_type_hint=refresh_token"));

        let mut no_rev = creds.clone();
        no_rev.revocation_endpoint = None;
        assert!(!revoke_credentials(&no_rev));
    }

    #[test]
    fn dynamic_client_registration_falls_back_and_captures_secret() {
        let attempts = Arc::new(Mutex::new(Vec::<Value>::new()));
        let attempts_state = Arc::clone(&attempts);
        let server = MockServer::start(move |req: MockRequest| {
            if req.target == "/register" && req.method == "POST" {
                let value: Value = serde_json::from_slice(&req.body).unwrap();
                let mut list = attempts_state.lock().unwrap();
                list.push(value);
                if list.len() == 1 {
                    return MockResponse::json(
                        400,
                        &serde_json::json!({"error": "invalid_client_metadata"}),
                    );
                }
                return MockResponse::json(
                    201,
                    &serde_json::json!({
                        "client_id": "dyn-client",
                        "client_secret": "dyn-secret"
                    }),
                );
            }
            MockResponse::new(404, Vec::new())
        });
        let reg = register_dynamic_client(
            &format!("{}/register", server.base_url),
            "http://localhost:9000/callback",
            "https://app.example.com",
        )
        .unwrap();
        assert_eq!(reg.client_id, "dyn-client");
        assert_eq!(reg.client_secret.as_deref(), Some("dyn-secret"));
        let bodies = attempts.lock().unwrap();
        assert_eq!(bodies.len(), 2);
        assert_eq!(bodies[0]["resource"], "https://app.example.com");
        assert_eq!(
            bodies[0]["grant_types"],
            serde_json::json!(["authorization_code", "refresh_token"])
        );
        assert!(bodies[1].get("resource").is_none());
        assert_eq!(
            bodies[1]["grant_types"],
            serde_json::json!(["authorization_code"])
        );
        assert_eq!(bodies[0]["client_name"], "Traceveil CLI");
    }

    #[test]
    fn authorization_code_exchange_includes_pkce_resource_and_handles_errors() {
        let captured = Arc::new(Mutex::new(std::collections::HashMap::new()));
        let cap_state = Arc::clone(&captured);
        let server = MockServer::start(move |req: MockRequest| {
            if req.target == "/token" {
                let body = String::from_utf8_lossy(&req.body).into_owned();
                let mut map = cap_state.lock().unwrap();
                for (k, v) in url::form_urlencoded::parse(body.as_bytes()) {
                    map.insert(k.into_owned(), v.into_owned());
                }
                let is_bad = map.get("code").map(String::as_str) == Some("bad-code");
                if is_bad {
                    return MockResponse::json(
                        400,
                        &serde_json::json!({
                            "error": "invalid_grant",
                            "error_description": "PKCE mismatch"
                        }),
                    );
                }
                return MockResponse::json(
                    200,
                    &serde_json::json!({
                        "access_token": "access-1",
                        "refresh_token": "refresh-1",
                        "expires_in": 900,
                        "token_type": "Bearer"
                    }),
                );
            }
            MockResponse::new(404, Vec::new())
        });
        let token_endpoint = format!("{}/token", server.base_url);
        let tokens = exchange_authorization_code(
            &token_endpoint,
            "client-1",
            Some("secret-1"),
            "code-1",
            "http://localhost:8400/callback",
            "verifier-1",
            "https://app.example.com",
        )
        .unwrap();
        assert_eq!(tokens.access_token, "access-1");
        assert_eq!(tokens.refresh_token.as_deref(), Some("refresh-1"));
        {
            let form = captured.lock().unwrap();
            assert_eq!(
                form.get("grant_type").map(String::as_str),
                Some("authorization_code")
            );
            assert_eq!(form.get("code").map(String::as_str), Some("code-1"));
            assert_eq!(form.get("client_id").map(String::as_str), Some("client-1"));
            assert_eq!(
                form.get("redirect_uri").map(String::as_str),
                Some("http://localhost:8400/callback")
            );
            assert_eq!(
                form.get("code_verifier").map(String::as_str),
                Some("verifier-1")
            );
            assert_eq!(
                form.get("resource").map(String::as_str),
                Some("https://app.example.com")
            );
            assert_eq!(
                form.get("client_secret").map(String::as_str),
                Some("secret-1")
            );
        }

        let err = exchange_authorization_code(
            &token_endpoint,
            "client-1",
            None,
            "bad-code",
            "http://localhost:8400/callback",
            "verifier-1",
            "https://app.example.com",
        )
        .unwrap_err();
        assert!(err.to_string().contains("Token exchange failed (400)"));
        assert!(err.to_string().contains("PKCE mismatch"));
    }

    #[test]
    fn discovery_parses_managed_metadata_and_local_dev() {
        let server = MockServer::start(|req: MockRequest| match req.target.as_str() {
            "/api/agent/me" => MockResponse::new(200, b"{}".to_vec())
                .with_header("Content-Type", "application/json"),
            _ => MockResponse::new(404, Vec::new()),
        });
        assert!(discover_managed_oauth(&server.base_url).is_err());

        let local_server = MockServer::start(|req: MockRequest| match req.target.as_str() {
            "/api/agent/me" => MockResponse::json(200, &serde_json::json!({"local_dev": true})),
            _ => MockResponse::new(404, Vec::new()),
        });
        let result = discover_managed_oauth(&local_server.base_url).unwrap();
        assert!(result.is_local_dev());
        match &result {
            ManagedDiscoveryResult::LocalDev { base_url } => {
                assert_eq!(base_url, &local_server.base_url);
            }
            other => panic!("expected local dev discovery, got {other:?}"),
        }

        // Full metadata discovery with separate AS server.
        let as_server = MockServer::start(|req: MockRequest| match req.target.as_str() {
            "/.well-known/oauth-authorization-server" => MockResponse::json(
                200,
                &serde_json::json!({
                    "issuer": "https://as.example.com",
                    "authorization_endpoint": "https://as.example.com/auth",
                    "token_endpoint": "https://as.example.com/token",
                    "registration_endpoint": "https://as.example.com/register",
                    "revocation_endpoint": "https://as.example.com/revoke"
                }),
            ),
            _ => MockResponse::new(404, Vec::new()),
        });
        let as_base = as_server.base_url.clone();
        let resource_base = std::sync::Arc::new(Mutex::new(String::new()));
        let resource_base_handler = std::sync::Arc::clone(&resource_base);
        let as_base_handler = as_base.clone();
        let resource_server = MockServer::start(move |req: MockRequest| {
            let rbase = resource_base_handler.lock().unwrap().clone();
            match req.target.as_str() {
                "/api/agent/me" => MockResponse::new(401, Vec::new()).with_header(
                    "Www-Authenticate",
                    format!(
                        "Bearer resource_metadata=\"{rbase}/.well-known/cloudflare-access-protected-resource/\""
                    ),
                ),
                "/.well-known/cloudflare-access-protected-resource/" => {
                    let _ = &as_base_handler;
                    MockResponse::json(
                        200,
                        &serde_json::json!({
                            "resource": format!("{rbase}/ignored/path"),
                            "authorization_servers": [as_base_handler]
                        }),
                    )
                }
                _ => MockResponse::new(404, Vec::new()),
            }
        });
        *resource_base.lock().unwrap() = resource_server.base_url.clone();
        let discovered = discover_managed_oauth(&resource_server.base_url).unwrap();
        match &discovered {
            ManagedDiscoveryResult::Managed {
                base_url,
                resource,
                authorization_server,
                as_meta,
            } => {
                assert_eq!(base_url, &resource_server.base_url);
                assert_eq!(resource, &resource_server.base_url);
                assert_eq!(authorization_server, &as_base);
                assert_eq!(
                    as_meta.authorization_endpoint,
                    "https://as.example.com/auth"
                );
                assert_eq!(as_meta.token_endpoint, "https://as.example.com/token");
                assert_eq!(
                    as_meta.registration_endpoint.as_deref(),
                    Some("https://as.example.com/register")
                );
            }
            other => panic!("expected managed discovery, got {other:?}"),
        }
    }

    #[test]
    fn device_flow_login_discovers_registers_polls_and_saves_credentials() {
        let _guard = crate::api::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let tmp = TempTestDir::new("device_flow");
        let auth_file = tmp.path().join("oauth.json");
        let _env = EnvVarGuard::set("TRACEVEIL_AUTH_FILE", &auth_file);

        let poll_count = Arc::new(Mutex::new(0u32));
        let poll_count_h = Arc::clone(&poll_count);
        let as_base_slot = Arc::new(Mutex::new(String::new()));
        let as_base_h = Arc::clone(&as_base_slot);

        let as_server = MockServer::start(move |req: MockRequest| {
            let as_base = as_base_h.lock().unwrap().clone();
            match (req.method.as_str(), req.target.as_str()) {
                ("GET", "/.well-known/oauth-authorization-server") => MockResponse::json(
                    200,
                    &serde_json::json!({
                        "issuer": as_base,
                        "authorization_endpoint": format!("{as_base}/authorize"),
                        "token_endpoint": format!("{as_base}/token"),
                        "device_authorization_endpoint": format!("{as_base}/device_authorization"),
                        "registration_endpoint": format!("{as_base}/register"),
                        "revocation_endpoint": format!("{as_base}/revoke"),
                        "grant_types_supported": [
                            "authorization_code",
                            "refresh_token",
                            "urn:ietf:params:oauth:grant-type:device_code"
                        ]
                    }),
                ),
                ("POST", "/register") => {
                    let body: Value = serde_json::from_slice(&req.body).unwrap();
                    let grants = body["grant_types"].as_array().unwrap();
                    assert!(grants.iter().any(|g| g.as_str() == Some(DEVICE_GRANT_TYPE)));
                    MockResponse::json(201, &serde_json::json!({ "client_id": "dev-client-1" }))
                }
                ("POST", "/device_authorization") => {
                    let form_str = String::from_utf8_lossy(&req.body);
                    assert!(form_str.contains("client_id=dev-client-1"));
                    assert!(form_str.contains("resource="));
                    MockResponse::json(
                        200,
                        &serde_json::json!({
                            "device_code": "dc-xyz",
                            "user_code": "WXYZ-1234",
                            "verification_uri": format!("{as_base}/device"),
                            "verification_uri_complete": format!("{as_base}/device?user_code=WXYZ-1234"),
                            "expires_in": 60,
                            "interval": 1
                        }),
                    )
                }
                ("POST", "/token") => {
                    let form_str = String::from_utf8_lossy(&req.body);
                    assert!(form_str.contains(
                        "grant_type=urn%3Aietf%3Aparams%3Aoauth%3Agrant-type%3Adevice_code"
                    ));
                    assert!(form_str.contains("device_code=dc-xyz"));
                    let mut n = poll_count_h.lock().unwrap();
                    *n += 1;
                    if *n == 1 {
                        return MockResponse::json(
                            400,
                            &serde_json::json!({ "error": "authorization_pending" }),
                        );
                    }
                    MockResponse::json(
                        200,
                        &serde_json::json!({
                            "token_type": "Bearer",
                            "access_token": "device-access-tok",
                            "refresh_token": "device-refresh-tok",
                            "expires_in": 900
                        }),
                    )
                }
                _ => MockResponse::new(404, Vec::new()),
            }
        });
        *as_base_slot.lock().unwrap() = as_server.base_url.clone();

        let res_base_slot = Arc::new(Mutex::new(String::new()));
        let res_base_h = Arc::clone(&res_base_slot);
        let as_base_for_res = as_server.base_url.clone();
        let resource_server = MockServer::start(move |req: MockRequest| {
            let rbase = res_base_h.lock().unwrap().clone();
            match req.target.as_str() {
                "/api/agent/me" => {
                    let auth = req
                        .headers
                        .iter()
                        .find(|(k, _)| k.eq_ignore_ascii_case("authorization"))
                        .map(|(_, v)| v.as_str());
                    if auth == Some("Bearer device-access-tok") {
                        return MockResponse::json(
                            200,
                            &serde_json::json!({ "email": "device@example.com", "sub": "sub-dev" }),
                        );
                    }
                    MockResponse::new(401, Vec::new()).with_header(
                        "Www-Authenticate",
                        format!(
                            "Bearer resource_metadata=\"{rbase}/.well-known/cloudflare-access-protected-resource/\""
                        ),
                    )
                }
                "/.well-known/cloudflare-access-protected-resource/" => MockResponse::json(
                    200,
                    &serde_json::json!({
                        "resource": rbase,
                        "authorization_servers": [as_base_for_res]
                    }),
                ),
                _ => MockResponse::new(404, Vec::new()),
            }
        });
        *res_base_slot.lock().unwrap() = resource_server.base_url.clone();

        let mut opts = LoginOptions::new(&resource_server.base_url);
        opts.no_browser = true;
        opts.timeout_sec = Some(15);

        let creds = login_with_managed_oauth(opts).expect("device flow login");
        assert_eq!(creds.access_token, "device-access-tok");
        assert_eq!(creds.refresh_token.as_deref(), Some("device-refresh-tok"));
        assert_eq!(creds.email.as_deref(), Some("device@example.com"));
        assert_eq!(creds.sub.as_deref(), Some("sub-dev"));
        assert_eq!(creds.redirect_uri, "");
        assert_eq!(*poll_count.lock().unwrap(), 2);
        assert!(auth_file.exists());
    }
}
