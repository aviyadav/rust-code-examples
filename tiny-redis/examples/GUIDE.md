# Guide: compiling and running the examples

Step-by-step, from a fresh checkout to every example running. Commands are identical
on Windows, macOS and Linux; the few shell-specific spots are marked.

The four examples:

| Example | Needs a running server? | Run time | Writes to disk |
|---|---|---|---|
| `simple_cache` | no | ~3 s | no |
| `advanced_cache` | no | ~2 s | no |
| `persistent_cache` | no | ~3 s | a snapshot under the system temp folder |
| `streaming` | no (starts its own) | ~6 s | `logs/stream-<date>.log` in the project directory |

---

## Step 0 – Check that Rust is installed

Open a terminal (Windows: PowerShell or Command Prompt; macOS/Linux: Terminal) and run:

```bash
cargo --version
```

You should see something like `cargo 1.100.0 (3acc79c0c 2026-11-05)`. If the command
is not found, install Rust from https://rustup.rs and re-open the terminal. Nothing
else needs to be installed; the examples use only the crates already in `Cargo.toml`
(tokio, serde, serde_json, thiserror).

## Step 1 – Open a terminal in the project directory

All `cargo` commands must run in the directory that contains `Cargo.toml`.

```bash
cd <path-to>/tiny-redis            # Windows: cd C:\path\to\tiny-redis
```

Check that you are in the right place:

```bash
dir                                # Windows (PowerShell: Get-ChildItem, or: ls)
ls                                 # macOS / Linux / Git Bash
```

You should see `Cargo.toml`, `src`, `tests`, `examples`, `README.md`.

## Step 2 – Compile the examples (without running them)

```bash
cargo build --examples
```

What you should see:

```text
   Compiling tiny-redis v0.1.0 (...)
    Finished `dev` profile [unoptimized + debuginfo] target(s) in 1.13s
```

The first build takes longer (it compiles tokio and serde); later builds are
incremental. The executables land in `target/debug/examples/`:

```text
target/debug/examples/simple_cache.exe        (Windows; no .exe on macOS/Linux)
target/debug/examples/advanced_cache.exe
target/debug/examples/persistent_cache.exe
target/debug/examples/streaming.exe
```

You can run those files directly, but the usual way is `cargo run --example <name>`,
which recompiles if needed and then starts the example.

> **Note on `--`:** options that belong to *cargo* go before `--`; options that
> belong to the *example* go after it. Example:
> `cargo run --release --example streaming -- --duration 10`

## Step 3 – Run the simple case

```bash
cargo run --example simple_cache
```

Runs in about 3 seconds and needs nothing else. What you should see (timings vary):

```text
=== Case 1: simple cache-aside ===

raw PING                 -> "+PONG\n"
raw GET greeting         -> "+hello\n"
raw GET does-not-exist    -> "$-1\n"
raw DEL greeting         -> ":1\n"

request 1: User 42 (pro) served from database in  165.002ms
request 2: User 42 (pro) served from cache    in   84.200µs
request 3: User 42 (pro) served from cache    in    7.100µs
  TTL user:42:profile before the pause: ExpiresIn(1s)
  ... waiting 2.1 s for the TTL to elapse ...
  TTL user:42:profile after the pause:  Missing  (the next GET is a miss)
request 4: User 42 (pro) served from database in  165.141ms

cache lookups: 2 hits, 2 misses
keys left in store: ["user:42:profile"]
```

Read it as: the first request pays the 150 ms "database" cost, the next two are
served from the cache in microseconds, and after the 2 second TTL the request is a
miss again.

## Step 4 – Run the complicated case

```bash
cargo run --example advanced_cache
```

Runs in about 2 seconds. It prints six numbered sections; the important lines are:

```text
-- 1. one cold render, then a warm one
      render SKU-1001 (cold)     Database  388.179ms  Product SKU-1001 | 19.99 EUR | 14 in stock
      render SKU-1001 (warm)     Cache      48.900µs  Product SKU-1001 | 19.99 EUR | 14 in stock
      TTLs now: details ExpiresIn(3599s), price ExpiresIn(29s), stock ExpiresIn(4s), page ExpiresIn(9s)

-- 2. the price changes: drop the price fragment and the page built from it
      details <- Cache, price <- Database, stock <- Cache
      render SKU-1001 (rebuilt)  Database  123.201ms  Product SKU-1001 | 17.99 EUR | 14 in stock

-- 3. negative caching: an unknown product
      render SKU-4040 (cold)     Database  126.156ms  404 – SKU-4040 not found | - | -  [1 database calls]
      render SKU-4040 (again)    Cache      14.400µs  404 – SKU-4040 not found | - | -  [0 database calls]

-- 4. stampede protection: 50 concurrent requests for one cold key
      database calls during the burst: 1  (all 50 received the same price: true)
      per-request source: 1 from the database, 49 reused after waiting, 0 from the cache

-- 5. TTL promotion: a key that turns hot can be given a longer TTL with EXPIRE
      TTL product:SKU-1001:stock: ExpiresIn(4s)
      TTL product:SKU-1001:stock after EXPIRE 30: ExpiresIn(29s)

-- 6. metrics
      cache hit ratio: 45%  (53 hits / 64 misses)
      database calls in total: 7
```

