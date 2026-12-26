use std::collections::HashMap;
use std::sync::OnceLock;
use std::thread;
use std::time::Duration;

use reqwest::blocking::Client;
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use reqwest::redirect::Policy;
use reqwest::Method;
use url::Url;

use crate::error::{CliError, Result};

#[derive(Debug, Clone)]
pub struct HttpRequestInit {
    pub method: String,
    pub headers: HashMap<String, String>,
    pub body: Option<Vec<u8>>,
    pub follow_redirects: bool,
    pub timeout_ms: u64,
    pub attempts: usize,
}

impl Default for HttpRequestInit {
    fn default() -> Self {
        Self {
            method: "GET".to_string(),
            headers: HashMap::new(),
            body: None,
            follow_redirects: true,
            timeout_ms: 30_000,
            attempts: 3,
        }
    }
}

#[derive(Debug, Clone)]
pub struct HttpResponse {
    pub status: u16,
    pub headers: HashMap<String, String>,
    pub body: Vec<u8>,
}

impl HttpResponse {
    pub fn ok(&self) -> bool {
        (200..300).contains(&self.status)
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .get(&name.to_ascii_lowercase())
            .map(String::as_str)
    }

    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    pub fn json<T: serde::de::DeserializeOwned>(
        &self,
    ) -> std::result::Result<T, serde_json::Error> {
        serde_json::from_slice(&self.body)
    }
}

fn strip_cross_origin_sensitive_headers(
    headers: &HashMap<String, String>,
) -> HashMap<String, String> {
    let mut cleaned = HashMap::new();
    for (k, v) in headers {
        let lower = k.to_ascii_lowercase();
        if lower == "authorization" || lower == "cookie" || lower.starts_with("cf-access-") {
            continue;
        }
        cleaned.insert(k.clone(), v.clone());
    }
    cleaned
}

fn shared_client() -> Result<&'static Client> {
    static CLIENT: OnceLock<std::result::Result<Client, String>> = OnceLock::new();
    let res = CLIENT.get_or_init(|| {
        Client::builder()
            .redirect(Policy::none())
            .build()
            .map_err(|e| format!("Failed to construct HTTP client: {e}"))
    });
    res.as_ref().map_err(|e| CliError::Message(e.clone()))
}

fn raw_request(
    client: &Client,
    url: &str,
    method: &str,
    headers: &HashMap<String, String>,
    body: Option<&[u8]>,
    timeout_ms: u64,
) -> std::result::Result<HttpResponse, reqwest::Error> {
    let parsed_method = Method::from_bytes(method.as_bytes()).unwrap_or(Method::GET);
    let mut req = client
        .request(parsed_method, url)
        .timeout(Duration::from_millis(timeout_ms));

    let mut hdr_map = HeaderMap::new();
    for (k, v) in headers {
        if let (Ok(name), Ok(val)) = (
            HeaderName::from_bytes(k.as_bytes()),
            HeaderValue::from_str(v),
        ) {
            hdr_map.insert(name, val);
        }
    }
    req = req.headers(hdr_map);
    if let Some(b) = body {
        req = req.body(b.to_vec());
    }

    let resp = req.send()?;
    let status = resp.status().as_u16();
    let mut out_headers = HashMap::new();
    for (k, v) in resp.headers() {
        let key = k.as_str().to_ascii_lowercase();
        if let Ok(val_str) = v.to_str() {
            out_headers
                .entry(key)
                .and_modify(|existing: &mut String| {
                    existing.push_str(", ");
                    existing.push_str(val_str);
                })
                .or_insert_with(|| val_str.to_string());
        }
    }
    let bytes = resp.bytes()?.to_vec();
    Ok(HttpResponse {
        status,
        headers: out_headers,
        body: bytes,
    })
}

pub fn http_request(url: &str, init: HttpRequestInit) -> Result<HttpResponse> {
    let attempts = init.attempts.max(1);
    let client = shared_client()?;
    let mut last_err = String::new();

    for i in 0..attempts {
        let mut current_url = url.to_string();
        let mut current_method = init.method.to_ascii_uppercase();
        let mut current_body = init.body.clone();
        let mut current_headers = init.headers.clone();

        let attempt_res: std::result::Result<HttpResponse, String> = (|| {
            let mut res = raw_request(
                client,
                &current_url,
                &current_method,
                &current_headers,
                current_body.as_deref(),
                init.timeout_ms,
            )
            .map_err(|e| e.to_string())?;

            if init.follow_redirects {
                let mut hops = 0usize;
                while matches!(res.status, 301 | 302 | 303 | 307 | 308) && hops < 5 {
                    hops += 1;
                    let Some(loc) = res.header("location").map(str::to_string) else {
                        break;
                    };
                    let prev_url = Url::parse(&current_url).map_err(|e| e.to_string())?;
                    let next_url = prev_url.join(&loc).map_err(|e| e.to_string())?;
                    if next_url.origin() != prev_url.origin() {
                        current_headers = strip_cross_origin_sensitive_headers(&current_headers);
                    }
                    if res.status == 303
                        || ((res.status == 301 || res.status == 302) && current_method == "GET")
                    {
                        current_method = "GET".to_string();
                        current_body = None;
                    }
                    current_url = next_url.to_string();
                    res = raw_request(
                        client,
                        &current_url,
                        &current_method,
                        &current_headers,
                        current_body.as_deref(),
                        init.timeout_ms,
                    )
                    .map_err(|e| e.to_string())?;
                }
            }
            Ok(res)
        })();

        match attempt_res {
            Ok(resp) => return Ok(resp),
            Err(e) => {
                last_err = e;
                if i + 1 < attempts {
                    thread::sleep(Duration::from_millis(500 * (i as u64 + 1)));
                }
            }
        }
    }

    Err(CliError::Message(format!(
        "HTTP request failed ({url}): {last_err}"
    )))
}
