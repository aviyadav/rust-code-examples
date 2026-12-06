//! Case 3 – cached data that must survive a restart.
//!
//! tiny-redis writes a JSON snapshot of the whole store every 30 seconds
//! (`persistence::start_persistence`) and loads it on boot
//! (`persistence::load_from_disk`). That changes what a cache can be used for:
//! not only for speed, but also for *not repeating work* across deployments.
//!
//! The example runs a small pricing service through one full restart:
//!
//! * `fx:rates` – exchange rates from an external API. The call is slow and has a
//!   quota, so the result is cached for an hour. On restart the rates come back from
//!   the snapshot with their remaining TTL intact: no second API call.
//! * `cart:u42:*` – a shopping cart. Not a cache at all, really – just data that has
//!   to be there after a deploy. No TTL.
//! * `session:u42` – a login session with a TTL; the remaining TTL is preserved.
//! * `login-code:u42` – a one-time code that expired while the service was down. It
//!   is dropped on load and never comes back.
//!
//! The restart is simulated inside one process: a brand-new store is created and
//! populated *only* from the snapshot file, exactly like `cargo run --bin server`
//! does after a crash or deploy.
//!
//! Run:  cargo run --example persistent_cache

mod common;

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use common::cache::Cache;
use tiny_redis::persistence;

#[derive(Debug, PartialEq, Serialize, Deserialize)]
struct Rates {
    base: String,
    eur: f64,
    gbp: f64,
    jpy: f64,
}

/// A service that boots the way the real server does: a fresh store populated from
/// the snapshot, plus a background task that keeps snapshotting it.
struct PricingService {
    cache: Cache,
    external_api_calls: u32,
}

impl PricingService {
    /// Step 1 of a boot: new, empty store, then `load_from_disk`.
    async fn boot(snapshot_path: &str) -> Self {
        let cache = Cache::new();
        persistence::load_from_disk(snapshot_path, &cache.store()).await;
        Self {
            cache,
            external_api_calls: 0,
        }
    }

    /// Step 2 of a boot: `start_persistence`. Its first tick fires *immediately*
    /// (that is how `tokio::time::interval` behaves) and then every 30 s. The real
    /// server starts it right after the load, so the first snapshot of a fresh
    /// process simply mirrors what was just loaded.
    fn start_snapshotting(&self, snapshot_path: &str) {
        persistence::start_persistence(self.cache.store(), snapshot_path);
    }

    /// Cache-aside for the rates; on a restart after a snapshot the cache is
    /// already warm and the external API is not called at all.
    async fn rates(&mut self) -> Rates {
        const KEY: &str = "fx:rates";

        if let Some(json) = self.cache.get(KEY).await {
            let rates: Rates = serde_json::from_str(&json).expect("cached JSON");
            println!(
                "      fx:rates      cache hit, valid for another {:?}  (external API calls so far: {})",
                self.cache.ttl(KEY).await,
                self.external_api_calls
            );
            return rates;
        }

        println!("      fx:rates      cache miss -> calling the external rates API (300 ms, costs one quota unit)");
        self.external_api_calls += 1;
        tokio::time::sleep(Duration::from_millis(300)).await;

        let rates = Rates {
            base: "USD".into(),
            eur: 0.92,
            gbp: 0.79,
            jpy: 157.3,
        };
        let json = serde_json::to_string(&rates).unwrap();
        self.cache
            .set_with_ttl(KEY, &json, Some(Duration::from_secs(3_600)))
            .await;
        rates
    }
}

