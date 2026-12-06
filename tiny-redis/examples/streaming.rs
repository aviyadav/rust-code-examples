//! Case 4 – one application streams messages into tiny-redis, another one consumes
//! them and logs to a folder.
//!
//! tiny-redis has no lists, no INCR and no pub/sub, so a stream has to be built from
//! plain keys. The pattern used here is an "indexed log":
//!
//! ```text
//! stream:sensors:msg:<seq>            one message, compact JSON, written by the producer
//! stream:sensors:head                 the newest sequence number – the producer's pointer
//! stream:sensors:cursor:file-logger   the newest sequence the logger has written to disk
//! ```
//!
//! The producer writes the message *first* and bumps `head` *second*, so a consumer
//! that reads `head = N` is guaranteed that messages 1..=N exist. The consumer polls
//! `head` (the protocol has no blocking pop), fetches every message after its own
//! cursor, appends it to `logs/stream-<date>.log`, and stores the cursor back into
//! the store. Because the cursor lives in the store and not in the logger's memory,
//! a logger that dies and restarts resumes exactly where it stopped. Log lines are
//! ISO-8601 UTC and the file is named after the UTC day.
//!
//! Both applications talk to tiny-redis over TCP, the way separate processes would:
//!
//! ```text
//! cargo run --example streaming
//!     the whole scenario in one go: an embedded tiny-redis on 127.0.0.1:7380, a
//!     producer streaming for 5 s, and a logger that is taken offline for 2 s in the
//!     middle and then catches up from its stored cursor.
//!
//! cargo run --bin server                                                  # terminal 1
//! cargo run --example streaming -- --addr 127.0.0.1:7379 --role producer   # terminal 2
//! cargo run --example streaming -- --addr 127.0.0.1:7379 --role consumer   # terminal 3
//!     the same two applications as real processes against the real server,
//!     running until Ctrl-C.
//! ```

mod common;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tokio::io::AsyncWriteExt;

use common::client::TinyRedisClient;
use common::reply::ClientError;
use common::server;
use common::time::{iso8601_utc, now_unix_ms, ymd_utc};

const TOPIC: &str = "sensors";
const EMBEDDED_ADDR: &str = "127.0.0.1:7380";
const LOGGER_NAME: &str = "file-logger";
const POLL_INTERVAL: Duration = Duration::from_millis(50);

const USAGE: &str = "\
usage: cargo run --example streaming -- [options]

  --addr <host:port>   talk to an external tiny-redis server instead of starting an
                       embedded one on 127.0.0.1:7380
  --role <role>        both (default) | producer | consumer
                       producer and consumer run until Ctrl-C and need --addr
  --duration <secs>    how long the producer streams (default 5 in the demo; with
                       --role producer it runs until Ctrl-C unless given; 0 = forever)
  --interval <ms>      pause between two messages (default 100)
  --log-dir <path>     where the logger writes stream-<date>.log (default: logs)
  --help               print this text";

fn head_key() -> String {
    format!("stream:{TOPIC}:head")
}

fn msg_key(seq: u64) -> String {
    format!("stream:{TOPIC}:msg:{seq}")
}

fn cursor_key() -> String {
    format!("stream:{TOPIC}:cursor:{LOGGER_NAME}")
}

/// One message on the stream. Serialised with `serde_json::to_string`, which is
/// whitespace-free and therefore safe to store through the text protocol.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Reading {
    seq: u64,
    sensor: String,
    temperature_c: f32,
    humidity_pct: f32,
    /// When the producer created the message (unix ms) – lets the consumer measure its lag.
    ts_ms: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Role {
    Both,
    Producer,
    Consumer,
}

struct Args {
    addr: Option<String>,
    role: Role,
    /// `None` means "until Ctrl-C" (`--duration 0` or not given).
    duration: Option<Duration>,
    interval: Duration,
    log_dir: PathBuf,
}

impl Default for Args {
    fn default() -> Self {
        Self {
            addr: None,
            role: Role::Both,
            duration: None,
            interval: Duration::from_millis(100),
            log_dir: PathBuf::from("logs"),
        }
    }
}

/// Length of the scripted demo when `--duration` is not given.
const DEMO_DURATION: Duration = Duration::from_secs(5);

