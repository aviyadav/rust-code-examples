//! Generate random log records as JSON and write them into a `logs/` folder.
//! Rust port of `generate_logs.py`, plus a real FATAL level.
//!
//! Modes
//! -----
//! multi   (default) one .json file per log record  -> N files
//! jsonl             one file, one JSON object per line
//! single            one file containing a JSON array
//!
//! Examples
//! --------
//! cargo run --release -- 100
//! cargo run --release -- 5000 --mode jsonl --seed 42
//! cargo run --release -- 250 -o logs --mode single --indent 2 --hours 6

use std::collections::HashMap;
use std::error::Error;
use std::fs;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};

use chrono::{DateTime, TimeDelta, Utc};
use clap::{Parser, ValueEnum};
use rand::distributions::WeightedIndex;
use rand::prelude::*;
use serde::Serialize;

type Result<T> = std::result::Result<T, Box<dyn Error>>;

// --------------------------------------------------------------------------- //
// Vocabulary used to fake realistic log data
// --------------------------------------------------------------------------- //

const LEVELS: [&str; 6] = ["DEBUG", "INFO", "WARNING", "ERROR", "CRITICAL", "FATAL"];
/// FATAL is new: 1 %, taken from ERROR (12 -> 11) so the weights still sum to 100.
const LEVEL_WEIGHTS: [u32; 6] = [12, 55, 18, 11, 3, 1];

const SERVICES: [&str; 7] = [
    "auth-service",
    "api-gateway",
    "orders-service",
    "payments-service",
    "inventory-service",
    "notification-service",
    "search-service",
];
const MODULES: [&str; 6] = ["handlers", "repository", "client", "worker", "middleware", "cache"];
const HOSTS: [&str; 5] = ["app-node-01", "app-node-02", "app-node-03", "app-node-04", "app-node-05"];

const ENDPOINTS: [(&str, &str); 8] = [
    ("GET", "/api/v1/users"),
    ("GET", "/api/v1/orders/{id}"),
    ("POST", "/api/v1/orders"),
    ("POST", "/api/v1/auth/login"),
    ("GET", "/api/v1/products"),
    ("PUT", "/api/v1/users/{id}"),
    ("DELETE", "/api/v1/cart/{id}"),
    ("GET", "/health"),
];

const ENVS: [&str; 3] = ["prod", "staging", "dev"];
const ENV_WEIGHTS: [u32; 3] = [80, 15, 5];

const CACHE_KINDS: [&str; 3] = ["user", "product", "session"];
const CURRENCIES: [&str; 4] = ["USD", "EUR", "GBP", "PLN"];
const PORTS: [u16; 4] = [8080, 8000, 3000, 5000];
const JOBS: [&str; 4] = ["cleanup-sessions", "reindex-products", "send-digest", "sync-inventory"];
const TABLES: [&str; 4] = ["orders", "users", "payments", "inventory"];

const EXCEPTIONS: [&str; 6] = [
    "ConnectionResetError: peer closed connection",
    "TimeoutError: upstream did not respond within 3000 ms",
    "OperationalError: too many database connections",
    "ValueError: invalid literal for int()",
    "PermissionError: token lacks scope 'orders:write'",
    "ConnectionError: redis connection refused",
];

fn statuses_for(level: &str) -> &'static [u16] {
    match level {
        "DEBUG" => &[200, 200, 204],
        "INFO" => &[200, 200, 201, 204],
        "WARNING" => &[200, 301, 404, 429],
        "ERROR" => &[400, 401, 403, 404, 500, 502],
        "CRITICAL" => &[500, 503],
        "FATAL" => &[500, 503], // new
        _ => &[200],
    }
}

