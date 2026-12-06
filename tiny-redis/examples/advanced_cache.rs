//! Case 2 – a cache layer realistic enough to show the patterns that matter once
//! caching stops being trivial. The scenario is a shop's product page.
//!
//! 1. **Per-fragment TTLs.** Rendering needs three things with very different change
//!    rates, so each gets its own key and TTL instead of caching the page as a blob:
//!
//!    ```text
//!    product:<sku>:details   name and description     – changes rarely      -> TTL 1 h
//!    product:<sku>:price     price in cents           – changes a few times a day -> TTL 30 s
//!    product:<sku>:stock     units in the warehouse   – changes constantly   -> TTL 5 s
//!    page:product:<sku>      the rendered page         – derived from the three above
//!    ```
//!
//! 2. **Invalidation of derived data.** When the price changes, the price fragment
//!    *and* the page built from it are deleted (`DEL`); the other fragments stay.
//! 3. **Negative caching.** An unknown product costs a database round trip too, so
//!    the "not found" page is cached briefly.
//! 4. **Stampede protection.** Fifty concurrent requests for a cold key trigger
//!    exactly one database fetch; the rest wait for it and reuse the result.
//! 5. **TTL promotion.** `EXPIRE` gives a key that turns hot a longer TTL than it
//!    was created with, so a burst of traffic stops reaching the database.
//! 6. **Metrics.** Hit ratio and database call count.
//!
//! Uses tiny-redis in **embedded** mode. Values are compact JSON so they would also
//! survive a trip through the whitespace-split text protocol.
//!
//! Run:  cargo run --example advanced_cache

mod common;

use std::collections::HashMap;
use std::future::Future;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{de::DeserializeOwned, Deserialize, Serialize};
use tokio::sync::Mutex as AsyncMutex;

use common::cache::{Cache, Source};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Details {
    name: String,
    description: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Price {
    cents: u64,
    currency: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Stock {
    units: u32,
}

/// What the page cache stores.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Page {
    title: String,
    price: String,
    availability: String,
}

impl std::fmt::Display for Page {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} | {} | {}", self.title, self.price, self.availability)
    }
}

// ---------------------------------------------------------------------------
// The "database": slow on purpose, and it counts every call.
// ---------------------------------------------------------------------------

struct Database {
    calls: AtomicU64,
    prices: Mutex<HashMap<&'static str, u64>>,
}

impl Database {
    fn new() -> Self {
        let prices = HashMap::from([("SKU-1001", 1_999), ("SKU-1002", 4_499), ("SKU-1003", 999)]);
        Self {
            calls: AtomicU64::new(0),
            prices: Mutex::new(prices),
        }
    }

    fn calls(&self) -> u64 {
        self.calls.load(Ordering::Relaxed)
    }

    /// A database round trip.
    async fn round_trip(&self) {
        self.calls.fetch_add(1, Ordering::Relaxed);
        tokio::time::sleep(Duration::from_millis(120)).await;
    }

    async fn details(&self, sku: &str) -> Option<Details> {
        self.round_trip().await;
        let known = ["SKU-1001", "SKU-1002", "SKU-1003"].contains(&sku);
        known.then(|| Details {
            name: format!("Product {sku}"),
            description: "A very good product.".into(),
        })
    }

    async fn price(&self, sku: &str) -> Option<Price> {
        self.round_trip().await;
        let prices = self.prices.lock().unwrap();
        prices.get(sku).map(|cents| Price {
            cents: *cents,
            currency: "EUR".into(),
        })
    }

    async fn stock(&self, sku: &str) -> Option<Stock> {
        self.round_trip().await;
        let units = match sku {
            "SKU-1001" => 14,
            "SKU-1002" => 0,
            "SKU-1003" => 3,
            _ => return None,
        };
        Some(Stock { units })
    }

    fn update_price(&self, sku: &'static str, cents: u64) {
        self.calls.fetch_add(1, Ordering::Relaxed);
        self.prices.lock().unwrap().insert(sku, cents);
    }
}

// ---------------------------------------------------------------------------
// The service: cache-aside lookups with stampede protection.
// ---------------------------------------------------------------------------

struct ProductService {
    db: Arc<Database>,
    cache: Arc<Cache>,
    /// One async lock per cache key; requests for the same cold key queue up here
    /// so only the first of them hits the database.
    gates: AsyncMutex<HashMap<String, Arc<AsyncMutex<()>>>>,
}

impl ProductService {
    fn new() -> Self {
        Self {
            db: Arc::new(Database::new()),
            cache: Arc::new(Cache::new()),
            gates: AsyncMutex::new(HashMap::new()),
        }
    }