## Step 5 – Run the persistence case

```bash
cargo run --example persistent_cache
```

Runs in about 3 seconds. It writes its snapshot to a scratch file in the system
temp folder (`%TEMP%\tiny-redis-examples\persistence_demo.snapshot` on Windows,
`$TMPDIR/tiny-redis-examples/...` elsewhere) – never to the repository's own
`tiny_redis.snapshot`. What you should see:

```text
-- first boot (no snapshot yet)
No snapshot found at ...\persistence_demo.snapshot. Starting fresh.
      fx:rates      cache miss -> calling the external rates API (300 ms, costs one quota unit)
      wrote cart:u42:SKU-1001, cart:u42:SKU-1002 (no TTL), session:u42 (TTL 60 s), login-code:u42 (TTL 1 s)
      waiting for the background snapshot ...
[snapshot] Saved 5 keys to ...\persistence_demo.snapshot
      5 keys on disk:
      { "entries": { ... } }

-- downtime: 1.5 s pass before the process comes back (the login code expires meanwhile)

-- restart: a new store, populated only from the snapshot
Loaded 4 keys from ...\persistence_demo.snapshot
      fx:rates      cache hit, valid for another ExpiresIn(3596s)  (external API calls so far: 0)
      external API calls made by the restarted service: 0
      cart:u42:SKU-1001 = Some("2"), cart:u42:SKU-1002 = Some("1")
      session:u42     = Some("token-7f3a"), ExpiresIn(56s)
      login-code:u42  = None  (expired while down, skipped on load)
      keys in store: 4
```

Read it as: everything written before the "restart" is back afterwards, the cached
rates keep their TTL so the external API is *not* called again, and the one key that
expired during the downtime is gone.

## Step 6 – Run the streaming case (one command)

```bash
cargo run --example streaming
```

Runs for about 6 seconds. This one starts a tiny-redis server inside the process
(`127.0.0.1:7380`), then runs the producer and the logger against it over TCP. What
you should see (abridged):

```text
=== Case 4: one application streams readings into tiny-redis, another logs them to disk ===

[server]      embedded tiny-redis listening on 127.0.0.1:7380
[server]      PING -> PONG

[demo]        the logger will be offline between 40 % and 80 % of the 5 s run
[producer]    connected to 127.0.0.1:7380, first sequence number 1
[file-logger] online, resuming after seq 0, appending to logs\stream-2026-12-06.log
[producer]    seq=  10  temperature=23.0C humidity=51%
[file-logger] seq=  10 appended to logs\stream-2026-12-06.log (produced 1 ms ago)
...
[file-logger] going offline after seq 20 (20 messages logged); the producer keeps streaming
...
[file-logger] online, resuming after seq 20, appending to logs\stream-2026-12-06.log
...
[file-logger] caught up: 30 backlog messages appended, up to date at seq 50

[summary]     producer streamed 50 messages (seq 1..=50)
[summary]     logger appended 20 + 30 = 50 messages to logs\stream-2026-12-06.log
[summary]     DBSIZE = 52  (one key per message, plus head and cursor)
[summary]     last 3 log lines:
      2026-12-06T21:27:51.661Z seq=  49 sensor=producer-A temperature=22.0C humidity=42% lag=16ms
      ...
```

The log file is `logs/stream-<date>.log` inside the project directory (the folder
is created on first use and is git-ignored). Each line is one message with the time
it was logged and how long after it was produced. Open it:

```bash
type logs\stream-*.log                # Windows Command Prompt
Get-Content logs\stream-*.log         # Windows PowerShell
cat logs/stream-*.log                 # macOS / Linux / Git Bash
```

The date in the file name is the UTC day, so in the evening in India it will show
the previous day's date.

To see the example's own options:

```bash
cargo run --example streaming -- --help
```