fn messages_for(level: &str) -> &'static [&'static str] {
    match level {
        "DEBUG" => &[
            "Cache lookup for key '{cache_key}' -> {cache_hit}",
            "Entering handler {method} {path}",
            "DB query finished in {duration_ms} ms (rows={rows})",
            "Request payload size {bytes} bytes",
        ],
        "INFO" => &[
            "User {user_id} logged in from {ip}",
            "{method} {path} completed with {status} in {duration_ms} ms",
            "Order {order_id} created for user {user_id}",
            "Payment of {amount} {currency} captured for order {order_id}",
            "Service {service} listening on port {port}",
            "Scheduled job '{job}' finished in {duration_ms} ms",
        ],
        "WARNING" => &[
            "Slow request: {method} {path} took {duration_ms} ms (threshold 500 ms)",
            "Rate limit approaching for client {ip} ({requests}/1000)",
            "Retrying upstream call to {service} (attempt {attempt}/3)",
            "Deprecated endpoint {path} called by user {user_id}",
            "Connection pool at {pool_pct}% capacity",
        ],
        "ERROR" => &[
            "Failed to process order {order_id}: {exception}",
            "{method} {path} returned {status} for user {user_id}",
            "Upstream {service} unreachable: {exception}",
            "Database write failed after {attempt} attempts: {exception}",
        ],
        "CRITICAL" => &[
            "Service {service} unavailable: {exception}",
            "Out of memory: worker {pid} killed by kernel",
            "Data integrity check failed for table '{table}'",
            "Circuit breaker OPEN for {service}; failing fast",
        ],
        // new category: the two templates from the Python dict + two extras
        "FATAL" => &[
            "System crash: {exception}",
            "Kernel panic on worker {pid}",
            "Unrecoverable state in {service}: {exception}",
            "Fatal data corruption detected in table '{table}'",
        ],
        _ => &["{method} {path}"],
    }
}

// --------------------------------------------------------------------------- //
// Record types (declaration order == JSON key order, like the Python dict)
// --------------------------------------------------------------------------- //

#[derive(Debug, Serialize)]
struct RequestInfo {
    method: &'static str,
    path: String,
    status: u16,
    duration_ms: f64,
    client_ip: String,
}

#[derive(Debug, Serialize)]
struct ProcessInfo {
    pid: u32,
    thread: String,
}

#[derive(Debug, Serialize)]
struct ErrorInfo {
    #[serde(rename = "type")]
    kind: String,
    message: String,
    stack_trace: Vec<String>,
}

#[derive(Debug, Serialize)]
struct LogRecord {
    timestamp: String,
    level: &'static str,
    service: &'static str,
    env: &'static str,
    host: &'static str,
    logger: String,
    message: String,
    trace_id: String,
    span_id: String,
    user_id: String,
    request: RequestInfo,
    process: ProcessInfo,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<ErrorInfo>,
}

// --------------------------------------------------------------------------- //
// Small random / formatting helpers
// --------------------------------------------------------------------------- //

fn pick<'a, T>(rng: &mut impl Rng, items: &'a [T]) -> &'a T {
    items.choose(rng).expect("choice from a non-empty slice")
}

fn round1(x: f64) -> f64 {
    (x * 10.0).round() / 10.0
}

/// Log-normal latency (Box–Muller), equivalent to Python's `lognormvariate`.
fn lognormal(rng: &mut impl Rng, mu: f64, sigma: f64) -> f64 {
    let u1: f64 = rng.gen_range(f64::EPSILON..1.0);
    let u2: f64 = rng.gen_range(0.0..1.0);
    let z = (-2.0 * u1.ln()).sqrt() * (std::f64::consts::TAU * u2).cos();
    (mu + sigma * z).exp()
}

fn random_ip(rng: &mut impl Rng) -> String {
    if rng.r#gen::<f64>() < 0.3 {
        // internal traffic
        format!("10.0.{}.{}", rng.gen_range(0..=255), rng.gen_range(1..=254))
    } else {
        format!(
            "{}.{}.{}.{}",
            rng.gen_range(11..=223),
            rng.gen_range(0..=255),
            rng.gen_range(0..=255),
            rng.gen_range(1..=254)
        )
    }
}

/// UUIDv4 hex built from random bytes (version + variant bits forced, like Python).
fn trace_id(rng: &mut impl Rng) -> String {
    let mut b = [0u8; 16];
    rng.fill_bytes(&mut b);
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// Minimal `str.format(**ctx)` replacement: substitutes `{key}` tokens.
/// Unknown keys are left untouched instead of raising.
fn render(template: &str, ctx: &HashMap<&str, String>) -> String {
    let mut out = String::with_capacity(template.len() + 32);
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        match after.find('}') {
            Some(close) => {
                let key = &after[..close];
                match ctx.get(key) {
                    Some(v) => out.push_str(v),
                    None => {
                        out.push('{');
                        out.push_str(key);
                        out.push('}');
                    }
                }
                rest = &after[close + 1..];
            }
            None => {
                out.push_str(&rest[open..]);
                rest = "";
                break;
            }
        }
    }
    out.push_str(rest);
    out
}

// --------------------------------------------------------------------------- //
// Record generation
// --------------------------------------------------------------------------- //