fn parse_args() -> Result<Args, String> {
    let mut args = Args::default();
    let mut raw = std::env::args().skip(1);

    while let Some(arg) = raw.next() {
        let mut value = || raw.next().ok_or_else(|| format!("{arg} needs a value"));
        match arg.as_str() {
            "--addr" => args.addr = Some(value()?),
            "--role" => {
                args.role = match value()?.as_str() {
                    "both" => Role::Both,
                    "producer" => Role::Producer,
                    "consumer" => Role::Consumer,
                    other => return Err(format!("unknown role {other:?}")),
                }
            }
            "--duration" => {
                let secs: u64 = value()
                    .map_err(|e| format!("--duration: {e}"))?
                    .parse()
                    .map_err(|_| "--duration expects a number of seconds".to_string())?;
                args.duration = (secs > 0).then(|| Duration::from_secs(secs));
            }
            "--interval" => {
                let ms: u64 = value()
                    .map_err(|e| format!("--interval: {e}"))?
                    .parse()
                    .map_err(|_| "--interval expects a number of milliseconds".to_string())?;
                args.interval = Duration::from_millis(ms.max(1));
            }
            "--log-dir" => args.log_dir = PathBuf::from(value()?),
            other => return Err(format!("unknown argument {other:?}")),
        }
    }

    if args.role != Role::Both && args.addr.is_none() {
        return Err(
            "--role producer|consumer talks to an external server: pass --addr (e.g. 127.0.0.1:7379) \
             and start one with `cargo run --bin server`"
                .into(),
        );
    }
    Ok(args)
}

// ---------------------------------------------------------------------------
// Producer: the application that streams messages.
// ---------------------------------------------------------------------------

struct Produced {
    first_seq: u64,
    last_seq: u64,
    count: u64,
}

/// Streams readings every `interval` until `deadline` (if any) or Ctrl-C (if
/// `stop_on_ctrl_c`). The sequence number is owned by the producer, since the
/// store has no atomic counter.
async fn produce(
    addr: &str,
    interval: Duration,
    deadline: Option<Instant>,
    stop_on_ctrl_c: bool,
) -> Result<Produced, ClientError> {
    let mut client = TinyRedisClient::connect(addr).await?;

    // Resume after an earlier producer: the head pointer survives in the store.
    let mut seq: u64 = client
        .get(&head_key())
        .await?
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    let first_seq = seq + 1;
    println!("[producer]    connected to {addr}, first sequence number {first_seq}");

    let mut tick = tokio::time::interval(interval);
    loop {
        tokio::select! {
            _ = tick.tick() => {}
            _ = tokio::signal::ctrl_c(), if stop_on_ctrl_c => {
                println!();
                println!("[producer]    Ctrl-C, stopping");
                break;
            }
        }
        if deadline.is_some_and(|d| Instant::now() >= d) {
            break;
        }

        seq += 1;
        let reading = Reading {
            seq,
            sensor: "producer-A".into(),
            temperature_c: 20.0 + 3.0 * (seq as f32 / 7.0).sin(),
            humidity_pct: 45.0 + 10.0 * (seq as f32 / 11.0).cos(),
            ts_ms: now_unix_ms(),
        };

        // Message first, head pointer second (see the module docs).
        client
            .set(&msg_key(seq), &serde_json::to_string(&reading)?)
            .await?;
        client.set(&head_key(), &seq.to_string()).await?;

        if seq.is_multiple_of(10) {
            println!(
                "[producer]    seq={seq:>4}  temperature={:.1}C humidity={:.0}%",
                reading.temperature_c, reading.humidity_pct
            );
        }
    }

    println!(
        "[producer]    finished: {} messages, last sequence number {seq}",
        seq - first_seq + 1
    );
    Ok(Produced {
        first_seq,
        last_seq: seq,
        count: seq - first_seq + 1,
    })
}

// ---------------------------------------------------------------------------
// Consumer: the application that logs the stream to a folder.
// ---------------------------------------------------------------------------

/// Tails the stream and appends every message to a per-day log file. Its progress
/// (the cursor) is kept in the store, not in memory.
struct StreamLogger {
    client: TinyRedisClient,
    cursor: u64,
    file: tokio::fs::File,
    path: PathBuf,
    logged: u64,
}