Useful variants:

```bash
cargo run --example streaming -- --duration 10 --interval 50   # 10 s at 20 messages/s
cargo run --example streaming -- --log-dir C:\temp\my-logs     # Windows (use C:/... in Git Bash)
cargo run --example streaming -- --log-dir /tmp/my-logs        # macOS / Linux
```

## Step 7 – Run the streaming case as three separate processes (optional)

The single command above runs both "applications" inside one process. To run them
the way real applications would – as separate processes talking to the real server –
open **three terminals** in the project directory.

**Terminal 1 – the server.** Start it first and leave it running:

```bash
cargo run --bin server
```

```text
Tiny Redis listening on 127.0.0.1:7379
Run the client:  cargo run --bin client
Or use netcat:   nc 127.0.0.1 7379
[+] Connection from 127.0.0.1:...
```

(It also prints `[snapshot] Saved N keys ...` every 30 seconds; the snapshot is
`tiny_redis.snapshot` in the current directory.)

**Terminal 2 – the producer.** Streams one message every 100 ms until you stop it:

```bash
cargo run --example streaming -- --addr 127.0.0.1:7379 --role producer
```

```text
[producer]    connected to 127.0.0.1:7379, first sequence number 1
[producer]    seq=  10  temperature=23.0C humidity=51%
[producer]    seq=  20  temperature=20.8C humidity=43%
...
```

**Terminal 3 – the consumer (logger).** Polls the store and appends to the log:

```bash
cargo run --example streaming -- --addr 127.0.0.1:7379 --role consumer
```

```text
[file-logger] online, resuming after seq 0, appending to logs\stream-2026-12-06.log
[file-logger] seq=  10 appended to logs\stream-2026-12-06.log (produced 15 ms ago)
...
```

**Stopping.** Press `Ctrl+C` in terminals 3, 2 and 1 in that order (logger,
producer, server). Each of the two streaming roles prints a final line with its
count when interrupted.

**Try the resume behaviour:** stop the logger (Ctrl+C in terminal 3), let the
producer run for a few seconds, then start the logger again with the same command.
It prints `resuming after seq N` with the number it stopped at, and immediately
appends everything produced in the meantime. The cursor it resumes from is stored
in tiny-redis itself (`stream:sensors:cursor:file-logger`), not in the logger.

Tips:

* Make the producer stop by itself after N seconds with `--duration N`
  (`--duration 0` or no flag means "until Ctrl+C").
* Producer and consumer require `--addr`; without it the example explains that and
  exits.
* If you start the real server from a different directory, the snapshot file is
  written to *that* directory.

## Step 8 – Run the tests that ship with the examples

```bash
cargo test --examples     # 3 unit tests in examples/common (reply parsing, dates)
cargo test                # the whole project: 8 library + 9 integration tests + the above
```

All should end with `test result: ok.`

---

## Troubleshooting

| Symptom | Cause and fix |
|---|---|
| `error: could not find 'Cargo.toml' in ...` | You are not in the project directory. `cd` to the folder that contains `Cargo.toml` (Step 1), or add `--manifest-path <path>/Cargo.toml`. |
| `error: no example named '...'` | Example names are exactly `simple_cache`, `advanced_cache`, `persistent_cache`, `streaming`. List them with `ls examples` / `dir examples`. |
| `error: unexpected argument '--duration' found` (from cargo) | The option went to cargo instead of the example. Put example options after `--`. |
| `could not start the embedded server on 127.0.0.1:7380 ... Is it already running?` | Another `streaming` demo is still running. Stop it (Ctrl+C) or point the new one at a running server with `--addr`. |
| `connection refused` / `No connection could be made because the target machine actively refused it` (with `--addr`) | No server is listening on that address. Start it (Step 7, terminal 1) and check the port (`7379` for the real server). |
| `--role producer|consumer talks to an external server: pass --addr ...` | A role other than `both` needs a running server; add `--addr 127.0.0.1:7379`. |
| In Git Bash, `--log-dir /tmp/x` creates `C:\tmp\x` | Git Bash paths (`/tmp`, `/c/...`) are not translated for native programs. Pass `C:/...`-style paths to the example. |
| The log file has yesterday's date | File names use the UTC day; see Step 6. |
| `warning: ... generated N warnings` during the build | The library has a few pre-existing clippy-style warnings; they are harmless and do not come from the examples. |

## Building for speed

The examples are compiled in debug mode by default, which is fine for them. For a
release build (slower compile, faster run):

```bash
cargo run --release --example advanced_cache
```
