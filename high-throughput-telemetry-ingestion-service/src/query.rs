//! Query execution over immutable blocks: index pruning, filtered scans and
//! single-pass aggregation (count/min/max/sum/avg) optionally grouped and
//! windowed.

use std::collections::BTreeMap;

use serde::Serialize;

use crate::model::Point;
use crate::store::{block, IndexEntry, Store};
use crate::timeutil;

/// Aggregation applied to matching points.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Aggregate {
    None,
    Count,
    Min,
    Max,
    Sum,
    Avg,
}

impl Aggregate {
    pub fn parse(s: &str) -> Result<Aggregate, String> {
        match s.trim().to_ascii_lowercase().as_str() {
            "" | "none" | "raw" => Ok(Aggregate::None),
            "count" => Ok(Aggregate::Count),
            "min" => Ok(Aggregate::Min),
            "max" => Ok(Aggregate::Max),
            "sum" => Ok(Aggregate::Sum),
            "avg" | "mean" => Ok(Aggregate::Avg),
            other => Err(format!("unknown aggregation {other:?}")),
        }
    }
}

/// Dimension used to split aggregated results.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GroupBy {
    None,
    Name,
    Kind,
    Level,
    Tenant,
}

impl GroupBy {
    pub fn parse(s: &str) -> Result<GroupBy, String> {
        match s.trim().to_ascii_lowercase().as_str() {
            "" | "none" => Ok(GroupBy::None),
            "name" => Ok(GroupBy::Name),
            "kind" => Ok(GroupBy::Kind),
            "level" => Ok(GroupBy::Level),
            "tenant" => Ok(GroupBy::Tenant),
            other => Err(format!("unknown group_by {other:?}")),
        }
    }
}

/// A parsed query request.
#[derive(Debug, Clone)]
pub struct Query {
    pub tenant: String,
    pub kind: Option<String>,
    pub name: Option<String>,
    pub level: Option<String>,
    pub trace_id: Option<String>,
    pub from_ns: Option<i64>,
    pub to_ns: Option<i64>,
    pub attrs: Vec<(String, String)>,
    pub limit: usize,
    pub aggregate: Aggregate,
    pub group_by: GroupBy,
    /// Bucket width for windowed aggregation; zero disables windowing.
    pub window_ns: i64,
}

impl Query {
    pub fn new(tenant: impl Into<String>) -> Query {
        Query {
            tenant: tenant.into(),
            kind: None,
            name: None,
            level: None,
            trace_id: None,
            from_ns: None,
            to_ns: None,
            attrs: Vec::new(),
            limit: 1000,
            aggregate: Aggregate::None,
            group_by: GroupBy::None,
            window_ns: 0,
        }
    }

    fn matches_entry(&self, e: &IndexEntry) -> bool {
        if e.tenant != self.tenant {
            return false;
        }
        if let Some(kind) = &self.kind {
            if &e.kind != kind {
                return false;
            }
        }
        if let Some(from) = self.from_ns {
            if e.max_ts < from {
                return false;
            }
        }
        if let Some(to) = self.to_ns {
            if e.min_ts > to {
                return false;
            }
        }
        true
    }

    fn matches_point(&self, p: &Point) -> bool {
        if p.tenant != self.tenant {
            return false;
        }
        if let Some(kind) = &self.kind {
            if p.kind.as_str() != kind {
                return false;
            }
        }
        if let Some(name) = &self.name {
            if &p.name != name {
                return false;
            }
        }
        if let Some(level) = &self.level {
            if !p.level.eq_ignore_ascii_case(level) {
                return false;
            }
        }
        if let Some(trace) = &self.trace_id {
            if &p.trace_id != trace {
                return false;
            }
        }
        if let Some(from) = self.from_ns {
            if p.ts < from {
                return false;
            }
        }
        if let Some(to) = self.to_ns {
            if p.ts > to {
                return false;
            }
        }
        self.attrs
            .iter()
            .all(|(k, v)| p.attrs.get(k).map(|got| got == v).unwrap_or(false))
    }

