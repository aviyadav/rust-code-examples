//! Per-tenant token-bucket rate limiting.
//!
//! A single tenant (or a runaway agent) must not be able to fill the shared
//! ingest queue. The bucket is cheap: one small struct per active tenant,
//! refilled lazily from the elapsed time so an idle tenant costs nothing.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Instant;

struct Bucket {
    tokens: f64,
    last: Instant,
}

/// Global token-bucket limiter keyed by tenant.
pub struct RateLimiter {
    rate_per_sec: f64,
    burst: f64,
    buckets: Mutex<HashMap<String, Bucket>>,
}

impl RateLimiter {
    /// `rate_per_sec <= 0` disables limiting (returns `None` from
    /// [`RateLimiter::new`]).
    pub fn new(rate_per_sec: f64, burst: usize) -> Option<RateLimiter> {
        if rate_per_sec <= 0.0 || !rate_per_sec.is_finite() {
            return None;
        }
        let burst = burst.max(1) as f64;
        Some(RateLimiter {
            rate_per_sec,
            burst,
            buckets: Mutex::new(HashMap::new()),
        })
    }

    pub fn rate_per_sec(&self) -> f64 {
        self.rate_per_sec
    }

    /// Try to take `cost` events for `tenant`.
    pub fn allow(&self, tenant: &str, cost: u64) -> bool {
        let now = Instant::now();
        let mut buckets = self.buckets.lock().unwrap_or_else(|e| e.into_inner());
        let bucket = buckets.entry(tenant.to_string()).or_insert(Bucket {
            tokens: self.burst,
            last: now,
        });
        let elapsed = now.saturating_duration_since(bucket.last).as_secs_f64();
        bucket.tokens = (bucket.tokens + elapsed * self.rate_per_sec).min(self.burst);
        bucket.last = now;
        let cost = cost as f64;
        if bucket.tokens >= cost {
            bucket.tokens -= cost;
            return true;
        }
        // Allow a single event larger than the burst so a legal huge batch is
        // eventually accepted instead of starving forever.
        if cost > self.burst && bucket.tokens >= self.burst {
            bucket.tokens = 0.0;
            return true;
        }
        false
    }

    /// Seconds a caller should wait before retrying, given the current deficit.
    pub fn retry_after_secs(&self, tenant: &str) -> u64 {
        let buckets = self.buckets.lock().unwrap_or_else(|e| e.into_inner());
        match buckets.get(tenant) {
            Some(b) if b.tokens < 1.0 => {
                let missing = 1.0 - b.tokens;
                ((missing / self.rate_per_sec).ceil() as u64).max(1)
            }
            _ => 1,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disabled_with_zero_rate() {
        assert!(RateLimiter::new(0.0, 10).is_none());
        assert!(RateLimiter::new(-1.0, 10).is_none());
    }

    #[test]
    fn burst_then_deny() {
        let limiter = RateLimiter::new(10.0, 5).unwrap();
        for _ in 0..5 {
            assert!(limiter.allow("acme", 1));
        }
        assert!(!limiter.allow("acme", 1));
        // Another tenant has its own bucket.
        assert!(limiter.allow("other", 1));
    }

    #[test]
    fn refills_over_time() {
        let limiter = RateLimiter::new(1_000.0, 2).unwrap();
        assert!(limiter.allow("t", 2));
        assert!(!limiter.allow("t", 1));
        std::thread::sleep(std::time::Duration::from_millis(20));
        assert!(limiter.allow("t", 1));
    }
}
