//! Request routing and the ingest/flush handlers.

use std::collections::HashMap;
use std::io::Read;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tiny_http::{Header, Method, Request, Response};

use crate::model::Point;
use crate::service::{Auth, Service};
use crate::timeutil::now_nanos;

/// A fully rendered response, written once per request.
pub struct Reply {
    pub status: u16,
    pub body: Vec<u8>,
    pub content_type: &'static str,
}

impl Reply {
    pub fn json<T: Serialize>(status: u16, value: &T) -> Reply {
        match serde_json::to_vec(value) {
            Ok(body) => Reply {
                status,
                body,
                content_type: "application/json",
            },
            Err(err) => Reply::error(500, format!("encode response: {err}")),
        }
    }

    pub fn text(status: u16, body: impl Into<String>) -> Reply {
        Reply {
            status,
            body: body.into().into_bytes(),
            content_type: "text/plain; charset=utf-8",
        }
    }

    pub fn error(status: u16, message: impl Into<String>) -> Reply {
        #[derive(Serialize)]
        struct ErrorBody {
            error: String,
        }
        Reply::json(
            status,
            &ErrorBody {
                error: message.into(),
            },
        )
    }
}

/// Query string parameters, percent-decoded.
pub struct Params {
    map: HashMap<String, Vec<String>>,
}

impl Params {
    pub fn parse(query: &str) -> Params {
        let mut map: HashMap<String, Vec<String>> = HashMap::new();
        for pair in query.split('&').filter(|p| !p.is_empty()) {
            let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
            map.entry(percent_decode(key))
                .or_default()
                .push(percent_decode(value));
        }
        Params { map }
    }

    pub fn first(&self, key: &str) -> Option<&str> {
        self.map
            .get(key)
            .and_then(|v| v.first())
            .map(|s| s.as_str())
    }

    pub fn all(&self, key: &str) -> Vec<&str> {
        self.map
            .get(key)
            .map(|v| v.iter().map(|s| s.as_str()).collect())
            .unwrap_or_default()
    }

    pub fn u64(&self, key: &str) -> Result<Option<u64>, String> {
        match self.first(key) {
            None => Ok(None),
            Some(raw) => raw
                .parse::<u64>()
                .map(Some)
                .map_err(|_| format!("parameter {key} must be a positive integer")),
        }
    }
}