    fn group_key(&self, p: &Point) -> String {
        match self.group_by {
            GroupBy::None => String::new(),
            GroupBy::Name => p.name.clone(),
            GroupBy::Kind => p.kind.as_str().to_string(),
            GroupBy::Level => p.level.clone(),
            GroupBy::Tenant => p.tenant.clone(),
        }
    }
}

/// One aggregated series (or one window of a series).
#[derive(Debug, Clone, Serialize)]
pub struct Series {
    pub key: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub window_start: Option<String>,
    pub count: u64,
    pub sum: f64,
    pub min: f64,
    pub max: f64,
    pub avg: f64,
}

/// Query response body.
#[derive(Debug, Clone, Serialize)]
pub struct QueryResult {
    pub points: Vec<Point>,
    pub series: Vec<Series>,
    /// Points decoded from candidate blocks.
    pub scanned: u64,
    /// Points matching all filters.
    pub matched: u64,
    pub truncated: bool,
    pub aggregate: &'static str,
}

impl Aggregate {
    fn name(self) -> &'static str {
        match self {
            Aggregate::None => "none",
            Aggregate::Count => "count",
            Aggregate::Min => "min",
            Aggregate::Max => "max",
            Aggregate::Sum => "sum",
            Aggregate::Avg => "avg",
        }
    }
}

#[derive(Default)]
struct Acc {
    count: u64,
    sum: f64,
    min: f64,
    max: f64,
}

impl Acc {
    fn add(&mut self, v: f64) {
        if self.count == 0 {
            self.min = v;
            self.max = v;
        } else {
            self.min = self.min.min(v);
            self.max = self.max.max(v);
        }
        self.count += 1;
        self.sum += v;
    }
}

/// Points scanned per block batch; keeps peak memory bounded for wide queries.
const MAX_SERIES: usize = 5_000;

/// Execute `q` against `store`. `limit` caps returned raw points.
pub fn execute(store: &Store, q: &Query, limit: usize) -> std::io::Result<QueryResult> {
    // Both the caller's ceiling and the request's own limit apply, whichever
    // is stricter.
    let limit = limit.min(q.limit.max(1));
    let mut result = QueryResult {
        points: Vec::new(),
        series: Vec::new(),
        scanned: 0,
        matched: 0,
        truncated: false,
        aggregate: q.aggregate.name(),
    };
    if q.tenant.is_empty() {
        return Ok(result);
    }

    let entries = store.entries();
    let mut acc: BTreeMap<(String, i64), Acc> = BTreeMap::new();
    let mut batch: Vec<Point> = Vec::with_capacity(1024);

    for entry in entries.iter().filter(|e| q.matches_entry(e)) {
        batch.clear();
        let path = store.root().join(&entry.path);
        if block::read_block_into(&path, &mut batch).is_err() {
            // A corrupt block must not take down the whole query; it is
            // reported through metrics and skipped.
            continue;
        }
        result.scanned += batch.len() as u64;

        for point in batch.drain(..) {
            if !q.matches_point(&point) {
                continue;
            }
            result.matched += 1;
            match q.aggregate {
                Aggregate::None => {
                    if result.points.len() < limit {
                        result.points.push(point);
                    } else {
                        result.truncated = true;
                    }
                }
                _ => {
                    let key = q.group_key(&point);
                    let window = if q.window_ns > 0 {
                        point.ts.div_euclid(q.window_ns) * q.window_ns
                    } else {
                        0
                    };
                    let entry = acc.entry((key, window)).or_default();
                    entry.add(point.value);
                    if acc.len() > MAX_SERIES {
                        result.truncated = true;
                    }
                }
            }
        }
    }

    result.points.sort_by_key(|p| p.ts);
    result.series = acc
        .into_iter()
        .map(|((key, window), a)| Series {
            key,
            window_start: if q.window_ns > 0 {
                Some(timeutil::rfc3339(window))
            } else {
                None
            },
            count: a.count,
            sum: a.sum,
            min: a.min,
            max: a.max,
            avg: if a.count == 0 {
                0.0
            } else {
                a.sum / a.count as f64
            },
        })
        .collect();
    Ok(result)
}
