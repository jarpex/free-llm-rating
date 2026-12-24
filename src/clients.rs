use reqwest::header::HeaderMap;
use reqwest::{Client, StatusCode};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::time::Duration;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum ApiError {
    #[error("quota exceeded or rate limited (status 429): {message}")]
    QuotaExceeded {
        message: String,
        reset_at: Option<String>,
        help_url: Option<String>,
    },
    #[error("upstream HTTP {status}: {message}")]
    Http { status: u16, message: String },
    #[error("network/parse error: {0}")]
    Other(String),
}

impl ApiError {
    pub fn into_exit_error(self, prefix: &str) -> (u8, String) {
        match self {
            ApiError::QuotaExceeded {
                message,
                reset_at,
                help_url,
            } => {
                let mut msg = format!("{prefix}{message}");
                if let Some(r) = reset_at {
                    msg.push_str(&format!(" (reset_at: {r})"));
                }
                if let Some(u) = help_url {
                    msg.push_str(&format!(" (help: {u})"));
                }
                (4, msg)
            }
            other => (3, other.to_string()),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProviderModel {
    pub provider: String,
    pub id: String,
    pub name: String,
    pub context_length: Option<u64>,
    pub pricing_prompt: Option<f64>,
    pub pricing_completion: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct StatsModel {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub slug: Option<String>,
    #[serde(default)]
    pub organization: Option<String>,
    #[serde(default)]
    pub top_scores: HashMap<String, f64>,
    #[serde(default)]
    pub param_count: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct QuotaInfo {
    pub remaining: Option<i64>,
    pub reset_at: Option<String>,
    pub rate_limit_remaining: Option<i64>,
    pub retry_after: Option<String>,
    pub account_json: Option<Value>,
}

impl QuotaInfo {
    pub fn from_headers(headers: &HeaderMap) -> Self {
        let get_str = |k: &str| {
            headers
                .get(k)
                .and_then(|v| v.to_str().ok())
                .map(|s| s.to_string())
        };
        Self {
            remaining: get_str("x-quota-remaining").and_then(|s| s.parse().ok()),
            reset_at: get_str("x-quota-reset"),
            rate_limit_remaining: get_str("x-ratelimit-remaining").and_then(|s| s.parse().ok()),
            retry_after: get_str("retry-after"),
            account_json: None,
        }
    }
}

pub fn build_http_client() -> Result<Client, ApiError> {
    Client::builder()
        .min_tls_version(reqwest::tls::Version::TLS_1_2)
        .timeout(Duration::from_secs(30))
        .user_agent(concat!("free-llm-rating/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|e| ApiError::Other(e.to_string()))
}

fn parse_price(v: Option<&Value>) -> Option<f64> {
    match v {
        Some(Value::Number(n)) => n.as_f64(),
        Some(Value::String(s)) => s.parse::<f64>().ok(),
        _ => None,
    }
}

pub async fn fetch_provider_models(
    client: &Client,
    provider: &str,
    url: &str,
    api_key: Option<&str>,
) -> Result<Vec<ProviderModel>, ApiError> {
    let mut req = client.get(url);
    if let Some(key) = api_key {
        req = req.bearer_auth(key);
    }
    let resp = req
        .send()
        .await
        .map_err(|e| ApiError::Other(e.without_url().to_string()))?;
    let status = resp.status();
    if status == StatusCode::TOO_MANY_REQUESTS {
        let q = QuotaInfo::from_headers(resp.headers());
        let body = resp.text().await.unwrap_or_default();
        return Err(ApiError::QuotaExceeded {
            message: body,
            reset_at: q.reset_at.or(q.retry_after),
            help_url: None,
        });
    }
    if !status.is_success() {
        let body = resp.text().await.unwrap_or_default();
        return Err(ApiError::Http {
            status: status.as_u16(),
            message: body.chars().take(200).collect(),
        });
    }

    let json: Value = resp
        .json()
        .await
        .map_err(|e| ApiError::Other(e.to_string()))?;
    let items = json
        .get("data")
        .and_then(|v| v.as_array())
        .or_else(|| json.as_array())
        .cloned()
        .unwrap_or_default();

    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let id = item
            .get("id")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        if id.is_empty() {
            continue;
        }
        let name = item
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or(&id)
            .to_string();
        let context_length = item.get("context_length").and_then(|v| v.as_u64());
        let pricing = item.get("pricing");
        out.push(ProviderModel {
            provider: provider.to_string(),
            id,
            name,
            context_length,
            pricing_prompt: pricing.and_then(|p| parse_price(p.get("prompt"))),
            pricing_completion: pricing.and_then(|p| parse_price(p.get("completion"))),
        });
    }
    Ok(out)
}

async fn llm_stats_get(
    client: &Client,
    url: &str,
    api_key: &str,
) -> Result<(Value, QuotaInfo), ApiError> {
    let resp = client
        .get(url)
        .bearer_auth(api_key)
        .send()
        .await
        .map_err(|e| ApiError::Other(e.without_url().to_string()))?;
    let quota = QuotaInfo::from_headers(resp.headers());
    let status = resp.status();
    if status == StatusCode::TOO_MANY_REQUESTS {
        let val: Value = resp.json().await.unwrap_or(Value::Null);
        let msg = val
            .get("message")
            .or_else(|| val.get("error"))
            .and_then(|v| v.as_str())
            .unwrap_or("rate or quota limit exceeded")
            .to_string();
        let reset_at = val
            .get("reset_at")
            .and_then(|v| v.as_str())
            .map(String::from)
            .or(quota.reset_at)
            .or(quota.retry_after);
        let help_url = val
            .get("help_url")
            .and_then(|v| v.as_str())
            .map(String::from);
        return Err(ApiError::QuotaExceeded {
            message: msg,
            reset_at,
            help_url,
        });
    }
    if !status.is_success() {
        let body = resp.text().await.unwrap_or_default();
        return Err(ApiError::Http {
            status: status.as_u16(),
            message: body.chars().take(200).collect(),
        });
    }
    let val: Value = resp
        .json()
        .await
        .map_err(|e| ApiError::Other(e.to_string()))?;
    Ok((val, quota))
}

pub async fn fetch_llm_stats_account(
    client: &Client,
    base_url: &str,
    api_key: &str,
) -> Result<QuotaInfo, ApiError> {
    let url = format!("{}/account", base_url.trim_end_matches('/'));
    let (val, mut quota) = llm_stats_get(client, &url, api_key).await?;
    quota.account_json = Some(val);
    Ok(quota)
}

pub fn stats_origin(base_url: &str) -> String {
    let trimmed = base_url.trim_end_matches('/');
    trimmed
        .strip_suffix("/stats/v1")
        .unwrap_or(trimmed)
        .to_string()
}

fn push_percent_encoded(out: &mut String, byte: u8) {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    out.push('%');
    out.push(HEX[(byte >> 4) as usize] as char);
    out.push(HEX[(byte & 0x0f) as usize] as char);
}

fn encode_query_component(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for &byte in raw.as_bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            push_percent_encoded(&mut out, byte);
        }
    }
    out
}

fn encode_path_segment(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = String::with_capacity(raw.len());
    let mut i = 0;
    while i < bytes.len() {
        let byte = bytes[i];
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'~') {
            out.push(byte as char);
            i += 1;
        } else if byte == b'.' {
            let dots = bytes[i..].iter().take_while(|&&d| d == b'.').count();
            let after = &bytes[i + dots..];
            let is_dot_segment = (dots == 1 || dots == 2)
                && (after.is_empty() || after[0] == b'/' || after[0] == b'\\');
            if is_dot_segment {
                for _ in 0..dots {
                    push_percent_encoded(&mut out, b'.');
                }
            } else {
                for _ in 0..dots {
                    out.push('.');
                }
            }
            i += dots;
        } else if byte == b'/' {
            out.push_str("%2F");
            i += 1;
        } else if byte == b'\\' {
            out.push_str("%5C");
            i += 1;
        } else if byte == b'%' {
            // Encode literal % in all cases, including %2e/%252e and
            // dot-like sequences, so a server cannot decode it into
            // traversal or an escape.
            push_percent_encoded(&mut out, b'%');
            i += 1;
        } else {
            // Space/control, other reserved delimiters, and non-ASCII bytes.
            push_percent_encoded(&mut out, byte);
            i += 1;
        }
    }
    out
}

pub async fn fetch_model_indexes(
    client: &Client,
    base_url: &str,
    model_id: &str,
) -> Result<HashMap<String, (u32, f64)>, ApiError> {
    let origin = stats_origin(base_url);
    let url = format!(
        "{origin}/leaderboard/indexes/models/{}",
        encode_path_segment(model_id)
    );
    let resp = client
        .get(&url)
        .send()
        .await
        .map_err(|e| ApiError::Other(e.without_url().to_string()))?;
    let status = resp.status();
    if status == StatusCode::NOT_FOUND {
        return Ok(HashMap::new());
    }
    if !status.is_success() {
        return Err(ApiError::Http {
            status: status.as_u16(),
            message: format!("indexes lookup failed for {model_id}"),
        });
    }
    let val: Value = resp
        .json()
        .await
        .map_err(|e| ApiError::Other(e.to_string()))?;
    let mut out = HashMap::new();
    if let Some(obj) = val.as_object() {
        for (cat, entry) in obj {
            let rank = entry
                .get("rank")
                .and_then(|v| v.as_u64())
                .and_then(|v| u32::try_from(v).ok());
            let conservative = entry
                .get("conservative")
                .or_else(|| entry.get("mu"))
                .and_then(|v| v.as_f64());
            if let (Some(r), Some(c)) = (rank, conservative) {
                out.insert(cat.to_lowercase(), (r, c));
            }
        }
    }
    Ok(out)
}

pub async fn fetch_llm_stats_data(
    client: &Client,
    base_url: &str,
    api_key: &str,
) -> Result<(Vec<StatsModel>, QuotaInfo), ApiError> {
    let base = base_url.trim_end_matches('/');
    let mut by_id: HashMap<String, StatsModel> = HashMap::new();
    let mut cursor: Option<String> = None;
    let mut fetched: u64 = 0;
    let mut pages: u32 = 0;

    let (models, quota_m) = loop {
        pages += 1;
        if pages > 200 {
            return Err(ApiError::Other(
                "llm-stats pagination exceeded 200 pages; aborting to avoid an incomplete catalog"
                    .to_string(),
            ));
        }
        let mut url = format!("{base}/models?limit=50");
        if let Some(c) = &cursor {
            url.push_str("&cursor=");
            url.push_str(&encode_query_component(c));
        }
        let (models_val, q) = llm_stats_get(client, &url, api_key).await?;

        let model_arr = models_val
            .get("models")
            .or_else(|| models_val.get("data"))
            .and_then(|v| v.as_array())
            .or_else(|| models_val.as_array())
            .cloned()
            .unwrap_or_default();
        fetched += model_arr.len() as u64;

        for m in model_arr {
            let id = m
                .get("id")
                .or_else(|| m.get("model_id"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            if id.is_empty() {
                continue;
            }
            let name = m
                .get("name")
                .or_else(|| m.get("model_name"))
                .and_then(|v| v.as_str())
                .unwrap_or(&id)
                .to_string();
            let slug = m.get("slug").and_then(|v| v.as_str()).map(String::from);
            let organization = m
                .get("organization")
                .and_then(|v| v.get("id"))
                .and_then(|v| v.as_str())
                .map(String::from)
                .or_else(|| {
                    m.get("organization")
                        .and_then(|v| v.get("name"))
                        .and_then(|v| v.as_str())
                        .map(String::from)
                });
            let mut top_scores = HashMap::new();
            if let Some(obj) = m.get("top_scores").and_then(|v| v.as_object()) {
                for (k, v) in obj {
                    if let Some(score) = v.as_f64() {
                        top_scores.insert(k.to_lowercase(), score);
                    }
                }
            }
            by_id.insert(
                id.clone(),
                StatsModel {
                    id,
                    name,
                    slug,
                    organization,
                    top_scores,
                    param_count: m.get("param_count").and_then(|v| v.as_u64()),
                },
            );
        }

        cursor = models_val
            .get("next_cursor")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(String::from);
        if cursor.is_none() {
            if let Some(total) = models_val.get("total").and_then(|v| v.as_u64()) {
                if fetched < total {
                    return Err(ApiError::Other(format!(
                        "llm-stats returned {fetched} models but total is {total}; aborting instead of using an incomplete catalog"
                    )));
                }
            }
            break (by_id.into_values().collect(), q);
        }
    };

    Ok((models, quota_m))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};

    fn spawn_mock(pages: Vec<serde_json::Value>) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            for conn in listener.incoming() {
                let mut conn = conn.unwrap();
                let mut buf = [0u8; 8192];
                let n = conn.read(&mut buf).unwrap();
                let req = String::from_utf8_lossy(&buf[..n]);
                let path = req.split_whitespace().nth(1).unwrap_or("");
                let page = if path.contains("cursor=p2") { 1 } else { 0 };
                let body = pages[page].to_string();
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                conn.write_all(resp.as_bytes()).unwrap();
            }
        });
        format!("http://{addr}/stats/v1")
    }

    fn spawn_mock_capture(pages: Vec<serde_json::Value>) -> (String, Arc<Mutex<Vec<String>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let paths = Arc::new(Mutex::new(Vec::new()));
        let server_paths = Arc::clone(&paths);
        std::thread::spawn(move || {
            for conn in listener.incoming() {
                let mut conn = conn.unwrap();
                let mut buf = [0u8; 8192];
                let n = conn.read(&mut buf).unwrap();
                let req = String::from_utf8_lossy(&buf[..n]);
                let path = req.split_whitespace().nth(1).unwrap_or("").to_string();
                let index = {
                    let mut recorded = server_paths.lock().unwrap();
                    recorded.push(path.clone());
                    recorded.len() - 1
                };
                let body = pages[index.min(pages.len() - 1)].to_string();
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                conn.write_all(resp.as_bytes()).unwrap();
            }
        });
        (format!("http://{addr}/stats/v1"), paths)
    }

    #[test]
    fn test_into_exit_error_quota_and_other() {
        let (code, msg) = ApiError::QuotaExceeded {
            message: "limit".to_string(),
            reset_at: Some("2026-01-01T00:00:00Z".to_string()),
            help_url: Some("https://example.com".to_string()),
        }
        .into_exit_error("ctx: ");
        assert_eq!(code, 4);
        assert_eq!(
            msg,
            "ctx: limit (reset_at: 2026-01-01T00:00:00Z) (help: https://example.com)"
        );

        let (code, msg) = ApiError::Http {
            status: 500,
            message: "boom".to_string(),
        }
        .into_exit_error("ctx: ");
        assert_eq!(code, 3);
        assert_eq!(msg, "upstream HTTP 500: boom");
    }

    #[tokio::test]
    async fn fetches_all_pages() {
        let pages = vec![
            json!({"models": [{"id": "a", "name": "A", "top_scores": {}}], "next_cursor": "p2", "total": 3}),
            json!({"models": [{"id": "b", "name": "B", "top_scores": {}}, {"id": "c", "name": "C", "top_scores": {}}], "total": 3}),
        ];
        let base = spawn_mock(pages);
        let client = build_http_client().unwrap();
        let (models, quota) = fetch_llm_stats_data(&client, &base, "key").await.unwrap();
        assert_eq!(models.len(), 3);
        assert_eq!(quota.remaining, None);
    }

    #[tokio::test]
    async fn rejects_incomplete_catalog() {
        let pages = vec![
            json!({"models": [{"id": "a", "name": "A", "top_scores": {}}], "next_cursor": "p2", "total": 3}),
            json!({"models": [{"id": "b", "name": "B", "top_scores": {}}], "total": 3}),
        ];
        let base = spawn_mock(pages);
        let client = build_http_client().unwrap();
        let err = fetch_llm_stats_data(&client, &base, "key")
            .await
            .unwrap_err();
        assert!(err.to_string().contains("returned 2 models but total is 3"));
    }

    #[test]
    fn test_encode_query_component() {
        assert_eq!(
            encode_query_component("a b/c?d&e=f+g~h"),
            "a%20b%2Fc%3Fd%26e%3Df%2Bg~h"
        );
        assert_eq!(encode_query_component("lfm3-1.7b"), "lfm3-1.7b");
        assert_eq!(encode_query_component(""), "");
        assert_eq!(encode_query_component("é"), "%C3%A9");
    }

    #[test]
    fn test_encode_path_segment() {
        assert_eq!(encode_path_segment("normal-model.v1"), "normal-model.v1");
        assert_eq!(encode_path_segment("a/b"), "a%2Fb");
        assert_eq!(encode_path_segment("a\\b"), "a%5Cb");
        assert_eq!(encode_path_segment(".."), "%2E%2E");
        assert_eq!(encode_path_segment("."), "%2E");
        assert_eq!(encode_path_segment("a/../b"), "a%2F%2E%2E%2Fb");
        assert_eq!(encode_path_segment("a b"), "a%20b");
        assert_eq!(encode_path_segment("a\u{1}"), "a%01");
        assert_eq!(encode_path_segment("a%2Eb"), "a%252Eb");
        assert_eq!(encode_path_segment("a..b"), "a..b");
        assert_eq!(encode_path_segment("..."), "...");
        assert_eq!(encode_path_segment("é"), "%C3%A9");
    }

    #[test]
    fn test_encode_path_segment_double_encoded_traversal() {
        assert_eq!(encode_path_segment("%2e%2e"), "%252e%252e");
        assert_eq!(encode_path_segment("%252e%252e"), "%25252e%25252e");
    }

    #[tokio::test]
    async fn fetches_stats_cursor_encoded() {
        let pages = vec![
            json!({"models": [{"id": "a", "name": "A", "top_scores": {}}], "next_cursor": "a b/c?d&e=f+g", "total": 2}),
            json!({"models": [{"id": "b", "name": "B", "top_scores": {}}], "total": 2}),
        ];
        let (base, paths) = spawn_mock_capture(pages);
        let client = build_http_client().unwrap();
        let (models, _) = fetch_llm_stats_data(&client, &base, "key").await.unwrap();
        assert_eq!(models.len(), 2);
        let paths = paths.lock().unwrap();
        assert_eq!(paths.len(), 2);
        let second = &paths[1];
        assert!(
            second.contains("cursor=a%20b%2Fc%3Fd%26e%3Df%2Bg"),
            "second path: {second}"
        );
        assert!(
            !second.contains("cursor=a b/c?d&e=f+g"),
            "raw cursor in path: {second}"
        );
    }

    #[tokio::test]
    async fn fetches_model_indexes_with_encoded_path() {
        let (base, paths) = spawn_mock_capture(vec![json!({})]);
        let client = build_http_client().unwrap();
        let indexes = fetch_model_indexes(&client, &base, "a/../b c")
            .await
            .unwrap();
        assert!(indexes.is_empty());
        let paths = paths.lock().unwrap();
        assert_eq!(paths.len(), 1);
        assert!(
            paths[0].contains("/leaderboard/indexes/models/a%2F%2E%2E%2Fb%20c"),
            "path: {}",
            paths[0]
        );
    }

    #[tokio::test]
    async fn fetches_model_indexes_with_double_encoded_traversal() {
        let (base, paths) = spawn_mock_capture(vec![json!({})]);
        let client = build_http_client().unwrap();
        let indexes = fetch_model_indexes(&client, &base, "%2e%2e").await.unwrap();
        assert!(indexes.is_empty());
        let paths = paths.lock().unwrap();
        assert_eq!(paths.len(), 1);
        assert!(
            paths[0].contains("/leaderboard/indexes/models/%252e%252e"),
            "path: {}",
            paths[0]
        );
    }
}
