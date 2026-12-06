//! Typed cache-aside helper around the **in-process** store.
//!
//! `tiny_redis::command::execute` speaks raw protocol strings (`+OK\n`, `$-1\n`, ...).
//! An application would wrap that once, which is what this is. `Cache` additionally
//! counts hits and misses so the examples can report a hit ratio.
//!
//! Used only in embedded mode. To talk to a running server instead, build the same
//! kind of wrapper on top of `client::TinyRedisClient` – the call sites are identical.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use tiny_redis::command::{execute, Command};
use tiny_redis::storage::{new_store, Store};

use super::reply::{parse_reply, Reply, Ttl};

/// Where a value returned by a cache-aside lookup came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Source {
    Cache,
    /// A concurrent request fetched the value while this one waited for it
    /// (see the stampede protection in `advanced_cache`).
    CacheAfterWaiting,
    Database,
}

#[derive(Debug)]
pub struct Cache {
    store: Store,
    hits: AtomicU64,
    misses: AtomicU64,
}

impl Default for Cache {
    fn default() -> Self {
        Self::new()
    }
}

impl Cache {
    pub fn new() -> Self {
        Self::with_store(new_store())
    }

    /// Wraps an existing store – the same store the server, expiry and persistence
    /// tasks share.
    pub fn with_store(store: Store) -> Self {
        Self {
            store,
            hits: AtomicU64::new(0),
            misses: AtomicU64::new(0),
        }
    }

    pub fn store(&self) -> Store {
        Arc::clone(&self.store)
    }

    /// `GET key`. Expired keys come back as `None` (and are removed lazily).
    pub async fn get(&self, key: &str) -> Option<String> {
        let raw = execute(
            Command::Get {
                key: key.to_string(),
            },
            &self.store,
        )
        .await;
        match parse_reply(&raw).expect("in-process execute always returns a valid reply") {
            Reply::Simple(value) => {
                self.hits.fetch_add(1, Ordering::Relaxed);
                Some(value)
            }
            Reply::Nil => {
                self.misses.fetch_add(1, Ordering::Relaxed);
                None
            }
            other => panic!("unexpected reply to GET {key:?}: {other:?}"),
        }
    }

    /// `SET key value`
    pub async fn set(&self, key: &str, value: &str) {
        self.set_with_ttl(key, value, None).await;
    }

    /// `SET key value EX <secs>` – the protocol takes whole seconds, so sub-second
    /// durations round up to 1 s rather than expiring immediately.
    pub async fn set_with_ttl(&self, key: &str, value: &str, ttl: Option<Duration>) {
        let reply = execute(
            Command::Set {
                key: key.to_string(),
                value: value.to_string(),
                ttl,
            },
            &self.store,
        )
        .await;
        assert_eq!(parse_reply(&reply).unwrap(), Reply::Simple("OK".into()));
    }

    /// `DEL key` – returns whether the key existed.
    pub async fn del(&self, key: &str) -> bool {
        self.integer(Command::Del {
            key: key.to_string(),
        })
        .await
            == 1
    }

    /// `EXISTS key`
    pub async fn exists(&self, key: &str) -> bool {
        self.integer(Command::Exists {
            key: key.to_string(),
        })
        .await
            == 1
    }

    /// `EXPIRE key <secs>` – returns whether the key existed.
    pub async fn expire(&self, key: &str, ttl: Duration) -> bool {
        let seconds = ttl.as_secs().max(1);
        self.integer(Command::Expire {
            key: key.to_string(),
            seconds,
        })
        .await
            == 1
    }

    /// `TTL key`
    pub async fn ttl(&self, key: &str) -> Ttl {
        Ttl::from_reply(
            self.raw(Command::Ttl {
                key: key.to_string(),
            })
            .await,
        )
        .expect("valid TTL reply")
    }

    /// `DBSIZE`
    pub async fn len(&self) -> usize {
        self.integer(Command::DbSize).await as usize
    }

    /// Every key currently in the store, sorted. The text protocol has no `KEYS`
    /// command, so this peeks at the store directly – only possible in embedded mode.
    pub fn keys(&self) -> Vec<String> {
        let mut keys: Vec<String> = self.store.lock().unwrap().keys().cloned().collect();
        keys.sort();
        keys
    }

    pub fn hits(&self) -> u64 {
        self.hits.load(Ordering::Relaxed)
    }

    pub fn misses(&self) -> u64 {
        self.misses.load(Ordering::Relaxed)
    }

    /// Hits / (hits + misses) over the lifetime of this `Cache`, or 0.0 with no lookups.
    pub fn hit_ratio(&self) -> f64 {
        let total = self.hits() + self.misses();
        if total == 0 {
            0.0
        } else {
            self.hits() as f64 / total as f64
        }
    }

    async fn raw(&self, cmd: Command) -> Reply {
        let reply = execute(cmd, &self.store).await;
        parse_reply(&reply).expect("in-process execute always returns a valid reply")
    }

    async fn integer(&self, cmd: Command) -> i64 {
        match self.raw(cmd).await {
            Reply::Integer(n) => n,
            other => panic!("expected an integer reply, got {other:?}"),
        }
    }
}
