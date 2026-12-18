//! Requests to model services: JSON over HTTPS with a timeout, retries of
//! the failures that may pass when tried again, and errors that name what
//! went wrong without quoting the request (it holds the key).
//!
//! The retry rules follow the official Anthropic and OpenAI SDKs
//! (`_base_client.py` and `_constants.py`, read 2026-12-17): the server's
//! `x-should-retry` header decides when present; otherwise 408, 409, 429
//! and 5xx answers and failed connections are retried, after the wait the
//! server asks for (`retry-after-ms`, `retry-after`) or else
//! 0.5 s * 2^n (at most 8 s) less up to a quarter at random. Diving adds:
//! a 429 for a reached spending limit is not retried (it will not pass
//! soon), and a server that asks to wait longer than [`MAX_SERVER_WAIT`]
//! gets an error instead of a silent wait.

use std::time::Duration;

use reqwest::Url;
use reqwest::header::{CONTENT_TYPE, HeaderMap, HeaderValue};
use serde_json::Value;

/// The longest wait a server can ask for before a retry; past it, the
/// request fails and says how long the server asked to wait.
pub const MAX_SERVER_WAIT: Duration = Duration::from_secs(60);

/// The largest answer Diving reads (a model's turn is far smaller).
const MAX_ANSWER_BYTES: usize = 16 * 1024 * 1024;

/// Why a request failed, after any retries.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ApiError {
    /// The HTTP status, when the service answered.
    pub status: Option<u16>,
    /// The service's error type (`error.type`).
    pub kind: Option<String>,
    /// A finer cause: `error.details.error_code` (Anthropic) or
    /// `error.code` (OpenAI).
    pub code: Option<String>,
    /// The service's message, or what failed on the way.
    pub message: String,
    /// The wait the service asked for, when it was longer than Diving waits.
    pub wait: Option<Duration>,
}

impl ApiError {
    pub fn new(message: impl Into<String>) -> ApiError {
        ApiError {
            message: message.into(),
            ..ApiError::default()
        }
    }

    /// From an error answer: Anthropic's `{"type":"error","error":{...}}`,
    /// OpenAI's `{"error":{...}}`, or anything else (its first line).
    pub fn from_answer(status: u16, body: &[u8]) -> ApiError {
        let mut e = ApiError {
            status: Some(status),
            ..ApiError::default()
        };
        let json: Option<Value> = serde_json::from_slice(body).ok();
        let err = json.as_ref().and_then(|v| v.get("error"));
        let text = |v: Option<&Value>| v.and_then(Value::as_str).map(str::to_string);
        match err {
            Some(Value::Object(o)) => {
                e.kind = text(o.get("type"));
                e.code = text(o.get("details").and_then(|d| d.get("error_code")))
                    .or_else(|| text(o.get("code")));
                e.message = text(o.get("message")).unwrap_or_default();
            }
            Some(Value::String(s)) => e.message = s.clone(),
            _ => {
                e.message = String::from_utf8_lossy(body).into_owned();
            }
        }
        e.message = diving_core::text::one_line_cut(&e.message, 400);
        if e.message.is_empty() {
            e.message = format!("HTTP {status}");
        }
        e
    }
}

/// An HTTP client for one service.
pub struct Http {
    client: reqwest::Client,
    max_retries: u32,
    timeout: Duration,
}

impl Http {
    /// `direct`: connect without the system's proxy (for a server on this
    /// computer, which a proxy could not reach).
    pub fn new(timeout: Duration, max_retries: u32, direct: bool) -> Result<Http, String> {
        let mut b = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .timeout(timeout)
            .user_agent(concat!("diving/", env!("CARGO_PKG_VERSION")))
            // The APIs do not redirect, and a redirect would carry the key
            // (reqwest keeps headers such as x-api-key) to wherever it points.
            .redirect(reqwest::redirect::Policy::none());
        if direct {
            b = b.no_proxy();
        }
        let client = b.build().map_err(|e| format!("cannot set up HTTPS: {e}"))?;
        Ok(Http {
            client,
            max_retries,
            timeout,
        })
    }

    /// POST `body` (JSON) to `url`; the JSON answer. `on_retry` hears why
    /// and how long before each retry.
    pub async fn post(
        &self,
        url: &Url,
        headers: &HeaderMap,
        body: &[u8],
        on_retry: &(dyn Fn(&str) + Sync),
    ) -> Result<Value, ApiError> {
        let mut attempt: u32 = 0;
        loop {
            let (error, retry, asked) = match self.send(url, headers, body).await {
                Ok(v) => return Ok(v),
                Err(Failure::Answer {
                    error,
                    retry,
                    asked,
                }) => (error, retry, asked),
                Err(Failure::Transport { error, retry }) => (error, retry, None),
            };
            if !retry || attempt >= self.max_retries {
                return Err(error);
            }
            let wait = match asked {
                Some(w) if w > MAX_SERVER_WAIT => {
                    return Err(ApiError {
                        wait: Some(w),
                        ..error
                    });
                }
                Some(w) => w,
                None => backoff(attempt, random_unit()),
            };
            on_retry(&format!(
                "{}: trying again in {:.1} s",
                describe_briefly(&error),
                wait.as_secs_f64()
            ));
            tokio::time::sleep(wait).await;
            attempt += 1;
        }
    }