    /// Cache-aside for one fragment.
    ///
    /// `load` is a lazy future (`self.db.price(sku)`), so it only runs – and only
    /// counts – when it is actually awaited after a cache miss.
    async fn fragment<T>(
        &self,
        key: String,
        ttl: Duration,
        load: impl Future<Output = T>,
    ) -> (T, Source)
    where
        T: Serialize + DeserializeOwned,
    {
        if let Some(json) = self.cache.get(&key).await {
            return (
                serde_json::from_str(&json).expect("cached JSON"),
                Source::Cache,
            );
        }

        let gate = self.gate(&key).await;
        let _guard = gate.lock().await;

        // Someone else may have filled the cache while this request waited.
        if let Some(json) = self.cache.get(&key).await {
            return (
                serde_json::from_str(&json).expect("cached JSON"),
                Source::CacheAfterWaiting,
            );
        }

        let value = load.await;
        let json = serde_json::to_string(&value).expect("serializable");
        self.cache.set_with_ttl(&key, &json, Some(ttl)).await;
        (value, Source::Database)
    }

    async fn gate(&self, key: &str) -> Arc<AsyncMutex<()>> {
        let mut gates = self.gates.lock().await;
        Arc::clone(
            gates
                .entry(key.to_string())
                .or_insert_with(|| Arc::new(AsyncMutex::new(()))),
        )
    }

    async fn details(&self, sku: &str) -> (Option<Details>, Source) {
        self.fragment(
            format!("product:{sku}:details"),
            Duration::from_secs(3_600),
            self.db.details(sku),
        )
        .await
    }

    async fn price(&self, sku: &str) -> (Option<Price>, Source) {
        self.fragment(
            format!("product:{sku}:price"),
            Duration::from_secs(30),
            self.db.price(sku),
        )
        .await
    }

    async fn stock(&self, sku: &str) -> (Option<Stock>, Source) {
        self.fragment(
            format!("product:{sku}:stock"),
            Duration::from_secs(5),
            self.db.stock(sku),
        )
        .await
    }

    /// Render the page from the three fragments and cache the result. The page is
    /// *derived* data: it is cached too, but invalidated whenever an input changes.
    async fn render_page(&self, sku: &str) -> (Page, Source) {
        let page_key = format!("page:product:{sku}");
        if let Some(json) = self.cache.get(&page_key).await {
            return (
                serde_json::from_str(&json).expect("cached JSON"),
                Source::Cache,
            );
        }

        let (details, details_from) = self.details(sku).await;
        let Some(details) = details else {
            // Negative caching: remember the miss so the next request for this
            // sku does not cost a database round trip either.
            let page = Page {
                title: format!("404 – {sku} not found"),
                price: "-".into(),
                availability: "-".into(),
            };
            let json = serde_json::to_string(&page).unwrap();
            self.cache
                .set_with_ttl(&page_key, &json, Some(Duration::from_secs(15)))
                .await;
            println!("      details <- {details_from:?}");
            return (page, Source::Database);
        };

        let (price, price_from) = self.price(sku).await;
        let (stock, stock_from) = self.stock(sku).await;
        println!(
            "      details <- {details_from:?}, price <- {price_from:?}, stock <- {stock_from:?}"
        );

        let price = price.expect("a known product has a price");
        let stock = stock.expect("a known product has a stock record");
        let page = Page {
            title: details.name,
            price: format!("{:.2} {}", price.cents as f64 / 100.0, price.currency),
            availability: if stock.units == 0 {
                "sold out".into()
            } else {
                format!("{} in stock", stock.units)
            },
        };
        let json = serde_json::to_string(&page).unwrap();
        self.cache
            .set_with_ttl(&page_key, &json, Some(Duration::from_secs(10)))
            .await;
        (page, Source::Database)
    }

    /// A write to the database must also drop every cached value derived from it.
    async fn change_price(&self, sku: &'static str, cents: u64) {
        self.db.update_price(sku, cents);
        let price_dropped = self.cache.del(&format!("product:{sku}:price")).await;
        let page_dropped = self.cache.del(&format!("page:product:{sku}")).await;
        println!(
            "      database updated; invalidated product:{sku}:price ({price_dropped}) and page:product:{sku} ({page_dropped})"
        );
    }
}

// ---------------------------------------------------------------------------

fn section(n: u8, title: &str) {
    println!();
    println!("-- {n}. {title}");
}