struct Generator {
    rng: StdRng,
    level_dist: WeightedIndex<u32>,
    env_dist: WeightedIndex<u32>,
}

impl Generator {
    fn new(seed: Option<u64>) -> Self {
        let rng = match seed {
            Some(s) => StdRng::seed_from_u64(s),
            None => StdRng::from_entropy(),
        };
        Self {
            rng,
            level_dist: WeightedIndex::new(LEVEL_WEIGHTS).expect("valid level weights"),
            env_dist: WeightedIndex::new(ENV_WEIGHTS).expect("valid env weights"),
        }
    }

    /// Create one fake log entry.
    fn record(&mut self, ts: DateTime<Utc>) -> LogRecord {
        let level = LEVELS[self.level_dist.sample(&mut self.rng)];
        let service = *pick(&mut self.rng, &SERVICES);
        let (method, path_tpl) = *pick(&mut self.rng, &ENDPOINTS);
        let path = path_tpl.replace("{id}", &self.rng.gen_range(1000..=9999u32).to_string());
        let pid: u32 = self.rng.gen_range(1000..=32000);

        // long-tailed latency, inflated for the noisy levels (FATAL included)
        let mut duration_ms = round1(lognormal(&mut self.rng, 3.6, 0.9));
        if matches!(level, "WARNING" | "ERROR" | "CRITICAL" | "FATAL") {
            duration_ms = round1(duration_ms * self.rng.gen_range(2.0..8.0));
        }

        let status = *pick(&mut self.rng, statuses_for(level));
        let ip = random_ip(&mut self.rng);
        let user_id = format!("u_{}", self.rng.gen_range(10000..=99999u32));
        let order_id = format!("ord_{}", self.rng.gen_range(100000..=999999u32));
        let cache_kind = *pick(&mut self.rng, &CACHE_KINDS);
        let cache_num = self.rng.gen_range(1..=9999u32);
        let cache_hit = *pick(&mut self.rng, &["HIT", "MISS"]);
        let rows = self.rng.gen_range(0..=500u32);
        let bytes = self.rng.gen_range(64..=65536u32);
        let amount = self.rng.gen_range(5.0..999.0f64);
        let currency = *pick(&mut self.rng, &CURRENCIES);
        let port = *pick(&mut self.rng, &PORTS);
        let job = *pick(&mut self.rng, &JOBS);
        let requests = self.rng.gen_range(800..=999u32);
        let attempt = self.rng.gen_range(1..=3u32);
        let pool_pct = self.rng.gen_range(80..=99u32);
        let table = *pick(&mut self.rng, &TABLES);
        let exception = *pick(&mut self.rng, &EXCEPTIONS);
        let env = ENVS[self.env_dist.sample(&mut self.rng)];
        let host = *pick(&mut self.rng, &HOSTS);
        let module = *pick(&mut self.rng, &MODULES);
        let thread = format!("worker-{}", self.rng.gen_range(1..=16u32));

        let mut ctx: HashMap<&str, String> = HashMap::with_capacity(24);
        ctx.insert("service", service.to_owned());
        ctx.insert("method", method.to_owned());
        ctx.insert("path", path.clone());
        ctx.insert("status", status.to_string());
        ctx.insert("duration_ms", format!("{duration_ms:.1}"));
        ctx.insert("ip", ip.clone());
        ctx.insert("user_id", user_id.clone());
        ctx.insert("order_id", order_id);
        ctx.insert("cache_key", format!("{cache_kind}:{cache_num}"));
        ctx.insert("cache_hit", cache_hit.to_owned());
        ctx.insert("rows", rows.to_string());
        ctx.insert("bytes", bytes.to_string());
        ctx.insert("amount", format!("{amount:.2}"));
        ctx.insert("currency", currency.to_owned());
        ctx.insert("port", port.to_string());
        ctx.insert("job", job.to_owned());
        ctx.insert("requests", requests.to_string());
        ctx.insert("attempt", attempt.to_string());
        ctx.insert("pool_pct", pool_pct.to_string());
        ctx.insert("table", table.to_owned());
        ctx.insert("pid", pid.to_string());
        ctx.insert("exception", exception.to_owned());

        let template = *pick(&mut self.rng, messages_for(level));
        let message = render(template, &ctx);

        // ERROR/CRITICAL: 80 % chance of a stack trace. FATAL: always.
        let with_error = match level {
            "ERROR" | "CRITICAL" => self.rng.r#gen::<f64>() < 0.8,
            "FATAL" => true,
            _ => false,
        };
        let error = if with_error {
            let (exc_type, exc_msg) = exception.split_once(": ").unwrap_or((exception, ""));
            let pkg = service.replace('-', "_");
            let line1 = self.rng.gen_range(20..=400u32);
            let line2 = self.rng.gen_range(20..=400u32);
            Some(ErrorInfo {
                kind: exc_type.to_owned(),
                message: exc_msg.to_owned(),
                stack_trace: vec![
                    format!("  File \"/app/{pkg}/handlers.py\", line {line1}, in handle_request"),
                    format!("  File \"/app/{pkg}/repository.py\", line {line2}, in execute"),
                    format!("{exc_type}: {exc_msg}"),
                ],
            })
        } else {
            None
        };

        LogRecord {
            timestamp: ts.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string(),
            level,
            service,
            env,
            host,
            logger: format!("{service}.{module}"),
            message,
            trace_id: trace_id(&mut self.rng),
            span_id: format!("{:016x}", self.rng.r#gen::<u64>()),
            user_id,
            request: RequestInfo { method, path, status, duration_ms, client_ip: ip },
            process: ProcessInfo { pid, thread },
            error,
        }
    }

    /// `count` records spread over the last `hours`, sorted ascending by timestamp.
    fn records(&mut self, count: usize, hours: f64) -> Vec<LogRecord> {
        let window_ms = (hours * 3_600_000.0) as i64;
        let start = Utc::now() - TimeDelta::milliseconds(window_ms);
        let mut offsets: Vec<f64> = (0..count)
            .map(|_| self.rng.gen_range(0.0..window_ms as f64))
            .collect();
        offsets.sort_by(f64::total_cmp);
        offsets
            .into_iter()
            .map(|off| self.record(start + TimeDelta::milliseconds(off as i64)))
            .collect()
    }
}

// --------------------------------------------------------------------------- //
// Writing
// --------------------------------------------------------------------------- //

/// Never overwrite an existing file: foo.json -> foo_1.json -> foo_2.json ...
fn unique_path(path: PathBuf) -> PathBuf {
    if !path.exists() {
        return path;
    }
    let parent = path.parent().map(Path::to_path_buf).unwrap_or_else(|| PathBuf::from("."));
    let stem = path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
    let ext = path
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()))
        .unwrap_or_default();
    let mut i = 1u64;
    loop {
        let candidate = parent.join(format!("{stem}_{i}{ext}"));
        if !candidate.exists() {
            return candidate;
        }
        i += 1;
    }
}