    async fn send(&self, url: &Url, headers: &HeaderMap, body: &[u8]) -> Result<Value, Failure> {
        let sent = self
            .client
            .post(url.clone())
            .headers(headers.clone())
            .header(CONTENT_TYPE, HeaderValue::from_static("application/json"))
            .body(body.to_vec())
            .send()
            .await;
        let mut resp = match sent {
            Ok(r) => r,
            Err(e) => return Err(self.transport(url, &e, None)),
        };
        let status = resp.status().as_u16();
        let answer_headers = resp.headers().clone();
        let mut bytes = Vec::new();
        loop {
            match resp.chunk().await {
                Ok(Some(chunk)) => {
                    if bytes.len() + chunk.len() > MAX_ANSWER_BYTES {
                        return Err(Failure::Answer {
                            error: ApiError {
                                status: Some(status),
                                ..ApiError::new("the answer is larger than 16 MB")
                            },
                            retry: false,
                            asked: None,
                        });
                    }
                    bytes.extend_from_slice(&chunk);
                }
                Ok(None) => break,
                Err(e) => return Err(self.transport(url, &e, Some(&answer_headers))),
            }
        }
        if (200..300).contains(&status) {
            return serde_json::from_slice(&bytes).map_err(|e| Failure::Answer {
                error: ApiError {
                    status: Some(status),
                    ..ApiError::new(format!("the answer is not JSON ({e})"))
                },
                retry: false,
                asked: None,
            });
        }
        let error = ApiError::from_answer(status, &bytes);
        let retry = should_retry(status, &answer_headers, &error);
        Err(Failure::Answer {
            error,
            retry,
            asked: server_wait(&answer_headers),
        })
    }

    fn transport(&self, url: &Url, e: &reqwest::Error, headers: Option<&HeaderMap>) -> Failure {
        let host = match (url.host_str(), url.port()) {
            (Some(h), Some(p)) => format!("{h}:{p}"),
            (Some(h), None) => h.to_string(),
            (None, _) => "the service".to_string(),
        };
        let message = if e.is_timeout() {
            format!(
                "{host} did not answer within {} s (agent.timeout_secs)",
                self.timeout.as_secs()
            )
        } else if e.is_connect() {
            format!("cannot connect to {host}: {}", error_chain(e))
        } else {
            format!("the connection to {host} failed: {}", error_chain(e))
        };
        let refused = headers
            .and_then(|h| h.get("x-should-retry"))
            .is_some_and(|v| v.as_bytes() == b"false");
        Failure::Transport {
            error: ApiError::new(message),
            retry: !refused,
        }
    }
}

enum Failure {
    /// The service answered with an error.
    Answer {
        error: ApiError,
        retry: bool,
        asked: Option<Duration>,
    },
    /// No complete answer arrived.
    Transport { error: ApiError, retry: bool },
}

/// What really failed (refused connection, DNS, TLS ...): the innermost
/// cause, which the outer errors only wrap with the request's URL.
fn error_chain(e: &dyn std::error::Error) -> String {
    let mut deepest = e.to_string();
    let mut source = e.source();
    while let Some(cause) = source {
        let c = cause.to_string();
        if !c.trim().is_empty() {
            deepest = c;
        }
        source = cause.source();
    }
    diving_core::text::one_line_cut(&deepest, 300)
}

/// Whether an error answer may pass when sent again.
pub fn should_retry(status: u16, headers: &HeaderMap, error: &ApiError) -> bool {
    match headers.get("x-should-retry").map(HeaderValue::as_bytes) {
        Some(b"true") => return true,
        Some(b"false") => return false,
        _ => {}
    }
    // Anthropic: the account's monthly spending limit, not a rate limit.
    if status == 429 && error.code.as_deref() == Some("enforced_spend_limit_reached") {
        return false;
    }
    matches!(status, 408 | 409 | 429) || status >= 500
}

/// The wait the server asks for: `retry-after-ms`, else `retry-after` in
/// seconds. (An HTTP date in `retry-after` is not read: the backoff applies.)
pub fn server_wait(headers: &HeaderMap) -> Option<Duration> {
    let number = |name: &str| {
        headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.trim().parse::<f64>().ok())
            .filter(|n| n.is_finite() && *n > 0.0)
    };
    if let Some(ms) = number("retry-after-ms") {
        return Some(Duration::from_secs_f64((ms / 1000.0).min(1e6)));
    }
    number("retry-after").map(|s| Duration::from_secs_f64(s.min(1e6)))
}

