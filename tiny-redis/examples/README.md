# Examples

Four runnable examples that use tiny-redis as a cache. Each one is a single
`cargo run --example <name>` and prints what it is doing.

New to the project? Follow **[GUIDE.md](GUIDE.md)** for step-by-step instructions
on compiling and running everything, including the three-terminal streaming setup.

| Case | Example | Mode | What it shows |
|---|---|---|---|
| Simple | `simple_cache` | embedded | cache-aside for a slow lookup: miss → load → `SET ... EX`, hits until the TTL runs out, miss again |
| Complicated | `advanced_cache` | embedded | per-fragment TTLs on JSON values, a composite page cache with invalidation, negative caching, stampede protection (50 requests → 1 DB call), TTL promotion, hit-ratio metrics |
| Persistence | `persistent_cache` | embedded | data that has to survive a restart: `start_persistence` / `load_from_disk`, TTLs preserved across the restart, expired keys dropped on load, an expensive API call that is *not* repeated after a deploy |
| Streaming | `streaming` | server (TCP) | one application streams messages into the store, a second one consumes them and logs to `logs/`; the consumer is taken offline and catches up from its stored cursor |

## Two ways to use tiny-redis

**Embedded (library).** `tiny_redis::storage::new_store()` gives every thread the
same `Arc<Mutex<HashMap>>`, and `tiny_redis::command::execute(cmd, &store)` runs a
command against it. `examples/common/cache.rs` wraps this in a typed `Cache` so the
examples do not have to parse `+OK\n` / `$-1\n` strings at every call site. This is
the same store the `server` binary, the expiry task and the persistence task share.

**Server (TCP).** An application that does not link the crate talks to
`cargo run --bin server` with the text protocol from the README.
`examples/common/client.rs` is a small client for it (`connect`, `ping`, `get`,
`set`, `set_ex`, `del`, `exists`, `expire`, `ttl`, `dbsize`).
`examples/common/server.rs` starts the same accept loop as `src/main.rs` on an
in-process listener, so `streaming` can run without a second terminal.

## Rules of the text protocol that shape the examples

`Command::parse` splits a command line on whitespace and the server answers with one
line per command. Therefore:

* **Keys and values are single whitespace-free tokens.** The examples store
  structured values as compact JSON (`serde_json::to_string` never emits spaces).
  `common::reply::check_token` rejects anything else with a clear message instead of
  letting the server misparse it.
* **TTLs are whole seconds** (`SET key value EX <secs>`, `EXPIRE key <secs>`), and
  `TTL` reports whole seconds, so a 5 s TTL reads as `4` the moment it is set.
* **There are no lists, counters or pub/sub.** A message stream is built from plain
  keys (see below).
* Replies: `+OK` / `+PONG` / `+<value>`, `:<integer>`, `$-1` (nil), `-Error: ...`.
  The server sends a greeting line on connect that a client must read first.

## The streaming example in detail

tiny-redis has no `LPUSH`/`INCR`/`SUBSCRIBE`, so `streaming.rs` models a stream as an
*indexed log* made of three kinds of keys:

```text
stream:sensors:msg:<seq>            one message (compact JSON), written by the producer
stream:sensors:head                 the newest sequence number – the producer's pointer
stream:sensors:cursor:file-logger   the newest sequence the logger has written to disk
```

The producer owns the sequence number (it resumes from `head`), writes the message
first and bumps `head` second, so a consumer that sees `head = N` can fetch
`1..=N`. The logger polls `head` every 50 ms, appends every message after its cursor
to `logs/stream-<UTC date>.log`, and stores the cursor back in the store. Because the
cursor lives in the store and not in the logger's memory, a logger that is restarted
resumes exactly where it stopped (at-least-once: a crash mid-batch re-logs that batch).

`cargo run --example streaming` runs the whole scenario in one go: an embedded
server on `127.0.0.1:7380`, a producer streaming for 5 s, and a logger that goes
offline after 2 s and comes back at 4 s to drain the backlog.

To run the two applications as real processes against the real server:

```bash
cargo run --bin server                                                  # terminal 1
cargo run --example streaming -- --addr 127.0.0.1:7379 --role producer   # terminal 2, Ctrl-C to stop
cargo run --example streaming -- --addr 127.0.0.1:7379 --role consumer   # terminal 3, Ctrl-C to stop
```

Other flags: `--duration <secs>` (producer run time; `0` = until Ctrl-C),
`--interval <ms>` between messages, `--log-dir <path>` (default `logs/`, which is
git-ignored).

Note that message keys are never trimmed in the demo, so the store grows by one key
per message (`DBSIZE` shows it). A real deployment would give message keys an `EX`
retention once every consumer has read past them.

## Notes on the persistence example

`persistence::start_persistence` snapshots on its **first tick immediately** and
then every 30 s (that is how `tokio::time::interval` behaves). The real server
starts the task right after loading, so its first snapshot is just what it loaded;
`persistent_cache` starts the task after its writes so the first snapshot is the
interesting one, and then simulates a restart with a brand-new store. It uses a
scratch file under the system temp directory and never touches the repository's
own `tiny_redis.snapshot`.