impl StreamLogger {
    async fn open(addr: &str, log_dir: &Path) -> Result<Self, ClientError> {
        let mut client = TinyRedisClient::connect(addr).await?;
        // A fresh logger has no memory; it asks the store how far it got last time.
        let cursor: u64 = client
            .get(&cursor_key())
            .await?
            .and_then(|v| v.parse().ok())
            .unwrap_or(0);

        tokio::fs::create_dir_all(log_dir).await?;
        let path = log_dir.join(format!("stream-{}.log", ymd_utc(now_unix_ms())));
        let file = tokio::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .await?;

        let mut logger = Self {
            client,
            cursor,
            file,
            path,
            logged: 0,
        };
        println!(
            "[{LOGGER_NAME}] online, resuming after seq {cursor}, appending to {}",
            logger.path.display()
        );
        logger
            .write_line(&format!(
                "# {} logger={LOGGER_NAME} online, resuming after seq {cursor}",
                iso8601_utc(now_unix_ms())
            ))
            .await?;
        Ok(logger)
    }

    async fn write_line(&mut self, line: &str) -> Result<(), ClientError> {
        self.file.write_all(line.as_bytes()).await?;
        self.file.write_all(b"\n").await?;
        self.file.flush().await?;
        Ok(())
    }

    /// Appends every message after the cursor to the log file.
    /// Returns `(messages appended, head seen)`.
    async fn poll(&mut self) -> Result<(u64, u64), ClientError> {
        let head: u64 = self
            .client
            .get(&head_key())
            .await?
            .and_then(|v| v.parse().ok())
            .unwrap_or(0);

        let mut appended = 0;
        while self.cursor < head {
            self.cursor += 1;
            match self.client.get(&msg_key(self.cursor)).await? {
                Some(raw) => {
                    let reading: Reading = serde_json::from_str(&raw)?;
                    let now = now_unix_ms();
                    let lag_ms = now.saturating_sub(reading.ts_ms);
                    self.write_line(&format!(
                        "{} seq={:>4} sensor={} temperature={:.1}C humidity={:.0}% lag={lag_ms}ms",
                        iso8601_utc(now),
                        reading.seq,
                        reading.sensor,
                        reading.temperature_c,
                        reading.humidity_pct
                    ))
                    .await?;
                    appended += 1;
                    self.logged += 1;
                    if reading.seq.is_multiple_of(10) {
                        println!(
                            "[{LOGGER_NAME}] seq={:>4} appended to {} (produced {lag_ms} ms ago)",
                            reading.seq,
                            self.path.display()
                        );
                    }
                }
                None => {
                    // Never written, or already gone (e.g. expired): note the gap and move on.
                    self.write_line(&format!(
                        "# {} gap: message {} is no longer in the store",
                        iso8601_utc(now_unix_ms()),
                        self.cursor
                    ))
                    .await?;
                }
            }
        }

        // Persist the cursor after the batch. A crash before this point makes the
        // logger re-append the batch on restart: at-least-once, never skipped.
        if appended > 0 {
            self.client
                .set(&cursor_key(), &self.cursor.to_string())
                .await?;
        }
        Ok((appended, head))
    }
}

/// Polls until `deadline`, or until the producer is finished and the stream is
/// fully drained. Returns how many messages were appended.
async fn run_logger_until(
    logger: &mut StreamLogger,
    deadline: Option<Instant>,
    producer_done: Option<&AtomicBool>,
) -> Result<u64, ClientError> {
    let mut total = 0;
    loop {
        let (appended, head) = logger.poll().await?;
        total += appended;

        if deadline.is_some_and(|d| Instant::now() >= d) {
            return Ok(total);
        }
        if producer_done.is_some_and(|done| done.load(Ordering::SeqCst)) && logger.cursor >= head {
            return Ok(total);
        }
        tokio::time::sleep(POLL_INTERVAL).await;
    }
}

/// `--role consumer`: run until Ctrl-C.
async fn run_logger_until_ctrl_c(addr: &str, log_dir: &Path) -> Result<(), ClientError> {
    let mut logger = StreamLogger::open(addr, log_dir).await?;
    loop {
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {
                println!();
                println!("[{LOGGER_NAME}] Ctrl-C, {} messages logged to {}", logger.logged, logger.path.display());
                return Ok(());
            }
            _ = tokio::time::sleep(POLL_INTERVAL) => {
                logger.poll().await?;
            }
        }
    }
}

// ---------------------------------------------------------------------------
// The scripted demo (`--role both`).
// ---------------------------------------------------------------------------

