use reqwest::Client;
use std::time::Duration;

/// Builds the shared HTTP client once at startup. `reqwest::Client` maintains
/// an internal connection pool and is cheap to clone, so it should be reused
/// across requests rather than constructed per request.
pub fn create_client() -> Result<Client, reqwest::Error> {
    Client::builder()
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(10))
        .pool_idle_timeout(Duration::from_secs(90))
        .pool_max_idle_per_host(10)
        .user_agent(concat!(env!("CARGO_PKG_NAME"), "/", env!("CARGO_PKG_VERSION")))
        .build()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_reusable_client() {
        let client = create_client().expect("client should build");
        assert!(client.get("https://example.com").build().is_ok());
    }
}
