//! Shared helpers for the examples in this directory.
//!
//! This file is not an example itself: Cargo only picks up `examples/*.rs` and
//! `examples/*/main.rs`, so each example pulls in what it needs with `mod common;`.
//!
//! tiny-redis can be used in two ways, and the examples show both:
//!
//! * **embedded** – link the crate and run commands against an in-process store
//!   (`tiny_redis::storage::new_store()` + `tiny_redis::command::execute`). Used by
//!   `simple_cache`, `advanced_cache` and `persistent_cache`; see [`cache::Cache`].
//! * **server** – talk to a running `server` binary over TCP with the text protocol.
//!   Used by `streaming`, because its two "applications" are separate processes; see
//!   [`client::TinyRedisClient`] and [`server`].

#![allow(dead_code)]

pub mod cache;
pub mod client;
pub mod reply;
pub mod server;
pub mod time;