async fn run_demo(addr: &str, args: &Args) -> Result<(), ClientError> {
    let started = Instant::now();
    let duration = args.duration.unwrap_or(DEMO_DURATION);
    let producer_done = Arc::new(AtomicBool::new(false));

    let producer = {
        let addr = addr.to_string();
        let interval = args.interval;
        let deadline = started + duration;
        let done = Arc::clone(&producer_done);
        tokio::spawn(async move {
            let result = produce(&addr, interval, Some(deadline), false).await;
            done.store(true, Ordering::SeqCst);
            result
        })
    };

    // The logger is online for the first 40 % of the run, offline until 80 %, and
    // then comes back to catch up while the producer is still streaming.
    let logger_offline_at = started + duration.mul_f64(0.4);
    let logger_back_at = started + duration.mul_f64(0.8);
    println!(
        "[demo]        the logger will be offline between 40 % and 80 % of the {} s run",
        duration.as_secs()
    );

    let mut logger = StreamLogger::open(addr, &args.log_dir).await?;
    let logged_before = run_logger_until(&mut logger, Some(logger_offline_at), None).await?;
    println!(
        "[{LOGGER_NAME}] going offline after seq {} ({logged_before} messages logged); the producer keeps streaming",
        logger.cursor
    );
    drop(logger); // the connection closes; only the cursor in the store is remembered

    tokio::time::sleep_until(logger_back_at.into()).await;

    let mut logger = StreamLogger::open(addr, &args.log_dir).await?;
    let logged_after = run_logger_until(&mut logger, None, Some(&producer_done)).await?;
    println!(
        "[{LOGGER_NAME}] caught up: {logged_after} backlog messages appended, up to date at seq {}",
        logger.cursor
    );

    let produced = producer.await.expect("producer task must not panic")?;
    let keys = logger.client.dbsize().await?;
    let log_path = logger.path.clone();
    let tail: Vec<String> = tokio::fs::read_to_string(&log_path)
        .await?
        .lines()
        .rev()
        .take(3)
        .map(str::to_string)
        .collect();

    println!();
    println!(
        "[summary]     producer streamed {} messages (seq {}..={})",
        produced.count, produced.first_seq, produced.last_seq
    );
    println!(
        "[summary]     logger appended {logged_before} + {logged_after} = {} messages to {}",
        logged_before + logged_after,
        log_path.display()
    );
    println!("[summary]     DBSIZE = {keys}  (one key per message, plus head and cursor)");
    println!("[summary]     last 3 log lines:");
    for line in tail.into_iter().rev() {
        println!("      {line}");
    }
    Ok(())
}

// ---------------------------------------------------------------------------

async fn run(args: Args) -> Result<(), ClientError> {
    println!("=== Case 4: one application streams readings into tiny-redis, another logs them to disk ===");
    println!();

    let addr = match args.addr.clone() {
        Some(addr) => {
            println!("[server]      using the external tiny-redis at {addr}");
            addr
        }
        None => {
            server::start(EMBEDDED_ADDR, tiny_redis::storage::new_store())
                .await
                .map_err(|e| {
                    ClientError::Other(format!(
                        "could not start the embedded server on {EMBEDDED_ADDR}: {e}. \
                         Is it already running? Pass --addr to use an external server."
                    ))
                })?;
            println!("[server]      embedded tiny-redis listening on {EMBEDDED_ADDR}");
            EMBEDDED_ADDR.to_string()
        }
    };

    let mut client = TinyRedisClient::connect(&addr).await?;
    println!("[server]      PING -> {}", client.ping().await?);
    println!();

    match args.role {
        Role::Producer => {
            let deadline = args.duration.map(|d| Instant::now() + d);
            produce(&addr, args.interval, deadline, true)
                .await
                .map(|_| ())
        }
        Role::Consumer => run_logger_until_ctrl_c(&addr, &args.log_dir).await,
        Role::Both => run_demo(&addr, &args).await,
    }
}

#[tokio::main]
async fn main() {
    if std::env::args().skip(1).any(|arg| arg == "--help" || arg == "-h") {
        println!("{USAGE}");
        return;
    }

    let args = match parse_args() {
        Ok(args) => args,
        Err(error) => {
            eprintln!("error: {error}\n\n{USAGE}");
            std::process::exit(2);
        }
    };
    if let Err(error) = run(args).await {
        eprintln!("error: {error}");
        std::process::exit(1);
    }
}