fn dumps<T: Serialize>(value: &T, indent: Option<usize>) -> Result<String> {
    match indent {
        None => Ok(serde_json::to_string(value)?),
        Some(n) => {
            let pad = vec![b' '; n];
            let mut buf = Vec::new();
            let fmt = serde_json::ser::PrettyFormatter::with_indent(&pad);
            let mut ser = serde_json::Serializer::with_formatter(&mut buf, fmt);
            value.serialize(&mut ser)?;
            Ok(String::from_utf8(buf)?)
        }
    }
}

fn write_multi(
    records: &[LogRecord],
    out_dir: &Path,
    prefix: &str,
    stamp: &str,
    indent: Option<usize>,
) -> Result<Vec<PathBuf>> {
    let indent = Some(indent.unwrap_or(2));
    let mut written = Vec::with_capacity(records.len());
    for (i, rec) in records.iter().enumerate() {
        let path = unique_path(out_dir.join(format!("{prefix}_{stamp}_{:06}.json", i + 1)));
        fs::write(&path, dumps(rec, indent)? + "\n")?;
        written.push(path);
    }
    Ok(written)
}

fn write_jsonl(records: &[LogRecord], path: &Path) -> Result<()> {
    let mut fh = BufWriter::new(fs::File::create(path)?);
    for rec in records {
        fh.write_all(dumps(rec, None)?.as_bytes())?; // one compact object per line
        fh.write_all(b"\n")?;
    }
    fh.flush()?;
    Ok(())
}

fn write_single(records: &[LogRecord], path: &Path, indent: Option<usize>) -> Result<()> {
    fs::write(path, dumps(&records, Some(indent.unwrap_or(2)))? + "\n")?;
    Ok(())
}

// --------------------------------------------------------------------------- //
// CLI
// --------------------------------------------------------------------------- //

#[derive(Copy, Clone, Debug, PartialEq, Eq, ValueEnum)]
enum Mode {
    Multi,
    Jsonl,
    Single,
}