#[tokio::main]
async fn main() {
    println!(
        "=== Case 2: per-fragment TTLs, invalidation, negative caching, stampede protection ==="
    );

    let service = Arc::new(ProductService::new());

    section(1, "one cold render, then a warm one");
    for label in ["render SKU-1001 (cold)", "render SKU-1001 (warm)"] {
        let start = Instant::now();
        let (page, source) = service.render_page("SKU-1001").await;
        println!(
            "      {label:<26} {:<9} {:>9.3?}  {}",
            format!("{source:?}"),
            start.elapsed(),
            page
        );
    }
    println!(
        "      TTLs now: details {:?}, price {:?}, stock {:?}, page {:?}",
        service.cache.ttl("product:SKU-1001:details").await,
        service.cache.ttl("product:SKU-1001:price").await,
        service.cache.ttl("product:SKU-1001:stock").await,
        service.cache.ttl("page:product:SKU-1001").await,
    );

    section(
        2,
        "the price changes: drop the price fragment and the page built from it",
    );
    service.change_price("SKU-1001", 1_799).await;
    let start = Instant::now();
    let (page, source) = service.render_page("SKU-1001").await;
    println!(
        "      {:<26} {:<9} {:>9.3?}  {}",
        "render SKU-1001 (rebuilt)",
        format!("{source:?}"),
        start.elapsed(),
        page
    );
    println!("      (details and stock were still cached; only the price was re-read)");

    section(3, "negative caching: an unknown product");
    let before = service.db.calls();
    let start = Instant::now();
    let (page, source) = service.render_page("SKU-4040").await;
    println!(
        "      {:<26} {:<9} {:>9.3?}  {}  [{} database calls]",
        "render SKU-4040 (cold)",
        format!("{source:?}"),
        start.elapsed(),
        page,
        service.db.calls() - before
    );
    let before = service.db.calls();
    let start = Instant::now();
    let (page, source) = service.render_page("SKU-4040").await;
    println!(
        "      {:<26} {:<9} {:>9.3?}  {}  [{} database calls]",
        "render SKU-4040 (again)",
        format!("{source:?}"),
        start.elapsed(),
        page,
        service.db.calls() - before
    );

    section(
        4,
        "stampede protection: 50 concurrent requests for one cold key",
    );
    service.cache.del("product:SKU-1002:price").await;
    let db_before = service.db.calls();
    let hits_before = service.cache.hits();
    let misses_before = service.cache.misses();

    let mut requests = Vec::new();
    for _ in 0..50 {
        let service = Arc::clone(&service);
        requests.push(tokio::spawn(async move { service.price("SKU-1002").await }));
    }
    let mut tally: HashMap<Source, usize> = HashMap::new();
    let mut first_price = None;
    let mut all_same = true;
    for request in requests {
        let (price, source) = request.await.expect("request task must not panic");
        *tally.entry(source).or_default() += 1;
        match &first_price {
            None => first_price = Some(price),
            Some(first) if *first != price => all_same = false,
            Some(_) => {}
        }
    }
    let count = |source| tally.get(&source).copied().unwrap_or(0);
    println!(
        "      database calls during the burst: {}  (all 50 received the same price: {})",
        service.db.calls() - db_before,
        all_same
    );
    println!(
        "      per-request source: {} from the database, {} reused after waiting, {} from the cache",
        count(Source::Database),
        count(Source::CacheAfterWaiting),
        count(Source::Cache)
    );
    println!(
        "      cache counters: {} new misses (50 first checks + the fetcher's own double-check), \
         {} new hits (the 49 waiters' double-checks)",
        service.cache.misses() - misses_before,
        service.cache.hits() - hits_before
    );

    section(
        5,
        "TTL promotion: a key that turns hot can be given a longer TTL with EXPIRE",
    );
    let key = "product:SKU-1001:stock";
    println!("      TTL {key}: {:?}", service.cache.ttl(key).await);
    service.cache.expire(key, Duration::from_secs(30)).await;
    println!(
        "      TTL {key} after EXPIRE 30: {:?}",
        service.cache.ttl(key).await
    );
    println!("      (the stock fragment was promoted from 5 s to 30 s, so a burst of traffic");
    println!("      for SKU-1001 stops reaching the database on every poll)");

    section(6, "metrics");
    println!(
        "      cache hit ratio: {:.0}%  ({} hits / {} misses)",
        service.cache.hit_ratio() * 100.0,
        service.cache.hits(),
        service.cache.misses()
    );
    println!("      database calls in total: {}", service.db.calls());
    println!(
        "      keys in store ({}): {:?}",
        service.cache.len().await,
        service.cache.keys()
    );
    println!(
        "      TTL of the cached 404 page: {:?}",
        service.cache.ttl("page:product:SKU-4040").await
    );
}