fn percent_decode(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < bytes.len() => {
                let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or("");
                match u8::from_str_radix(hex, 16) {
                    Ok(b) => {
                        out.push(b);
                        i += 3;
                    }
                    Err(_) => {
                        out.push(bytes[i]);
                        i += 1;
                    }
                }
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Entry point for every request.
pub fn handle(service: &Arc<Service>, mut request: Request) {
    let started = Instant::now();
    let method = request.method().clone();
    let url = request.url().to_string();
    let (path, query) = url.split_once('?').unwrap_or((url.as_str(), ""));

    let reply = dispatch(service, &mut request, &method, path, query);

    let mut response = Response::from_data(reply.body).with_status_code(reply.status);
    if let Ok(header) = Header::from_bytes(&b"Content-Type"[..], reply.content_type.as_bytes()) {
        response = response.with_header(header);
    }
    let _ = request.respond(response);
    service.metrics.http_latency.observe(started.elapsed());
}

fn dispatch(
    service: &Arc<Service>,
    request: &mut Request,
    method: &Method,
    path: &str,
    query: &str,
) -> Reply {
    let post = *method == Method::Post;
    let get = *method == Method::Get;

    match path {
        "/v1/ingest" if post => ingest(service, request),
        "/v1/flush" if post => flush(service, query),
        "/v1/query" if get => super::routes_query::query(service, query),
        "/v1/stats" if get => super::routes_admin::stats(service),
        "/metrics" if get => Reply {
            status: 200,
            body: service.metrics.render_prometheus().into_bytes(),
            content_type: "text/plain; version=0.0.4; charset=utf-8",
        },
        "/healthz" if get => Reply::text(200, "ok\n"),
        "/readyz" if get => Reply::text(200, "ready\n"),
        "/v1/version" if get => super::routes_admin::version(service),
        "/" | "/v1" if get => super::routes_admin::index(service),
        _ => Reply::error(404, format!("no route for {method} {path}")),
    }
}

// --- ingest ----------------------------------------------------------------

#[derive(Debug, Deserialize)]
struct Envelope {
    #[serde(default)]
    tenant: String,
    #[serde(default)]
    points: Vec<Point>,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum IngestBody {
    Envelope(Envelope),
    Bare(Vec<Point>),
}

#[derive(Debug, Serialize)]
struct PointReject {
    index: usize,
    field: &'static str,
    reason: String,
}

#[derive(Debug, Serialize)]
struct IngestResponse {
    accepted: usize,
    rejected: usize,
    errors: Vec<PointReject>,
    queue_depth: usize,
    took_ms: f64,
}

fn ingest(service: &Arc<Service>, request: &mut Request) -> Reply {
    let key = api_key(request);
    let auth = match service.authenticate(key.as_deref()) {
        Some(auth) => auth,
        None => {
            service
                .metrics
                .ingest_rejected_auth
                .fetch_add(1, Ordering::Relaxed);
            return Reply::error(401, "invalid or missing api key");
        }
    };

    let limit = service.config.limits.max_body_bytes;
    let mut body = Vec::new();
    let mut reader = request.as_reader().take(limit as u64 + 1);
    if let Err(err) = reader.read_to_end(&mut body) {
        return Reply::error(400, format!("read body: {err}"));
    }
    if body.len() > limit {
        service
            .metrics
            .ingest_rejected_bad_request
            .fetch_add(1, Ordering::Relaxed);
        return Reply::error(413, format!("body exceeds {limit} bytes"));
    }

    service
        .metrics
        .ingest_requests
        .fetch_add(1, Ordering::Relaxed);
    service
        .metrics
        .ingest_bytes
        .fetch_add(body.len() as u64, Ordering::Relaxed);
    let started = Instant::now();

    let parsed: IngestBody = match serde_json::from_slice(&body) {
        Ok(parsed) => parsed,
        Err(err) => {
            service
                .metrics
                .ingest_rejected_bad_request
                .fetch_add(1, Ordering::Relaxed);
            return Reply::error(400, format!("invalid JSON: {err}"));
        }
    };
    let (payload_tenant, points) = match parsed {
        IngestBody::Envelope(env) => (env.tenant, env.points),
        IngestBody::Bare(points) => (String::new(), points),
    };

    if points.len() > service.config.limits.max_points_per_request {
        service
            .metrics
            .ingest_rejected_bad_request
            .fetch_add(1, Ordering::Relaxed);
        return Reply::error(
            413,
            format!(
                "{} points exceeds limit of {}",
                points.len(),
                service.config.limits.max_points_per_request
            ),
        );
    }

    let tenant = match &auth {
        Auth::Tenant(tenant) => tenant.clone(),
        Auth::Open => payload_tenant,
    };
    if tenant.is_empty() {
        return Reply::error(400, "tenant is required");
    }
    if let Err(retry) = service.rate_check(&tenant, points.len().max(1) as u64) {
        service
            .metrics
            .ingest_rate_limited
            .fetch_add(1, Ordering::Relaxed);
        let mut reply = Reply::error(429, "rate limit exceeded for tenant");
        reply.body =
            format!("{{\"error\":\"rate limit exceeded\",\"retry_after_seconds\":{retry}}}")
                .into_bytes();
        return reply;
    }

    let now = now_nanos();
    let mut accepted: Vec<Point> = Vec::with_capacity(points.len());
    let mut errors: Vec<PointReject> = Vec::new();
    let mut rejected = 0usize;

    for (index, mut point) in points.into_iter().enumerate() {
        if point.tenant.is_empty() {
            point.tenant = tenant.clone();
        }
        if matches!(auth, Auth::Tenant(_)) && point.tenant != tenant {
            rejected += 1;
            if errors.len() < 5 {
                errors.push(PointReject {
                    index,
                    field: "tenant",
                    reason: "does not match the authenticated tenant".into(),
                });
            }
            continue;
        }
        match service.limits.normalize(&mut point, now) {
            Ok(()) => accepted.push(point),
            Err(err) => {
                rejected += 1;
                if errors.len() < 5 {
                    errors.push(PointReject {
                        index,
                        field: err.field,
                        reason: err.reason,
                    });
                }
            }
        }
    }

    service
        .metrics
        .ingest_invalid_points
        .fetch_add(rejected as u64, Ordering::Relaxed);
    service.metrics.ingest_latency.observe(started.elapsed());

    if accepted.is_empty() && rejected > 0 {
        return Reply::json(
            400,
            &IngestResponse {
                accepted: 0,
                rejected,
                errors,
                queue_depth: service.pipeline.queue_depth(),
                took_ms: started.elapsed().as_secs_f64() * 1000.0,
            },
        );
    }

    let accepted_count = accepted.len();
    match service.submit(accepted) {
        Ok(()) => {
            service
                .metrics
                .ingest_points
                .fetch_add(accepted_count as u64, Ordering::Relaxed);
            Reply::json(
                202,
                &IngestResponse {
                    accepted: accepted_count,
                    rejected,
                    errors,
                    queue_depth: service.pipeline.queue_depth(),
                    took_ms: started.elapsed().as_secs_f64() * 1000.0,
                },
            )
        }
        Err(err) => {
            service
                .metrics
                .ingest_rejected_busy
                .fetch_add(1, Ordering::Relaxed);
            Reply::error(503, format!("ingest queue unavailable: {err:?}"))
        }
    }
}

fn api_key(request: &Request) -> Option<String> {
    for header in request.headers() {
        if header.field.equiv("X-API-Key") {
            return Some(header.value.as_str().to_string());
        }
        if header.field.equiv("Authorization") {
            let value = header.value.as_str();
            if let Some(token) = value.strip_prefix("Bearer ") {
                return Some(token.trim().to_string());
            }
        }
    }
    None
}

// --- flush -----------------------------------------------------------------

#[derive(Debug, Serialize)]
struct FlushResponse {
    flushed_points: u64,
    blocks: u64,
    took_ms: f64,
}

fn flush(service: &Arc<Service>, query: &str) -> Reply {
    let params = Params::parse(query);
    let timeout_ms = match params.u64("timeout_ms") {
        Ok(Some(v)) => v.clamp(1, 120_000),
        Ok(None) => 10_000,
        Err(err) => return Reply::error(400, err),
    };
    match service.flush(Duration::from_millis(timeout_ms)) {
        Ok(report) => Reply::json(
            200,
            &FlushResponse {
                flushed_points: report.points,
                blocks: report.blocks,
                took_ms: report.took_ms,
            },
        ),
        Err(err) => Reply::error(503, err),
    }
}
