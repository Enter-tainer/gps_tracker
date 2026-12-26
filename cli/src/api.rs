use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::sync::Mutex;

use chrono::Utc;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::config::{get_blob_cache_dir, load_credentials, normalize_base_url, StoredCredentials};
use crate::error::{CliError, Result};
use crate::http::{http_request, HttpRequestInit, HttpResponse};
use crate::oidc::refresh_credentials;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AgentTrackItem {
    pub id: String,
    pub date: String,
    pub title: String,
    pub source_file: String,
    pub point_count: i64,
    pub distance_m: f64,
    pub distance_km: f64,
    pub duration_s: f64,
    pub elev_gain_m: f64,
    pub min_ele: f64,
    pub max_ele: f64,
    pub start_time: i64,
    pub end_time: i64,
    pub start_iso: Option<String>,
    pub end_iso: Option<String>,
    pub min_lat: f64,
    pub max_lat: f64,
    pub min_lon: f64,
    pub max_lon: f64,
    pub r2_key: String,
    pub created_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AgentTrackRegionRef {
    pub rid: i64,
    pub level: i64,
    #[serde(rename = "parentRid")]
    pub parent_rid: Option<i64>,
    pub country: String,
    #[serde(rename = "nameZh")]
    pub name_zh: String,
    #[serde(rename = "nameEn")]
    pub name_en: String,
    #[serde(rename = "cellCount")]
    pub cell_count: i64,
    #[serde(rename = "firstTs")]
    pub first_ts: i64,
    #[serde(rename = "lastTs")]
    pub last_ts: i64,
    #[serde(rename = "first_iso")]
    pub first_iso: Option<String>,
    #[serde(rename = "last_iso")]
    pub last_iso: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AgentRegionItem {
    pub rid: i64,
    pub level: i64,
    #[serde(rename = "parentRid")]
    pub parent_rid: Option<i64>,
    pub country: String,
    #[serde(rename = "nameZh")]
    pub name_zh: String,
    #[serde(rename = "nameEn")]
    pub name_en: String,
    #[serde(rename = "directChildCount")]
    pub direct_child_count: i64,
    #[serde(rename = "leafChildCount")]
    pub leaf_child_count: i64,
    #[serde(rename = "litDirectChildren")]
    pub lit_direct_children: i64,
    #[serde(rename = "litLeafChildren")]
    pub lit_leaf_children: i64,
    #[serde(rename = "areaKm2")]
    pub area_km2: f64,
    #[serde(rename = "exploredCells")]
    pub explored_cells: i64,
    #[serde(rename = "exploredAreaKm2")]
    pub explored_area_km2: f64,
    #[serde(rename = "visitDays")]
    pub visit_days: i64,
    #[serde(rename = "trackCount")]
    pub track_count: i64,
    pub heat: f64,
    #[serde(rename = "firstTs")]
    pub first_ts: i64,
    #[serde(rename = "lastTs")]
    pub last_ts: i64,
    pub bbox: [f64; 4],
    pub coverage_ratio: f64,
    #[serde(rename = "first_iso")]
    pub first_iso: Option<String>,
    #[serde(rename = "last_iso")]
    pub last_iso: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SpatialMatchItem {
    #[serde(rename = "trackId")]
    pub track_id: String,
    #[serde(rename = "matchedPoints")]
    pub matched_points: i64,
    #[serde(rename = "firstTs")]
    pub first_ts: i64,
    #[serde(rename = "lastTs")]
    pub last_ts: i64,
    #[serde(rename = "first_iso")]
    pub first_iso: Option<String>,
    #[serde(rename = "last_iso")]
    pub last_iso: Option<String>,
    pub track: AgentTrackItem,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ClearCacheResult {
    pub cache_dir: String,
    pub removed_files: usize,
}

struct ClientState {
    creds: Option<StoredCredentials>,
    local_dev_checked: bool,
    is_local_dev: bool,
}

pub struct TraceveilClient {
    base_url: String,
    explicit_token: Option<String>,
    state: Mutex<ClientState>,
}

fn env_trimmed(key: &str) -> Option<String> {
    std::env::var(key)
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

fn trim_nonempty(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_string)
}

pub(crate) fn insert_header(
    headers: &mut HashMap<String, String>,
    key: &str,
    value: impl Into<String>,
) {
    if let Some(existing) = headers
        .keys()
        .find(|k| k.eq_ignore_ascii_case(key))
        .cloned()
    {
        headers.remove(&existing);
    }
    headers.insert(key.to_string(), value.into());
}

pub fn encode_uri_component(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for &b in input.as_bytes() {
        match b {
            b'A'..=b'Z'
            | b'a'..=b'z'
            | b'0'..=b'9'
            | b'-'
            | b'_'
            | b'.'
            | b'!'
            | b'~'
            | b'*'
            | b'\''
            | b'('
            | b')' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

fn collect_auth_headers(token: &str) -> HashMap<String, String> {
    let mut headers = HashMap::new();
    headers.insert("Authorization".to_string(), format!("Bearer {token}"));
    headers
}

impl TraceveilClient {
    pub fn new(url: Option<&str>, token: Option<&str>) -> Result<Self> {
        let explicit_token = trim_nonempty(token).or_else(|| env_trimmed("TRACEVEIL_TOKEN"));
        let creds = load_credentials();

        let raw_url = trim_nonempty(url)
            .or_else(|| env_trimmed("TRACEVEIL_URL"))
            .or_else(|| {
                creds
                    .as_ref()
                    .map(|c| c.url.clone())
                    .filter(|u| !u.is_empty())
            });
        let Some(raw_url) = raw_url else {
            return Err(CliError::auth_required(
                "Not logged in and no --url / TRACEVEIL_URL specified. Run `traceveil auth login --url https://<your-host>` first.",
            ));
        };
        let base_url = normalize_base_url(&raw_url)?;
        Ok(Self {
            base_url,
            explicit_token,
            state: Mutex::new(ClientState {
                creds,
                local_dev_checked: false,
                is_local_dev: false,
            }),
        })
    }

    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    fn lock_state(&self) -> std::sync::MutexGuard<'_, ClientState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn ensure_auth_headers(&self) -> Result<HashMap<String, String>> {
        if let Some(token) = &self.explicit_token {
            return Ok(collect_auth_headers(token));
        }

        let mut state = self.lock_state();
        if let Some(creds) = state.creds.clone() {
            if creds.url == self.base_url {
                let now_sec = Utc::now().timestamp();
                let refresh_token = creds
                    .refresh_token
                    .as_deref()
                    .is_some_and(|t| !t.is_empty());
                if now_sec >= creds.expires_at - 60 && refresh_token {
                    match refresh_credentials(&creds) {
                        Ok(refreshed) => {
                            let headers = collect_auth_headers(&refreshed.access_token);
                            state.creds = Some(refreshed);
                            return Ok(headers);
                        }
                        Err(err) => {
                            if now_sec >= creds.expires_at {
                                return Err(CliError::auth_required(format!(
                                    "Session expired and token refresh failed: {err}. Run `traceveil auth login --url {}`.",
                                    self.base_url
                                )));
                            }
                        }
                    }
                } else if now_sec >= creds.expires_at {
                    return Err(CliError::auth_required(format!(
                        "Session expired. Run `traceveil auth login --url {}`.",
                        self.base_url
                    )));
                }
                return Ok(collect_auth_headers(&creds.access_token));
            }
        }

        // Check if target is local Vite dev server (no Cloudflare Access auth)
        if !state.local_dev_checked {
            state.local_dev_checked = true;
            let probe_url = format!("{}/api/agent/me", self.base_url);
            let mut headers = HashMap::new();
            headers.insert("Accept".to_string(), "application/json".to_string());
            let probe = http_request(
                &probe_url,
                HttpRequestInit {
                    method: "GET".to_string(),
                    headers,
                    body: None,
                    follow_redirects: false,
                    timeout_ms: 5_000,
                    attempts: 1,
                },
            );
            let mut local = false;
            if let Ok(resp) = probe {
                if resp.status == 200 {
                    if let Ok(value) = resp.json::<serde_json::Value>() {
                        local = value
                            .get("local_dev")
                            .and_then(|v| v.as_bool())
                            .unwrap_or(false);
                    }
                }
            }
            state.is_local_dev = local;
        }
        if state.is_local_dev {
            return Ok(HashMap::new());
        }

        Err(CliError::auth_required(format!(
            "No saved session for {}. Run `traceveil auth login --url {}` (or add `--manual` for cross-device login).",
            self.base_url, self.base_url
        )))
    }

    fn fetch_authed(&self, api_path: &str, init: HttpRequestInit) -> Result<HttpResponse> {
        let auth_headers = self.ensure_auth_headers()?;
        let url = format!("{}{}", self.base_url, api_path);
        let mut base_headers: HashMap<String, String> = HashMap::new();
        insert_header(&mut base_headers, "Accept", "application/json");
        for (k, v) in &init.headers {
            insert_header(&mut base_headers, k, v.clone());
        }

        let mut request_headers = base_headers.clone();
        for (k, v) in &auth_headers {
            insert_header(&mut request_headers, k, v.clone());
        }

        let resp = http_request(
            &url,
            HttpRequestInit {
                method: init.method.clone(),
                headers: request_headers,
                body: init.body.clone(),
                follow_redirects: false,
                timeout_ms: init.timeout_ms,
                attempts: init.attempts,
            },
        )?;

        let needs_refresh = resp.status == 401 || resp.status == 302;
        if needs_refresh && self.explicit_token.is_none() {
            let refreshable_creds = {
                let state = self.lock_state();
                state.creds.clone().filter(|creds| {
                    creds.url == self.base_url
                        && creds
                            .refresh_token
                            .as_deref()
                            .is_some_and(|t| !t.is_empty())
                })
            };
            if let Some(creds) = refreshable_creds {
                let attempt: Result<HttpResponse> = (|| {
                    let refreshed = refresh_credentials(&creds)?;
                    {
                        let mut state = self.lock_state();
                        state.creds = Some(refreshed.clone());
                    }
                    let mut retry_headers = base_headers.clone();
                    insert_header(
                        &mut retry_headers,
                        "Authorization",
                        format!("Bearer {}", refreshed.access_token),
                    );
                    let retry = http_request(
                        &url,
                        HttpRequestInit {
                            method: init.method.clone(),
                            headers: retry_headers,
                            body: init.body.clone(),
                            follow_redirects: false,
                            timeout_ms: init.timeout_ms,
                            attempts: init.attempts,
                        },
                    )?;
                    if retry.status == 401 || retry.status == 302 {
                        return Err(CliError::auth_required(format!(
                            "Access token rejected ({}). Run `traceveil auth login --url {}`.",
                            retry.status, self.base_url
                        )));
                    }
                    Ok(retry)
                })();
                match attempt {
                    Ok(retry) => return Ok(retry),
                    Err(err @ CliError::AuthRequired { .. }) => return Err(err),
                    Err(_) => {
                        return Err(CliError::auth_required(format!(
                            "Token rejected ({}) and refresh failed. Run `traceveil auth login --url {}`.",
                            resp.status, self.base_url
                        )));
                    }
                }
            }
        }

        if resp.status == 302 {
            return Err(CliError::auth_required(
                "Redirected to Cloudflare Access login. Run `traceveil auth login` (and ensure Managed OAuth is enabled on the Access application).",
            ));
        }
        Ok(resp)
    }

    fn decode_json_response<T: DeserializeOwned>(resp: &HttpResponse, api_path: &str) -> Result<T> {
        let text = resp.text();
        let value: serde_json::Value = match serde_json::from_str(&text) {
            Ok(value) => value,
            Err(_) => {
                return Err(CliError::api(
                    resp.status,
                    "invalid_response",
                    format!("Expected JSON from {api_path} (HTTP {})", resp.status),
                ));
            }
        };
        if !resp.ok() {
            let err_error = value
                .get("error")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty());
            let err_message = value
                .get("message")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty());
            if resp.status == 401 {
                let msg = err_message
                    .or(err_error)
                    .unwrap_or("Unauthorized (401)")
                    .to_string();
                return Err(CliError::auth_required(msg));
            }
            let code = err_error.unwrap_or("api_error").to_string();
            let message = err_message
                .or(err_error)
                .map(str::to_string)
                .unwrap_or_else(|| format!("API request failed ({})", resp.status));
            return Err(CliError::api(resp.status, code, message));
        }
        serde_json::from_value(value).map_err(|e| {
            CliError::api(
                resp.status,
                "invalid_response",
                format!(
                    "Unexpected JSON response from {api_path} (HTTP {}): {e}",
                    resp.status
                ),
            )
        })
    }

    pub fn get_json<T: DeserializeOwned>(&self, api_path: &str) -> Result<T> {
        let mut headers = HashMap::new();
        headers.insert("Accept".to_string(), "application/json".to_string());
        let resp = self.fetch_authed(
            api_path,
            HttpRequestInit {
                method: "GET".to_string(),
                headers,
                body: None,
                follow_redirects: true,
                timeout_ms: 30_000,
                attempts: 3,
            },
        )?;
        Self::decode_json_response(&resp, api_path)
    }

    pub fn post_json<T: DeserializeOwned, B: Serialize>(
        &self,
        api_path: &str,
        body: &B,
    ) -> Result<T> {
        let body_text = serde_json::to_string(body)
            .map_err(|e| CliError::Message(format!("Failed to serialize request body: {e}")))?;
        let mut headers = HashMap::new();
        headers.insert("Content-Type".to_string(), "application/json".to_string());
        headers.insert("Accept".to_string(), "application/json".to_string());
        let resp = self.fetch_authed(
            api_path,
            HttpRequestInit {
                method: "POST".to_string(),
                headers,
                body: Some(body_text.into_bytes()),
                follow_redirects: true,
                timeout_ms: 30_000,
                attempts: 3,
            },
        )?;
        Self::decode_json_response(&resp, api_path)
    }

    pub fn get_track_gpsl0(&self, track_id: &str, no_cache: bool) -> Result<Vec<u8>> {
        let safe_id: String = track_id
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
            .collect();
        let cache_file: PathBuf = get_blob_cache_dir().join(format!("{safe_id}.gpsl0"));
        let mut etag_os = cache_file.as_os_str().to_os_string();
        etag_os.push(".etag");
        let etag_file = PathBuf::from(etag_os);

        let has_cached_blob = !no_cache && cache_file.exists();
        let cached_etag = if has_cached_blob && etag_file.exists() {
            fs::read_to_string(&etag_file)
                .map(|s| s.trim().to_string())
                .unwrap_or_default()
        } else {
            String::new()
        };

        let mut req_headers = HashMap::new();
        insert_header(
            &mut req_headers,
            "Accept",
            "application/octet-stream, application/json",
        );
        if has_cached_blob && !cached_etag.is_empty() {
            insert_header(&mut req_headers, "If-None-Match", cached_etag);
        }

        let path = format!("/api/agent/tracks/{}/gpsl0", encode_uri_component(&safe_id));
        let resp = self.fetch_authed(
            &path,
            HttpRequestInit {
                method: "GET".to_string(),
                headers: req_headers,
                body: None,
                follow_redirects: true,
                timeout_ms: 30_000,
                attempts: 3,
            },
        )?;

        if resp.status == 304 && has_cached_blob {
            return fs::read(&cache_file).map_err(CliError::from);
        }
        if !resp.ok() {
            let mut msg = format!("Failed to download GPSL0 for {safe_id} ({})", resp.status);
            if let Ok(value) = serde_json::from_slice::<serde_json::Value>(&resp.body) {
                if let Some(message) = value
                    .get("message")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.is_empty())
                {
                    msg = message.to_string();
                } else if let Some(error) = value
                    .get("error")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.is_empty())
                {
                    msg = error.to_string();
                }
            }
            if resp.status == 401 {
                return Err(CliError::auth_required(msg));
            }
            return Err(CliError::api(resp.status, "blob_fetch_failed", msg));
        }

        let bytes = resp.body.clone();
        if !no_cache {
            if let Some(parent) = cache_file.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::write(&cache_file, &bytes)?;
            let resp_etag = resp
                .header("etag")
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            if let Some(etag) = resp_etag {
                fs::write(&etag_file, etag)?;
            } else if etag_file.exists() {
                let _ = fs::remove_file(&etag_file);
            }
        }
        Ok(bytes)
    }
}

pub fn clear_blob_cache() -> ClearCacheResult {
    let dir = get_blob_cache_dir();
    let cache_dir = dir.to_string_lossy().into_owned();
    if !dir.exists() {
        return ClearCacheResult {
            cache_dir,
            removed_files: 0,
        };
    }
    let mut removed = 0usize;
    if let Ok(entries) = fs::read_dir(&dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if let Ok(stat) = fs::metadata(&path) {
                if stat.is_file() && fs::remove_file(&path).is_ok() {
                    removed += 1;
                }
            }
        }
    }
    ClearCacheResult {
        cache_dir,
        removed_files: removed,
    }
}

#[cfg(test)]
pub(crate) static TEST_ENV_LOCK: Mutex<()> = Mutex::new(());

#[cfg(test)]
pub(crate) mod test_http {
    use std::collections::HashMap;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::atomic::AtomicU64;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use std::thread::{self, JoinHandle};
    use std::time::Duration;

    #[derive(Debug, Clone)]
    pub struct MockRequest {
        #[allow(dead_code)]
        pub method: String,
        pub target: String,
        pub headers: HashMap<String, String>,
        pub body: Vec<u8>,
    }

    impl MockRequest {
        pub fn header(&self, name: &str) -> Option<&str> {
            self.headers
                .get(&name.to_ascii_lowercase())
                .map(String::as_str)
        }
    }

    #[derive(Debug, Clone)]
    pub struct MockResponse {
        pub status: u16,
        pub headers: Vec<(String, String)>,
        pub body: Vec<u8>,
    }

    impl MockResponse {
        pub fn new(status: u16, body: impl Into<Vec<u8>>) -> Self {
            Self {
                status,
                headers: Vec::new(),
                body: body.into(),
            }
        }

        pub fn with_header(mut self, key: &str, value: impl Into<String>) -> Self {
            self.headers.push((key.to_string(), value.into()));
            self
        }

        pub fn json(status: u16, value: &serde_json::Value) -> Self {
            Self::new(status, serde_json::to_vec(value).unwrap_or_default())
                .with_header("Content-Type", "application/json")
        }
    }

    pub struct MockServer {
        pub base_url: String,
        stop: Arc<AtomicBool>,
        handle: Option<JoinHandle<()>>,
    }

    impl MockServer {
        pub fn start<F>(handler: F) -> Self
        where
            F: Fn(MockRequest) -> MockResponse + Send + Sync + 'static,
        {
            let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock server");
            let addr = listener.local_addr().expect("mock addr");
            listener
                .set_nonblocking(true)
                .expect("set nonblocking listener");
            let stop = Arc::new(AtomicBool::new(false));
            let stop_thread = Arc::clone(&stop);
            let handle = thread::spawn(move || {
                while !stop_thread.load(Ordering::SeqCst) {
                    match listener.accept() {
                        Ok((mut stream, _)) => {
                            let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                            let _ = stream.set_nonblocking(false);
                            if let Some(req) = read_request(&mut stream) {
                                let resp = handler(req);
                                let _ = write_response(&mut stream, resp);
                            }
                        }
                        Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                            thread::sleep(Duration::from_millis(2));
                        }
                        Err(_) => break,
                    }
                }
            });
            Self {
                base_url: format!("http://127.0.0.1:{}", addr.port()),
                stop,
                handle: Some(handle),
            }
        }

        pub fn stop(&mut self) {
            self.stop.store(true, Ordering::SeqCst);
            if let Some(handle) = self.handle.take() {
                let _ = handle.join();
            }
        }
    }

    impl Drop for MockServer {
        fn drop(&mut self) {
            self.stop();
        }
    }

    pub struct TempTestDir {
        path: std::path::PathBuf,
    }

    impl TempTestDir {
        pub fn new(tag: &str) -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let n = COUNTER.fetch_add(1, Ordering::SeqCst);
            let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("target")
                .join("traceveil-test-tmp")
                .join(format!("{tag}-{}-{n}", std::process::id()));
            std::fs::create_dir_all(&path).expect("create test temp dir");
            Self { path }
        }

        pub fn path(&self) -> &std::path::Path {
            &self.path
        }
    }

    impl Drop for TempTestDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    fn read_request(stream: &mut std::net::TcpStream) -> Option<MockRequest> {
        let mut buf: Vec<u8> = Vec::new();
        let mut tmp = [0u8; 4096];
        let header_end;
        loop {
            match stream.read(&mut tmp) {
                Ok(0) => return None,
                Ok(n) => {
                    buf.extend_from_slice(&tmp[..n]);
                    if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        header_end = pos + 4;
                        break;
                    }
                }
                Err(_) => return None,
            }
        }
        let header_text = String::from_utf8_lossy(&buf[..header_end]).into_owned();
        let mut lines = header_text.split("\r\n");
        let request_line = lines.next()?;
        let mut parts = request_line.split_whitespace();
        let method = parts.next()?.to_string();
        let target = parts.next()?.to_string();
        let mut headers = HashMap::new();
        for line in lines {
            if line.is_empty() {
                continue;
            }
            if let Some((k, v)) = line.split_once(':') {
                headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
            }
        }
        let content_length = headers
            .get("content-length")
            .and_then(|v| v.parse::<usize>().ok())
            .unwrap_or(0);
        let mut body = buf[header_end..].to_vec();
        while body.len() < content_length {
            match stream.read(&mut tmp) {
                Ok(0) => break,
                Ok(n) => body.extend_from_slice(&tmp[..n]),
                Err(_) => break,
            }
        }
        body.truncate(content_length);
        Some(MockRequest {
            method,
            target,
            headers,
            body,
        })
    }

    fn reason_phrase(status: u16) -> &'static str {
        match status {
            200 => "OK",
            201 => "Created",
            302 => "Found",
            304 => "Not Modified",
            400 => "Bad Request",
            401 => "Unauthorized",
            403 => "Forbidden",
            404 => "Not Found",
            _ => "Status",
        }
    }

    fn write_response(stream: &mut std::net::TcpStream, resp: MockResponse) -> std::io::Result<()> {
        let mut head = format!(
            "HTTP/1.1 {} {}\r\n",
            resp.status,
            reason_phrase(resp.status)
        );
        let mut has_content_type = false;
        for (k, v) in &resp.headers {
            if k.eq_ignore_ascii_case("content-type") {
                has_content_type = true;
            }
            head.push_str(&format!("{k}: {v}\r\n"));
        }
        if !has_content_type && !resp.body.is_empty() {
            head.push_str("Content-Type: application/json\r\n");
        }
        head.push_str(&format!(
            "Content-Length: {}\r\nConnection: close\r\n\r\n",
            resp.body.len()
        ));
        stream.write_all(head.as_bytes())?;
        stream.write_all(&resp.body)?;
        stream.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::test_http::{MockResponse, MockServer, TempTestDir};
    use super::*;
    use crate::config::save_credentials;
    use std::sync::Arc;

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
    fn etag_cache_304_hit_200_refresh_and_clear_blob_cache() {
        let _guard = TEST_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let tmp = TempTestDir::new("etag");
        let _env_guard = EnvVarGuard::set("TRACEVEIL_CACHE_DIR", tmp.path());

        #[derive(Clone)]
        struct BlobState {
            bytes: Vec<u8>,
            etag: String,
            requests: usize,
            saw_if_none_match: Option<String>,
        }
        let state = Arc::new(Mutex::new(BlobState {
            bytes: vec![1, 2, 3, 4],
            etag: "\"etag-v1\"".to_string(),
            requests: 0,
            saw_if_none_match: None,
        }));
        let handler_state = Arc::clone(&state);
        let server = MockServer::start(move |req| {
            if req.target == "/api/agent/tracks/t-cache/gpsl0" {
                let mut s = handler_state.lock().unwrap();
                s.requests += 1;
                s.saw_if_none_match = req.header("if-none-match").map(str::to_string);
                if s.saw_if_none_match.as_deref() == Some(s.etag.as_str()) {
                    return MockResponse::new(304, Vec::new()).with_header("ETag", s.etag.clone());
                }
                return MockResponse::new(200, s.bytes.clone())
                    .with_header("Content-Type", "application/octet-stream")
                    .with_header("ETag", s.etag.clone());
            }
            MockResponse::new(404, Vec::new())
        });

        let client = TraceveilClient::new(Some(&server.base_url), Some("test-token")).unwrap();

        let first = client.get_track_gpsl0("t-cache", false).unwrap();
        assert_eq!(first, vec![1, 2, 3, 4]);
        assert_eq!(state.lock().unwrap().requests, 1);

        let second = client.get_track_gpsl0("t-cache", false).unwrap();
        assert_eq!(second, vec![1, 2, 3, 4]);
        {
            let s = state.lock().unwrap();
            assert_eq!(s.saw_if_none_match.as_deref(), Some("\"etag-v1\""));
            assert_eq!(s.requests, 2);
        }

        {
            let mut s = state.lock().unwrap();
            s.bytes = vec![9, 8, 7, 6, 5];
            s.etag = "\"etag-v2\"".to_string();
        }
        let third = client.get_track_gpsl0("t-cache", false).unwrap();
        assert_eq!(third, vec![9, 8, 7, 6, 5]);
        {
            let s = state.lock().unwrap();
            assert_eq!(s.saw_if_none_match.as_deref(), Some("\"etag-v1\""));
        }

        let cleared = clear_blob_cache();
        assert_eq!(cleared.removed_files, 2);
        assert_eq!(clear_blob_cache().removed_files, 0);
        drop(server);
    }

    #[test]
    fn http_request_strips_sensitive_headers_on_cross_origin_redirect() {
        let target_headers: Arc<Mutex<HashMap<String, String>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let target_state = Arc::clone(&target_headers);
        let target_server = MockServer::start(move |req| {
            *target_state.lock().unwrap() = req.headers.clone();
            MockResponse::new(200, b"ok".to_vec()).with_header("Content-Type", "text/plain")
        });
        let dest_url = format!("{}/dest", target_server.base_url);

        let origin_server = MockServer::start(move |_req| {
            MockResponse::new(302, Vec::new()).with_header("Location", dest_url.clone())
        });
        let origin_url = format!("{}/start", origin_server.base_url);

        let mut headers = HashMap::new();
        headers.insert(
            "Authorization".to_string(),
            "Bearer secret-token".to_string(),
        );
        headers.insert(
            "Cookie".to_string(),
            "CF_Authorization=secret-cookie".to_string(),
        );
        headers.insert(
            "CF-Access-Client-Secret".to_string(),
            "top-secret".to_string(),
        );
        headers.insert("Accept".to_string(), "text/plain".to_string());
        let resp = http_request(
            &origin_url,
            HttpRequestInit {
                method: "GET".to_string(),
                headers,
                body: None,
                follow_redirects: true,
                timeout_ms: 5_000,
                attempts: 1,
            },
        )
        .unwrap();
        assert_eq!(resp.status, 200);
        let received = target_headers.lock().unwrap();
        assert!(!received.contains_key("authorization"));
        assert!(!received.contains_key("cookie"));
        assert!(!received.contains_key("cf-access-client-secret"));
        assert_eq!(
            received.get("accept").map(String::as_str),
            Some("text/plain")
        );
        drop(received);
    }

    #[test]
    fn auth_required_when_no_url_or_credentials() {
        let _guard = TEST_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let tmp = TempTestDir::new("auth");
        let _env_cfg = EnvVarGuard::set("TRACEVEIL_CONFIG_DIR", tmp.path());
        let old_url = std::env::var_os("TRACEVEIL_URL");
        let old_token = std::env::var_os("TRACEVEIL_TOKEN");
        std::env::remove_var("TRACEVEIL_URL");
        std::env::remove_var("TRACEVEIL_TOKEN");
        let result = TraceveilClient::new(None, None);
        match &old_url {
            Some(v) => std::env::set_var("TRACEVEIL_URL", v),
            None => std::env::remove_var("TRACEVEIL_URL"),
        }
        match &old_token {
            Some(v) => std::env::set_var("TRACEVEIL_TOKEN", v),
            None => std::env::remove_var("TRACEVEIL_TOKEN"),
        }
        match result {
            Err(err) => {
                assert_eq!(err.error_code(), "auth_required");
                assert_eq!(err.exit_code(), 2);
                assert!(matches!(err, CliError::AuthRequired { .. }));
            }
            Ok(_) => panic!("expected AuthRequired"),
        }
    }

    #[test]
    fn traceveil_client_is_send_and_sync() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<TraceveilClient>();
    }

    #[test]
    fn get_json_refreshes_on_401_and_retries_with_new_token() {
        let _guard = TEST_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let tmp = TempTestDir::new("refresh401");
        let _env_auth = EnvVarGuard::set("TRACEVEIL_AUTH_FILE", tmp.path().join("oauth.json"));

        let token_form = Arc::new(Mutex::new(String::new()));
        let form_state = Arc::clone(&token_form);
        let token_server = MockServer::start(move |req| {
            if req.target == "/token" && req.method == "POST" {
                *form_state.lock().unwrap() = String::from_utf8_lossy(&req.body).into_owned();
                return MockResponse::json(
                    200,
                    &serde_json::json!({
                        "access_token": "fresh-token",
                        "refresh_token": "new-refresh",
                        "expires_in": 900
                    }),
                );
            }
            MockResponse::new(404, Vec::new())
        });

        let resource_requests = Arc::new(Mutex::new(0usize));
        let counter_state = Arc::clone(&resource_requests);
        let resource_server = MockServer::start(move |req| {
            if req.target == "/api/agent/data" {
                *counter_state.lock().unwrap() += 1;
                if req.header("authorization") == Some("Bearer fresh-token") {
                    return MockResponse::json(200, &serde_json::json!({"ok": true}));
                }
                return MockResponse::json(401, &serde_json::json!({"error": "invalid_token"}));
            }
            MockResponse::new(404, Vec::new())
        });

        let creds = StoredCredentials {
            url: resource_server.base_url.clone(),
            resource: "https://app.example.com".to_string(),
            issuer: "https://team.cloudflareaccess.com".to_string(),
            client_id: "client-1".to_string(),
            client_secret: None,
            authorization_endpoint: "https://as/auth".to_string(),
            token_endpoint: format!("{}/token", token_server.base_url),
            registration_endpoint: None,
            revocation_endpoint: None,
            redirect_uri: "http://localhost:8400/callback".to_string(),
            access_token: "stale-token".to_string(),
            refresh_token: Some("old-refresh".to_string()),
            expires_at: Utc::now().timestamp() + 1000,
            email: Some("traveler@example.com".to_string()),
            sub: Some("user-1".to_string()),
            updated_at: 1,
        };
        save_credentials(&creds).unwrap();

        let client = TraceveilClient::new(Some(&resource_server.base_url), None).unwrap();
        let data: serde_json::Value = client.get_json("/api/agent/data").unwrap();
        assert_eq!(data["ok"], true);
        assert_eq!(*resource_requests.lock().unwrap(), 2);

        let form = token_form.lock().unwrap().clone();
        assert!(form.contains("grant_type=refresh_token"));
        assert!(form.contains("refresh_token=old-refresh"));
        assert!(form.contains("resource=https%3A%2F%2Fapp.example.com"));

        let saved: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(tmp.path().join("oauth.json")).unwrap())
                .unwrap();
        assert_eq!(saved["access_token"], "fresh-token");
        assert_eq!(saved["refresh_token"], "new-refresh");
    }
}
