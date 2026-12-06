//! Configuration: JSON file plus environment overrides. Every section has a
//! `Default`, so a partial file is valid and a missing file means "runnable
//! defaults".

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::model;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// `host:port` to bind.
    pub listen: String,
    /// Root for the WAL and block store.
    pub data_dir: String,
    pub auth: AuthConfig,
    pub limits: LimitsConfig,
    pub rate_limit: RateLimitConfig,
    pub pipeline: PipelineConfig,
    pub wal: WalConfig,
    pub storage: StorageConfig,
    pub query: QueryConfig,
    pub log: LogConfig,
    pub http: HttpConfig,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct AuthConfig {
    /// API key -> tenant. Empty means the service is open and the tenant comes
    /// from the request body.
    pub api_keys: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct LimitsConfig {
    pub max_body_bytes: usize,
    pub max_points_per_request: usize,
    pub max_attr_keys: usize,
    pub max_attr_key_len: usize,
    pub max_attr_value_len: usize,
    pub max_name_len: usize,
    pub max_message_len: usize,
}

impl Default for LimitsConfig {
    fn default() -> Self {
        let d = model::Limits::default();
        LimitsConfig {
            max_body_bytes: 8 << 20,
            max_points_per_request: 50_000,
            max_attr_keys: d.max_attr_keys,
            max_attr_key_len: d.max_attr_key_len,
            max_attr_value_len: d.max_attr_value_len,
            max_name_len: d.max_name_len,
            max_message_len: d.max_message_len,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct RateLimitConfig {
    /// Per-tenant sustained event rate. Zero disables limiting.
    pub events_per_second: f64,
    /// Bucket depth; defaults to one second worth of events.
    pub burst: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct PipelineConfig {
    /// Bounded hand-off between HTTP workers and the WAL writer.
    pub queue_size: usize,
    /// Points accumulated before a block is written.
    pub max_batch_points: usize,
    /// Maximum time a partially filled batch waits before being written.
    pub flush_interval_ms: u64,
    /// How long an ingest request blocks waiting for queue space before it is
    /// rejected with 503. Zero means "fail fast".
    pub submit_timeout_ms: u64,
}

impl Default for PipelineConfig {
    fn default() -> Self {
        PipelineConfig {
            queue_size: 32_768,
            max_batch_points: 8_192,
            flush_interval_ms: 200,
            submit_timeout_ms: 50,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct WalConfig {
    pub enabled: bool,
    /// `none` | `interval` | `always`
    pub sync_mode: String,
    pub sync_interval_ms: u64,
    pub segment_bytes: u64,
    /// Optional cap on total WAL bytes; oldest fully-checkpointed segments are
    /// removed first.
    pub max_bytes: u64,
}

impl Default for WalConfig {
    fn default() -> Self {
        WalConfig {
            enabled: true,
            sync_mode: "interval".into(),
            sync_interval_ms: 50,
            segment_bytes: 64 << 20,
            max_bytes: 8 << 30,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct StorageConfig {
    pub compress: bool,
    pub max_points_per_block: usize,
    pub retention_hours: u64,
    /// fsync each finished block. Slower, but blocks survive machine loss
    /// without relying on the OS page cache.
    pub fsync: bool,
}

impl Default for StorageConfig {
    fn default() -> Self {
        StorageConfig {
            compress: true,
            max_points_per_block: 65_536,
            retention_hours: 72,
            fsync: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct QueryConfig {
    pub max_points: usize,
    pub max_range_hours: u64,
    pub default_minutes: u64,
}

impl Default for QueryConfig {
    fn default() -> Self {
        QueryConfig {
            max_points: 100_000,
            max_range_hours: 24 * 7,
            default_minutes: 15,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct LogConfig {
    /// `debug` | `info` | `warn` | `error`
    pub level: String,
}

impl Default for LogConfig {
    fn default() -> Self {
        LogConfig {
            level: "info".into(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct HttpConfig {
    /// Worker threads serving HTTP. Zero selects the host parallelism.
    pub threads: usize,
    pub read_timeout_ms: u64,
    pub write_timeout_ms: u64,
}

impl Default for HttpConfig {
    fn default() -> Self {
        HttpConfig {
            threads: 0,
            read_timeout_ms: 30_000,
            write_timeout_ms: 30_000,
        }
    }
}

impl Default for Config {
    fn default() -> Self {
        Config {
            listen: "127.0.0.1:8080".into(),
            data_dir: "./data".into(),
            auth: AuthConfig::default(),
            limits: LimitsConfig::default(),
            rate_limit: RateLimitConfig::default(),
            pipeline: PipelineConfig::default(),
            wal: WalConfig::default(),
            storage: StorageConfig::default(),
            query: QueryConfig::default(),
            log: LogConfig::default(),
            http: HttpConfig::default(),
        }
    }
}

impl Config {
    /// Load a JSON config, apply environment overrides and validate.
    pub fn load(path: Option<&Path>) -> Result<Config, String> {
        let mut cfg = Config::default();
        if let Some(path) = path {
            let raw = std::fs::read_to_string(path)
                .map_err(|e| format!("read config {}: {e}", path.display()))?;
            cfg = serde_json::from_str(&raw)
                .map_err(|e| format!("parse config {}: {e}", path.display()))?;
        }
        cfg.apply_env();
        cfg.validate()?;
        Ok(cfg)
    }

    fn apply_env(&mut self) {
        if let Ok(v) = std::env::var("TLM_LISTEN") {
            self.listen = v;
        }
        if let Ok(v) = std::env::var("TLM_DATA_DIR") {
            self.data_dir = v;
        }
        if let Ok(v) = std::env::var("TLM_LOG_LEVEL") {
            self.log.level = v;
        }
        if let Ok(v) = std::env::var("TLM_THREADS") {
            if let Ok(n) = v.parse() {
                self.http.threads = n;
            }
        }
        if let Ok(v) = std::env::var("TLM_WAL_ENABLED") {
            self.wal.enabled = v == "1" || v.eq_ignore_ascii_case("true");
        }
        if let Ok(v) = std::env::var("TLM_API_KEYS") {
            // Format: key1=tenant1,key2=tenant2 (empty string disables auth).
            let mut keys = BTreeMap::new();
            for pair in v.split(',').filter(|p| !p.trim().is_empty()) {
                if let Some((k, t)) = pair.trim().split_once('=') {
                    keys.insert(k.to_string(), t.to_string());
                }
            }
            self.auth.api_keys = keys;
        }
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.listen.is_empty() {
            return Err("listen must not be empty".into());
        }
        if self.pipeline.queue_size == 0 {
            return Err("pipeline.queue_size must be > 0".into());
        }
        if self.pipeline.max_batch_points == 0 || self.pipeline.max_batch_points > (1 << 20) {
            return Err("pipeline.max_batch_points must be in 1..=1048576".into());
        }
        if self.pipeline.flush_interval_ms == 0 {
            return Err("pipeline.flush_interval_ms must be > 0".into());
        }
        match self.wal.sync_mode.as_str() {
            "none" | "interval" | "always" => {}
            other => {
                return Err(format!(
                    "wal.sync_mode {other:?} must be none, interval or always"
                ))
            }
        }
        if self.wal.enabled && self.wal.sync_mode == "interval" && self.wal.sync_interval_ms == 0 {
            return Err("wal.sync_interval_ms must be > 0 for interval sync".into());
        }
        if self.wal.segment_bytes == 0 {
            return Err("wal.segment_bytes must be > 0".into());
        }
        if self.storage.max_points_per_block == 0 {
            return Err("storage.max_points_per_block must be > 0".into());
        }
        if self.limits.max_body_bytes == 0 {
            return Err("limits.max_body_bytes must be > 0".into());
        }
        if self.limits.max_points_per_request == 0 {
            return Err("limits.max_points_per_request must be > 0".into());
        }
        if self.query.max_points == 0 {
            return Err("query.max_points must be > 0".into());
        }
        match self.log.level.as_str() {
            "debug" | "info" | "warn" | "error" => {}
            other => {
                return Err(format!(
                    "log.level {other:?} must be debug, info, warn or error"
                ))
            }
        }
        Ok(())
    }

    pub fn flush_interval(&self) -> Duration {
        Duration::from_millis(self.pipeline.flush_interval_ms)
    }

    pub fn submit_timeout(&self) -> Duration {
        Duration::from_millis(self.pipeline.submit_timeout_ms)
    }

    pub fn wal_sync_interval(&self) -> Duration {
        Duration::from_millis(self.wal.sync_interval_ms.max(1))
    }

    pub fn wal_dir(&self) -> PathBuf {
        self.data_path("wal")
    }

    pub fn blocks_dir(&self) -> PathBuf {
        self.data_path("blocks")
    }

    pub fn checkpoint_path(&self) -> PathBuf {
        self.data_path("checkpoint.json")
    }

    fn data_path(&self, child: &str) -> PathBuf {
        Path::new(&self.data_dir).join(child)
    }

    pub fn retention(&self) -> Duration {
        Duration::from_secs(self.storage.retention_hours * 3600)
    }

    /// Translate config limits into model validation limits.
    pub fn model_limits(&self) -> model::Limits {
        model::Limits {
            max_attr_keys: self.limits.max_attr_keys,
            max_attr_key_len: self.limits.max_attr_key_len,
            max_attr_value_len: self.limits.max_attr_value_len,
            max_name_len: self.limits.max_name_len,
            max_message_len: self.limits.max_message_len,
            ..model::Limits::default()
        }
    }

    pub fn threads(&self) -> usize {
        if self.http.threads > 0 {
            self.http.threads
        } else {
            std::thread::available_parallelism()
                .map(|n| n.get())
                .unwrap_or(4)
        }
    }

    /// Tenant for an API key, when authentication is enabled.
    pub fn tenant_for_key(&self, key: &str) -> Option<&str> {
        self.auth.api_keys.get(key).map(|s| s.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_validate() {
        Config::default().validate().unwrap();
    }

    #[test]
    fn rejects_bad_sync_mode() {
        let mut cfg = Config::default();
        cfg.wal.sync_mode = "sometimes".into();
        assert!(cfg.validate().is_err());
    }

    #[test]
    fn parses_partial_json() {
        let cfg: Config = serde_json::from_str(r#"{"listen":"127.0.0.1:9999"}"#).unwrap();
        assert_eq!(cfg.listen, "127.0.0.1:9999");
        assert_eq!(cfg.pipeline.max_batch_points, 8_192);
    }

    #[test]
    fn model_limits_follow_config() {
        let mut cfg = Config::default();
        cfg.limits.max_attr_keys = 3;
        assert_eq!(cfg.model_limits().max_attr_keys, 3);
    }
}