fn indent(text: &str) -> String {
    text.lines()
        .map(|line| format!("      {line}"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Number of entries in a snapshot file.
fn snapshot_keys(path: &Path) -> usize {
    let text = std::fs::read_to_string(path).expect("snapshot is readable");
    let json: serde_json::Value = serde_json::from_str(&text).expect("snapshot is JSON");
    json["entries"].as_object().map_or(0, serde_json::Map::len)
}

/// Waits until the snapshot on disk satisfies `ready` (a few milliseconds after
/// `start_snapshotting`, or 30 s later, depending on when the next tick is due).
async fn wait_for_snapshot(path: &Path, ready: impl Fn(&str) -> bool) {
    for _ in 0..400 {
        if let Ok(text) = std::fs::read_to_string(path) {
            if ready(&text) {
                return;
            }
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("snapshot at {} was not written in time", path.display());
}

#[tokio::main]
async fn main() {
    println!("=== Case 3: a cache whose contents must survive a restart ===");
    println!();

    // A scratch location, so repeated runs start from a clean slate and the
    // repository's own tiny_redis.snapshot is never touched.
    let dir: PathBuf = std::env::temp_dir().join("tiny-redis-examples");
    std::fs::create_dir_all(&dir).expect("temp dir");
    let snapshot = dir.join("persistence_demo.snapshot");
    let _ = std::fs::remove_file(&snapshot);
    let snapshot = snapshot.to_string_lossy().into_owned();

    println!("-- first boot (no snapshot yet)");
    let mut service = PricingService::boot(&snapshot).await;
    let rates = service.rates().await;
    println!("      fx:rates      {rates:?}");

    service.cache.set("cart:u42:SKU-1001", "2").await;
    service.cache.set("cart:u42:SKU-1002", "1").await;
    service
        .cache
        .set_with_ttl("session:u42", "token-7f3a", Some(Duration::from_secs(60)))
        .await;
    service
        .cache
        .set_with_ttl("login-code:u42", "731205", Some(Duration::from_secs(1)))
        .await;
    println!("      wrote cart:u42:SKU-1001, cart:u42:SKU-1002 (no TTL), session:u42 (TTL 60 s), login-code:u42 (TTL 1 s)");

    // Started after the writes on purpose: the loop's first tick is immediate, so
    // this is the snapshot a real server would have taken at its next 30 s tick.
    service.start_snapshotting(&snapshot);
    println!("      waiting for the background snapshot ...");
    wait_for_snapshot(Path::new(&snapshot), |text| {
        text.contains("cart:u42:SKU-1002")
    })
    .await;
    println!(
        "      {} keys on disk:\n{}",
        snapshot_keys(Path::new(&snapshot)),
        indent(&std::fs::read_to_string(&snapshot).unwrap())
    );

    println!();
    println!(
        "-- downtime: 1.5 s pass before the process comes back (the login code expires meanwhile)"
    );
    tokio::time::sleep(Duration::from_millis(1_500)).await;

    println!();
    println!("-- restart: a new store, populated only from the snapshot");
    let mut service = PricingService::boot(&snapshot).await;
    service.start_snapshotting(&snapshot);

    let rates_after = service.rates().await;
    println!(
        "      fx:rates      rates identical to before the restart: {}",
        rates_after == rates
    );
    println!(
        "      external API calls made by the restarted service: {}",
        service.external_api_calls
    );

    println!(
        "      cart:u42:SKU-1001 = {:?}, cart:u42:SKU-1002 = {:?}",
        service.cache.get("cart:u42:SKU-1001").await,
        service.cache.get("cart:u42:SKU-1002").await
    );
    println!(
        "      session:u42     = {:?}, {:?}",
        service.cache.get("session:u42").await,
        service.cache.ttl("session:u42").await
    );
    println!(
        "      login-code:u42  = {:?}  (expired while down, skipped on load)",
        service.cache.get("login-code:u42").await
    );
    println!("      keys in store: {}", service.cache.len().await);

    println!();
    println!("      the restarted service's first snapshot reflects what it loaded:");
    wait_for_snapshot(Path::new(&snapshot), |text| !text.contains("login-code")).await;
    println!(
        "      {} keys on disk now:\n{}",
        snapshot_keys(Path::new(&snapshot)),
        indent(&std::fs::read_to_string(&snapshot).unwrap())
    );

    println!();
    println!("snapshot kept at: {snapshot}");
}
