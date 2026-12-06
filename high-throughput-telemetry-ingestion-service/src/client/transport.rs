//! Thin blocking HTTP transport for the SDK and the load generator.
//!
//! `ureq` supplies connection pooling and keep-alive, which is exactly what the
//! benchmark loops need: one TLS-free socket per worker, reused across requests.

use std::time::Duration;

use ureq::Agent;

/// A failure that happened before a response was available.
#[derive(Debug, Clone)]
pub struct TransportError {
    pub message: String,
    /// False for errors that cannot succeed on retry, such as a refused
    /// connection or an unresolvable host.
    pub retryable: bool,
}

impl std::fmt::Display for TransportError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

/// A completed HTTP exchange.
pub struct HttpOutcome {
    pub status: u16,
    pub body: String,
    /// Server-suggested delay for 429/503 responses.
    pub retry_after: Option<u64>,
}

impl HttpOutcome {
    pub fn is_success(&self) -> bool {
        (200..300).contains(&self.status)
    }

    /// Whether the same request may succeed if retried later.
    pub fn is_retryable(&self) -> bool {
        self.status == 429 || self.status == 503 || self.status >= 500
    }

    pub fn json(&self) -> Result<serde_json::Value, String> {
        serde_json::from_str(&self.body).map_err(|e| format!("decode response: {e}"))
    }
}

/// Pooled client bound to one base URL.
pub struct Transport {
    agent: Agent,
    base: String,
    api_key: Option<String>,
    timeout: Duration,
}

impl Transport {
    pub fn new(base_url: &str, api_key: Option<&str>, timeout: Duration) -> Transport {
        let base = base_url.trim_end_matches('/').to_string();
        let agent = Agent::new();
        Transport {
            agent,
            base,
            api_key: api_key.map(|k| k.to_string()),
            timeout,
        }
    }

    pub fn base_url(&self) -> &str {
        &self.base
    }

    pub fn post(&self, path: &str, body: &str) -> Result<HttpOutcome, TransportError> {
        let url = format!("{}{}", self.base, path);
        let mut req = self
            .agent
            .post(&url)
            .set("Content-Type", "application/json")
            .set("Accept", "application/json")
            .timeout(self.timeout);
        if let Some(key) = &self.api_key {
            req = req.set("X-API-Key", key);
        }
        match req.send_string(body) {
            Ok(resp) => Ok(read_response(resp)),
            Err(ureq::Error::Status(code, resp)) => {
                let mut outcome = read_response(resp);
                outcome.status = code;
                Ok(outcome)
            }
            Err(ureq::Error::Transport(err)) => Err(transport_error(&err)),
        }
    }

    pub fn get(&self, path_and_query: &str) -> Result<HttpOutcome, TransportError> {
        let url = format!("{}{}", self.base, path_and_query);
        let mut req = self
            .agent
            .get(&url)
            .set("Accept", "application/json")
            .timeout(self.timeout);
        if let Some(key) = &self.api_key {
            req = req.set("X-API-Key", key);
        }
        match req.call() {
            Ok(resp) => Ok(read_response(resp)),
            Err(ureq::Error::Status(code, resp)) => {
                let mut outcome = read_response(resp);
                outcome.status = code;
                Ok(outcome)
            }
            Err(ureq::Error::Transport(err)) => Err(transport_error(&err)),
        }
    }
}

fn read_response(resp: ureq::Response) -> HttpOutcome {
    let status = resp.status();
    let retry_after = resp
        .header("Retry-After")
        .and_then(|v| v.trim().parse::<u64>().ok());
    let body = resp.into_string().unwrap_or_default();
    HttpOutcome {
        status,
        body,
        retry_after,
    }
}

fn transport_error(err: &ureq::Transport) -> TransportError {
    use ureq::ErrorKind;
    let retryable = !matches!(
        err.kind(),
        ErrorKind::ConnectionFailed | ErrorKind::Dns
    );
    TransportError {
        message: format!("transport: {err}"),
        retryable,
    }
}

/// Percent-encode a query parameter value.
pub fn encode_component(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for byte in raw.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char)
            }
            b' ' => out.push_str("%20"),
            other => out.push_str(&format!("%{other:02X}")),
        }
    }
    out
}

/// Build a query string from pairs, skipping empty values.
pub fn build_query(params: &[(&str, &str)]) -> String {
    let mut out = String::new();
    for (key, value) in params {
        if value.is_empty() {
            continue;
        }
        if !out.is_empty() {
            out.push('&');
        }
        out.push_str(&encode_component(key));
        out.push('=');
        out.push_str(&encode_component(value));
    }
    out
}