/// The wait before retry number `attempt` + 1 when the server asks for
/// none: 0.5 s doubling up to 8 s, less up to a quarter (`unit` in [0, 1)).
pub fn backoff(attempt: u32, unit: f64) -> Duration {
    let base = (0.5 * 2f64.powi(attempt.min(30) as i32)).min(8.0);
    Duration::from_secs_f64(base * (1.0 - 0.25 * unit.clamp(0.0, 1.0)))
}

fn random_unit() -> f64 {
    let mut b = [0u8; 4];
    if getrandom::fill(&mut b).is_err() {
        return 0.5;
    }
    u32::from_le_bytes(b) as f64 / (u32::MAX as f64 + 1.0)
}

/// A few words for a retry notice: "rate limited (429)".
fn describe_briefly(e: &ApiError) -> String {
    match e.status {
        Some(429) => "rate limited (429)".into(),
        Some(529) => "the service is overloaded (529)".into(),
        Some(s) if s >= 500 => format!("the service failed ({s})"),
        Some(s) => format!("HTTP {s}"),
        None => e.message.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headers(pairs: &[(&'static str, &'static str)]) -> HeaderMap {
        let mut h = HeaderMap::new();
        for (k, v) in pairs {
            h.insert(*k, HeaderValue::from_static(v));
        }
        h
    }

    #[test]
    fn retries_follow_the_sdks() {
        let e = ApiError::default();
        for s in [408, 409, 429, 500, 502, 503, 529] {
            assert!(should_retry(s, &HeaderMap::new(), &e), "{s}");
        }
        for s in [400, 401, 403, 404, 413, 422] {
            assert!(!should_retry(s, &HeaderMap::new(), &e), "{s}");
        }
        assert!(should_retry(
            400,
            &headers(&[("x-should-retry", "true")]),
            &e
        ));
        assert!(!should_retry(
            503,
            &headers(&[("x-should-retry", "false")]),
            &e
        ));
        let cap = ApiError {
            code: Some("enforced_spend_limit_reached".into()),
            ..ApiError::default()
        };
        assert!(!should_retry(429, &HeaderMap::new(), &cap));
    }

    #[test]
    fn the_server_says_how_long_to_wait() {
        let ms = headers(&[("retry-after-ms", "250"), ("retry-after", "9")]);
        assert_eq!(server_wait(&ms), Some(Duration::from_millis(250)));
        assert_eq!(
            server_wait(&headers(&[("retry-after", "1.5")])),
            Some(Duration::from_millis(1500))
        );
        for bad in ["0", "-3", "soon", "Wed, 21 Oct 2026 07:28:00 GMT"] {
            let h = HeaderMap::from_iter([(
                reqwest::header::RETRY_AFTER,
                HeaderValue::from_str(bad).unwrap(),
            )]);
            assert_eq!(server_wait(&h), None, "{bad}");
        }
    }

    #[test]
    fn backoff_doubles_to_eight_seconds_less_a_random_quarter() {
        assert_eq!(backoff(0, 0.0), Duration::from_millis(500));
        assert_eq!(backoff(1, 0.0), Duration::from_secs(1));
        assert_eq!(backoff(4, 0.0), Duration::from_secs(8));
        assert_eq!(backoff(40, 0.0), Duration::from_secs(8));
        assert_eq!(backoff(0, 1.0), Duration::from_millis(375));
        let r = random_unit();
        assert!((0.0..1.0).contains(&r));
    }

    #[test]
    fn error_answers_are_read_from_either_service() {
        let a = ApiError::from_answer(
            429,
            br#"{"type":"error","error":{"type":"rate_limit_error","message":"Slow down","details":{"error_code":"enforced_spend_limit_reached"}}}"#,
        );
        assert_eq!(a.kind.as_deref(), Some("rate_limit_error"));
        assert_eq!(a.code.as_deref(), Some("enforced_spend_limit_reached"));
        assert_eq!(a.message, "Slow down");
        let o = ApiError::from_answer(
            401,
            br#"{"error":{"message":"Incorrect API key","type":"invalid_request_error","code":"invalid_api_key"}}"#,
        );
        assert_eq!(o.code.as_deref(), Some("invalid_api_key"));
        let html = ApiError::from_answer(502, b"<html>\r\n<b>Bad gateway</b>\x1b[2J</html>");
        assert!(!html.message.contains('\n') && !html.message.contains('\x1b'));
        assert_eq!(ApiError::from_answer(500, b"").message, "HTTP 500");
    }
}
