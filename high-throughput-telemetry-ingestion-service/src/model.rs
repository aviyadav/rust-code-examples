//! Canonical telemetry signal shared by the wire format, the WAL and the block
//! store. Keeping one flat record type for metrics, logs and spans keeps the
//! hot path free of per-signal special cases.

use std::collections::BTreeMap;
use std::fmt;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// The three supported signal types.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Kind {
    Metric,
    Log,
    Span,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Metric => "metric",
            Kind::Log => "log",
            Kind::Span => "span",
        }
    }

    pub fn code(self) -> u8 {
        match self {
            Kind::Metric => 0,
            Kind::Log => 1,
            Kind::Span => 2,
        }
    }

    pub fn from_code(code: u8) -> Option<Kind> {
        match code {
            0 => Some(Kind::Metric),
            1 => Some(Kind::Log),
            2 => Some(Kind::Span),
            _ => None,
        }
    }

    pub fn parse(s: &str) -> Option<Kind> {
        match s {
            "metric" => Some(Kind::Metric),
            "log" => Some(Kind::Log),
            "span" => Some(Kind::Span),
            _ => None,
        }
    }
}

impl fmt::Display for Kind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl Serialize for Kind {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for Kind {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        Kind::parse(&s).ok_or_else(|| serde::de::Error::custom("kind must be metric, log or span"))
    }
}

/// A single telemetry record. Fields are shared across kinds: a metric uses
/// `name`/`value`, a log uses `level`/`message`, a span uses the trace fields.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Point {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub tenant: String,
    pub kind: Kind,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub ts: i64,
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub value: f64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub level: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub message: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub trace_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub span_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub parent_span_id: String,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub duration_ns: i64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub status: String,
    /// Ordered map: deterministic encoding keeps dictionary compression stable.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub attrs: BTreeMap<String, String>,
}

fn is_zero_i64(v: &i64) -> bool {
    *v == 0
}
fn is_zero_f64(v: &f64) -> bool {
    *v == 0.0
}

impl Point {
    pub fn new(kind: Kind, name: impl Into<String>) -> Point {
        Point {
            tenant: String::new(),
            kind,
            name: name.into(),
            ts: 0,
            value: 0.0,
            level: String::new(),
            message: String::new(),
            trace_id: String::new(),
            span_id: String::new(),
            parent_span_id: String::new(),
            duration_ns: 0,
            status: String::new(),
            attrs: BTreeMap::new(),
        }
    }

    pub fn metric(name: impl Into<String>, value: f64) -> Point {
        let mut p = Point::new(Kind::Metric, name);
        p.value = value;
        p
    }

    pub fn log(level: impl Into<String>, message: impl Into<String>) -> Point {
        let mut p = Point::new(Kind::Log, "");
        p.level = level.into();
        p.message = message.into();
        p
    }

    pub fn span(
        name: impl Into<String>,
        trace_id: impl Into<String>,
        span_id: impl Into<String>,
    ) -> Point {
        let mut p = Point::new(Kind::Span, name);
        p.trace_id = trace_id.into();
        p.span_id = span_id.into();
        p
    }

    pub fn with_tenant(mut self, tenant: impl Into<String>) -> Point {
        self.tenant = tenant.into();
        self
    }

    pub fn with_ts(mut self, ts: i64) -> Point {
        self.ts = ts;
        self
    }

    pub fn with_attr(mut self, key: impl Into<String>, value: impl Into<String>) -> Point {
        self.attrs.insert(key.into(), value.into());
        self
    }

    /// Compact one-line rendering used by logs and the CLI.
    pub fn summary(&self) -> String {
        let mut s = format!("{} {}", self.kind, self.name);
        s.push_str(&format!(" ts={}", self.ts));
        if self.value != 0.0 {
            s.push_str(&format!(" value={}", self.value));
        }
        if !self.level.is_empty() {
            s.push_str(&format!(" level={}", self.level));
        }
        if !self.message.is_empty() {
            s.push_str(&format!(" msg={}", self.message));
        }
        s
    }
}

/// Bounds applied to every accepted point.
#[derive(Debug, Clone)]
pub struct Limits {
    pub max_attr_keys: usize,
    pub max_attr_key_len: usize,
    pub max_attr_value_len: usize,
    pub max_name_len: usize,
    pub max_message_len: usize,
    pub max_tenant_len: usize,
    pub max_past_skew_ns: i64,
    pub max_future_skew_ns: i64,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            max_attr_keys: 32,
            max_attr_key_len: 128,
            max_attr_value_len: 1024,
            max_name_len: 256,
            max_message_len: 8192,
            max_tenant_len: 64,
            max_past_skew_ns: 365 * 24 * 3600 * 1_000_000_000,
            max_future_skew_ns: 600 * 1_000_000_000,
        }
    }
}

/// A rejected field, cheap to build on the reject path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldError {
    pub field: &'static str,
    pub reason: String,
}