fn positive_count(s: &str) -> std::result::Result<usize, String> {
    let n: usize = s.parse().map_err(|_| format!("'{s}' is not a positive integer"))?;
    if n == 0 {
        Err("must be a positive integer".into())
    } else {
        Ok(n)
    }
}

fn positive_hours(s: &str) -> std::result::Result<f64, String> {
    let h: f64 = s.parse().map_err(|_| format!("'{s}' is not a number"))?;
    if !h.is_finite() || h <= 0.0 {
        Err("--hours must be greater than 0".into())
    } else {
        Ok(h)
    }
}

#[derive(Parser, Debug)]
#[command(name = "generate_logs", version, about = "Generate random JSON logs into a folder")]
struct Args {
    /// Number of log records to generate
    #[arg(value_parser = positive_count)]
    count: usize,

    /// Target folder
    #[arg(short = 'o', long = "output-dir", default_value = "logs")]
    output_dir: PathBuf,

    /// multi = one file per log, jsonl = one line-delimited file, single = one JSON array file
    #[arg(short = 'm', long, value_enum, default_value_t = Mode::Multi)]
    mode: Mode,

    /// Filename prefix
    #[arg(long, default_value = "log")]
    prefix: String,

    /// Seed for reproducible output
    #[arg(long)]
    seed: Option<u64>,

    /// Spread timestamps over the last N hours
    #[arg(long, default_value_t = 24.0, value_parser = positive_hours)]
    hours: f64,

    /// Pretty-print indent (ignored in jsonl mode)
    #[arg(long)]
    indent: Option<usize>,
}

fn main() -> Result<()> {
    let args = Args::parse();
    fs::create_dir_all(&args.output_dir)?;

    let mut generator = Generator::new(args.seed);
    let records = generator.records(args.count, args.hours);
    let stamp = Utc::now().format("%Y%m%dT%H%M%S").to_string();

    let target = match args.mode {
        Mode::Multi => {
            let paths = write_multi(&records, &args.output_dir, &args.prefix, &stamp, args.indent)?;
            let first = paths
                .first()
                .map(|p| p.file_name().unwrap_or_default().to_string_lossy().into_owned())
                .unwrap_or_default();
            format!("{} ({} files, first: {})", args.output_dir.display(), paths.len(), first)
        }
        mode => {
            let ext = if mode == Mode::Jsonl { "jsonl" } else { "json" };
            let path = unique_path(args.output_dir.join(format!("{}_{}.{}", args.prefix, stamp, ext)));
            match mode {
                Mode::Jsonl => write_jsonl(&records, &path)?,
                _ => write_single(&records, &path, args.indent)?,
            }
            path.display().to_string()
        }
    };

    let mut counts = [0usize; LEVELS.len()];
    for rec in &records {
        if let Some(i) = LEVELS.iter().position(|&l| l == rec.level) {
            counts[i] += 1;
        }
    }
    let summary = LEVELS
        .iter()
        .zip(counts)
        .map(|(lvl, n)| format!("{lvl}={n}"))
        .collect::<Vec<_>>()
        .join(", ");

    println!("Wrote {} log records -> {}", records.len(), target);
    println!("Levels: {summary}");
    Ok(())
}

// --------------------------------------------------------------------------- //
// Tests
// --------------------------------------------------------------------------- //

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn weights_are_consistent() {
        assert_eq!(LEVELS.len(), LEVEL_WEIGHTS.len());
        assert_eq!(LEVEL_WEIGHTS.iter().sum::<u32>(), 100);
        assert!(!messages_for("FATAL").is_empty());
        assert!(!statuses_for("FATAL").is_empty());
    }

    #[test]
    fn renders_placeholders() {
        let mut ctx = HashMap::new();
        ctx.insert("pid", "1234".to_string());
        assert_eq!(render("Kernel panic on worker {pid}", &ctx), "Kernel panic on worker 1234");
        assert_eq!(render("keep {unknown}", &ctx), "keep {unknown}");
    }

    #[test]
    fn fatal_records_are_generated_and_sorted() {
        let mut g = Generator::new(Some(7));
        let recs = g.records(5000, 1.0);
        let fatal: Vec<_> = recs.iter().filter(|r| r.level == "FATAL").collect();
        assert!(!fatal.is_empty());
        assert!(fatal.iter().all(|r| r.error.is_some()));
        assert!(recs.windows(2).all(|w| w[0].timestamp <= w[1].timestamp));
    }
}
