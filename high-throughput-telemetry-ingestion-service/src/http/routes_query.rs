//! `GET /v1/query`: parse filters, aggregate, and render the result.

use std::sync::Arc;

use super::routes::{Params, Reply};
use crate::query::{Aggregate, GroupBy, Query};
use crate::service::Service;
use crate::timeutil::{now_nanos, parse_duration, parse_time};

pub fn query(service: &Arc<Service>, raw_query: &str) -> Reply {
    let params = Params::parse(raw_query);

    let tenant = match params.first("tenant") {
        Some(t) if !t.is_empty() => t.to_string(),
        _ => return Reply::error(400, "tenant is required"),
    };

    let mut q = Query::new(tenant);
    if let Some(v) = non_empty(&params, "kind") {
        q.kind = Some(v.to_string());
    }
    if let Some(v) = non_empty(&params, "name") {
        q.name = Some(v.to_string());
    }
    if let Some(v) = non_empty(&params, "level") {
        q.level = Some(v.to_string());
    }
    if let Some(v) = non_empty(&params, "trace_id") {
        q.trace_id = Some(v.to_string());
    }
    for attr in params.all("attr") {
        match attr.split_once('=').or_else(|| attr.split_once(':')) {
            Some((k, v)) if !k.is_empty() => q.attrs.push((k.to_string(), v.to_string())),
            _ => return Reply::error(400, format!("attr must be key=value, got {attr:?}")),
        }
    }

    let now = now_nanos();
    let default_from = now - (service.config.query.default_minutes as i64) * 60_000_000_000;
    let to = match non_empty(&params, "to") {
        Some(raw) => match parse_time(raw) {
            Ok(v) => v,
            Err(err) => return Reply::error(400, format!("to: {err}")),
        },
        None => now,
    };
    let range = match non_empty(&params, "range") {
        Some(raw) => match parse_duration(raw) {
            Ok(d) if !d.is_zero() => Some(d),
            Ok(_) => return Reply::error(400, "range must be greater than zero"),
            Err(err) => return Reply::error(400, format!("range: {err}")),
        },
        None => None,
    };
    let from = match (range, non_empty(&params, "from")) {
        (Some(window), _) => to - window.as_nanos() as i64,
        (None, Some(raw)) => match parse_time(raw) {
            Ok(v) => v,
            Err(err) => return Reply::error(400, format!("from: {err}")),
        },
        (None, None) => default_from.min(to),
    };
    if from > to {
        return Reply::error(400, "from must be <= to");
    }
    let max_range = (service.config.query.max_range_hours as i64) * 3_600_000_000_000;
    if max_range > 0 && to - from > max_range {
        return Reply::error(
            400,
            format!(
                "time range exceeds {} hours",
                service.config.query.max_range_hours
            ),
        );
    }
    q.from_ns = Some(from);
    q.to_ns = Some(to);

    let limit = match params.u64("limit") {
        Ok(Some(v)) => v as usize,
        Ok(None) => 10_000,
        Err(err) => return Reply::error(400, err),
    };
    q.limit = limit.clamp(1, service.config.query.max_points);

    match Aggregate::parse(params.first("agg").unwrap_or("none")) {
        Ok(agg) => q.aggregate = agg,
        Err(err) => return Reply::error(400, err),
    }
    match GroupBy::parse(params.first("group_by").unwrap_or("none")) {
        Ok(group) => q.group_by = group,
        Err(err) => return Reply::error(400, err),
    }
    if let Some(raw) = non_empty(&params, "window") {
        match parse_duration(raw) {
            Ok(d) if !d.is_zero() => q.window_ns = d.as_nanos() as i64,
            Ok(_) => return Reply::error(400, "window must be greater than zero"),
            Err(err) => return Reply::error(400, format!("window: {err}")),
        }
    }

    match service.query(&q) {
        Ok(result) => Reply::json(200, &result),
        Err(err) => Reply::error(500, format!("query failed: {err}")),
    }
}

fn non_empty<'a>(params: &'a Params, key: &str) -> Option<&'a str> {
    params.first(key).filter(|v| !v.is_empty())
}
