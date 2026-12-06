//! Shared helpers for the examples. Not published.

#![allow(dead_code)]

use telemetryd::cli::Args;

/// Resolve the service URL from `--url`, `TLM_URL`, or the default.
pub fn base_url(args: &Args) -> String {
    args.string("url")
        .or_else(|| std::env::var("TLM_URL").ok())
        .unwrap_or_else(|| "http://127.0.0.1:8080".to_string())
}

pub fn tenant(args: &Args) -> String {
    args.get("tenant").unwrap_or("acme").to_string()
}

pub fn api_key(args: &Args) -> Option<String> {
    args.string("api-key")
}

pub fn banner(title: &str, url: &str) {
    println!("\n=== {title} ===");
    println!("service: {url}");
}

/// Print a fatal error with the hint that the examples need a running service.
pub fn fatal(message: &str) -> ! {
    eprintln!("\nerror: {message}");
    eprintln!("Is telemetryd running?  cargo run --release -- --listen 127.0.0.1:8080");
    std::process::exit(1)
}

pub fn section(title: &str) {
    println!("\n-- {title} --");
}