impl FieldError {
    pub fn new(field: &'static str, reason: impl Into<String>) -> FieldError {
        FieldError {
            field,
            reason: reason.into(),
        }
    }
}

impl fmt::Display for FieldError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.field, self.reason)
    }
}

impl std::error::Error for FieldError {}

impl Limits {
    /// Applies defaults and validates the point in place. Returns the first
    /// violation; valid points are never modified apart from the timestamp.
    pub fn normalize(&self, p: &mut Point, now_ns: i64) -> Result<(), FieldError> {
        if p.tenant.is_empty() {
            return Err(FieldError::new("tenant", "required"));
        }
        if p.tenant.len() > self.max_tenant_len {
            return Err(FieldError::new("tenant", "longer than limit"));
        }
        if !valid_tenant(&p.tenant) {
            return Err(FieldError::new("tenant", "must match [A-Za-z0-9._-]"));
        }
        if p.ts == 0 {
            p.ts = now_ns;
        }
        if p.ts < 0 {
            return Err(FieldError::new("ts", "must not be negative"));
        }
        if now_ns.saturating_sub(p.ts) > self.max_past_skew_ns {
            return Err(FieldError::new("ts", "older than the accepted window"));
        }
        if p.ts.saturating_sub(now_ns) > self.max_future_skew_ns {
            return Err(FieldError::new("ts", "too far in the future"));
        }
        if p.name.len() > self.max_name_len {
            return Err(FieldError::new("name", "longer than limit"));
        }
        if p.message.len() > self.max_message_len {
            return Err(FieldError::new("message", "longer than limit"));
        }

        match p.kind {
            Kind::Metric => {
                if p.name.is_empty() {
                    return Err(FieldError::new("name", "required for metrics"));
                }
                if !p.value.is_finite() {
                    return Err(FieldError::new("value", "must be finite"));
                }
            }
            Kind::Log => {
                if p.message.is_empty() {
                    return Err(FieldError::new("message", "required for logs"));
                }
            }
            Kind::Span => {
                if p.name.is_empty() {
                    return Err(FieldError::new("name", "required for spans"));
                }
                if !is_hex(&p.trace_id, 16, 32) {
                    return Err(FieldError::new("trace_id", "must be 16 or 32 hex chars"));
                }
                if !is_hex(&p.span_id, 16, 16) {
                    return Err(FieldError::new("span_id", "must be 16 hex chars"));
                }
                if !p.parent_span_id.is_empty() && !is_hex(&p.parent_span_id, 16, 16) {
                    return Err(FieldError::new("parent_span_id", "must be 16 hex chars"));
                }
                if p.duration_ns < 0 {
                    return Err(FieldError::new("duration_ns", "must not be negative"));
                }
            }
        }

        if p.attrs.len() > self.max_attr_keys {
            return Err(FieldError::new("attrs", "too many keys"));
        }
        for (k, v) in &p.attrs {
            if k.is_empty() {
                return Err(FieldError::new("attrs", "empty key"));
            }
            if k.len() > self.max_attr_key_len {
                return Err(FieldError::new("attrs", "key longer than limit"));
            }
            if k.contains('=') || k.contains('\0') {
                return Err(FieldError::new("attrs", "key must not contain '=' or NUL"));
            }
            if v.len() > self.max_attr_value_len {
                return Err(FieldError::new("attrs", "value longer than limit"));
            }
        }
        Ok(())
    }
}

fn valid_tenant(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'.' || c == b'_' || c == b'-')
}

fn is_hex(s: &str, min: usize, max: usize) -> bool {
    s.len() >= min && s.len() <= max && s.bytes().all(|c| c.is_ascii_hexdigit())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn now() -> i64 {
        1_700_000_000_000_000_000
    }

    #[test]
    fn accepts_valid_metric() {
        let mut p = Point::metric("cpu.usage", 0.42).with_tenant("acme");
        assert!(Limits::default().normalize(&mut p, now()).is_ok());
        assert_eq!(p.ts, now(), "normalize fills a zero timestamp");
    }

    #[test]
    fn fills_timestamp() {
        let mut p = Point::metric("m", 1.0).with_tenant("acme");
        Limits::default().normalize(&mut p, now()).unwrap();
        assert!(p.ts > 0);
    }

    #[test]
    fn rejects_bad_tenant_and_bad_span_ids() {
        let mut p = Point::metric("m", 1.0).with_tenant("bad/tenant");
        assert!(Limits::default().normalize(&mut p, now()).is_err());

        let mut s = Point::span("op", "abc", "def").with_tenant("acme");
        assert!(Limits::default().normalize(&mut s, now()).is_err());
    }

    #[test]
    fn rejects_non_finite_metric_values() {
        let mut p = Point::metric("m", f64::NAN).with_tenant("acme");
        assert!(Limits::default().normalize(&mut p, now()).is_err());
    }
}
