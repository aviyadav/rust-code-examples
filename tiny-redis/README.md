# Tiny Redis

A multi-threaded key-value store with a TCP interface, built in Rust.
Capstone project for the "Let's Learn Rust" series on Medium.

## Requirements

- Rust and Cargo (https://rustup.rs)

## Run the server

```bash
cargo run --bin server
```

## Run the client (in a separate terminal)

```bash
cargo run --bin client
```

## Run the tests

```bash
cargo test
```

## Examples

Four runnable examples use the store as a cache in growing order of realism.
Step-by-step instructions for compiling and running them (including the
three-terminal streaming setup) are in [examples/GUIDE.md](examples/GUIDE.md);
background on the designs is in [examples/README.md](examples/README.md).

```bash
cargo run --example simple_cache      # cache-aside with a TTL
cargo run --example advanced_cache    # per-fragment TTLs, invalidation, stampede protection
cargo run --example persistent_cache  # a cache whose contents survive a restart
cargo run --example streaming         # one app streams messages, another logs them to logs/
```

## Supported commands

```
PING                        → PONG
SET key value               → OK
SET key value EX seconds    → OK  (key expires after N seconds)
GET key                     → value or (nil)
DEL key                     → (integer) 1 or 0
EXISTS key                  → (integer) 1 or 0
EXPIRE key seconds          → (integer) 1 or 0
TTL key                     → (integer) seconds remaining, -1 if no expiry, -2 if missing
DBSIZE                      → (integer) number of keys
QUIT                        → disconnects
```

## Example session

```
> PING
PONG

> SET username zeeshan
OK

> GET username
zeeshan

> SET session token123 EX 60
OK

> TTL session
(integer) 59

> DBSIZE
(integer) 2

> DEL username
(integer) 1

> GET username
(nil)

> QUIT
OK
```

## Project structure

```
src/
  main.rs         TCP server, accepts concurrent connections
  lib.rs          module re-exports for testing
  storage.rs      Arc<Mutex<HashMap>> store with optional key expiry
  command.rs      command parsing and execution
  error.rs        custom error types with thiserror
  expiry.rs       background task to clean up expired keys every second
  persistence.rs  snapshot save (every 30s) and load on startup
  bin/
    client.rs     interactive CLI client

tests/
  integration.rs  end-to-end tests against a real store
examples/
  common/         shared helpers for the examples (typed Cache, TCP client, embedded server)
  simple_cache.rs      cache-aside with a TTL
  advanced_cache.rs    per-fragment TTLs, invalidation, negative caching, stampede protection
  persistent_cache.rs  caching across restarts via the snapshot
  streaming.rs         a message stream between two applications with a file logger
```

Data is saved to `tiny_redis.snapshot` in the current directory every 30 seconds
and loaded automatically on startup.
