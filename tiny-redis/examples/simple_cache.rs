//! Case 1 – the simplest possible cache: cache-aside with a TTL.
//!
//! Loading a user profile is expensive (we simulate a 150 ms database call). The
//! first request pays that price and stores the profile as JSON under
//! `user:<id>:profile` with a 2 second TTL. Until the TTL runs out every request
//! is served from tiny-redis in microseconds; the first request after it expires
//! is a miss again and refills the cache.
//!
//! Uses tiny-redis in **embedded** mode (the store lives in this process).
//!
//! Run:  cargo run --example simple_cache

mod common;

use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use common::cache::Cache;
use tiny_redis::command::{execute, Command};

#[derive(Debug, Serialize, Deserialize)]
struct UserProfile {
    id: u32,
    name: String,
    plan: String,
}

/// Pretend this is a database or HTTP call.
async fn load_profile_from_database(id: u32) -> UserProfile {
    tokio::time::sleep(Duration::from_millis(150)).await;
    UserProfile {
        id,
        name: format!("User {id}"),
        plan: if id.is_multiple_of(2) { "pro" } else { "free" }.to_string(),
    }
}

/// The cache-aside pattern: check the cache first, on a miss load and store.
async fn get_profile(cache: &Cache, id: u32) -> (UserProfile, &'static str) {
    let key = format!("user:{id}:profile");

    if let Some(json) = cache.get(&key).await {
        let profile = serde_json::from_str(&json).expect("cached values are valid JSON");
        return (profile, "cache");
    }

    let profile = load_profile_from_database(id).await;
    // Values are whitespace-split by the text protocol, so store compact JSON
    // (`serde_json::to_string` never emits spaces) and give it a TTL.
    let json = serde_json::to_string(&profile).unwrap();
    cache
        .set_with_ttl(&key, &json, Some(Duration::from_secs(2)))
        .await;
    (profile, "database")
}

#[tokio::main]
async fn main() {
    println!("=== Case 1: simple cache-aside ===\n");

    // The raw library API, for reference: commands are values and `execute`
    // answers with protocol strings.
    let cache = Cache::new();
    println!(
        "raw PING                 -> {:?}",
        execute(Command::Ping, &cache.store()).await
    );
    execute(
        Command::Set {
            key: "greeting".into(),
            value: "hello".into(),
            ttl: None,
        },
        &cache.store(),
    )
    .await;
    println!(
        "raw GET greeting         -> {:?}",
        execute(
            Command::Get {
                key: "greeting".into()
            },
            &cache.store()
        )
        .await
    );
    println!(
        "raw GET does-not-exist    -> {:?}",
        execute(
            Command::Get {
                key: "does-not-exist".into()
            },
            &cache.store()
        )
        .await
    );
    println!(
        "raw DEL greeting         -> {:?}",
        execute(
            Command::Del {
                key: "greeting".into()
            },
            &cache.store()
        )
        .await
    );
    println!();

    // The same thing through the typed wrapper, as an application would use it.
    for request in 1..=4 {
        let start = Instant::now();
        let (profile, source) = get_profile(&cache, 42).await;
        println!(
            "request {request}: {} ({}) served from {:<8} in {:>10.3?}",
            profile.name,
            profile.plan,
            source,
            start.elapsed()
        );

        if request == 3 {
            let key = "user:42:profile";
            println!("  TTL {key} before the pause: {:?}", cache.ttl(key).await);
            println!("  ... waiting 2.1 s for the TTL to elapse ...");
            tokio::time::sleep(Duration::from_millis(2_100)).await;
            println!(
                "  TTL {key} after the pause:  {:?}  (the next GET is a miss)",
                cache.ttl(key).await
            );
        }
    }

    println!();
    println!(
        "cache lookups: {} hits, {} misses",
        cache.hits(),
        cache.misses()
    );
    println!("keys left in store: {:?}", cache.keys());
}
