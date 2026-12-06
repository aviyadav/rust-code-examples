# telemetryd

A single-node, high-throughput telemetry ingestion service in Rust. It accepts
metrics, logs and spans over HTTP, makes them durable through a write-ahead log,
stores them as compressed columnar blocks partitioned by tenant and hour, and
serves filtered queries and aggregations back out.

It is deliberately dependency-light (`serde`, `serde_json`, `flate2`,
`tiny_http`, `ureq`, `ctrlc`) and small enough to read end to end, but it
implements the parts that actually matter at rate: backpressure, group commit,
crash recovery, columnar encoding, index pruning and a real benchmark suite.

```
  POST /v1/ingest
        │
        ▼
  ┌─────────────┐   ┌─────────────┐   ┌──────────────┐   ┌──────────────┐
  │  validate   │──▶│  bounded    │──▶│  WAL writer  │──▶│  batcher     │
  │  normalise  │   │  queue      │   │  CRC32C      │   │  8192 pts or │
  │  per point  │   │  (32768)    │   │  fsync/50 ms │   │  200 ms      │
  └─────────────┘   └─────────────┘   └──────────────┘   └──────┬───────┘
        │ 400/413/429/503              │ wal/*.log            │ atomic rename
        ▼                              ▼                      ▼
     client                        write-ahead log      blocks/ + index.jsonl
                                                                  │
  GET /v1/query  ◀──────  index prune, scan, aggregate  ◀─────────┘
```

## Contents

1. [What you get](#what-you-get)
2. [Requirements](#requirements)
3. [Quick start](#quick-start-five-minutes)
4. [Project layout](#project-layout)
5. [How it works](#how-it-works)
6. [Configuration](#configuration)
7. [HTTP API](#http-api)
8. [Build step by step](#build-step-by-step)
9. [Test step by step](#test-step-by-step)
10. [Run step by step](#run-step-by-step)
11. [The five examples](#the-five-examples)
12. [Benchmarks](#benchmarks)
13. [Operations](#operations)
14. [Troubleshooting](#troubleshooting)
15. [Design limits](#design-limits)
16. [License](#license)

## What you get

| Area | Implementation |
|---|---|
| Ingest | HTTP/1.1, JSON envelope or bare array, keep-alive via `tiny_http` thread pool |
| Validation | Per-point limits on tenant, name, message, attributes, timestamps, span IDs |
| Backpressure | Bounded queue with a bounded wait; `503` instead of unbounded memory |
| Durability | Append-only WAL, `[seq][len][crc32c][payload]`, segment rotation |
| Recovery | Replay of unflushed records at startup, torn-tail truncation |
| Storage | Columnar batches, adaptive dictionary encoding, deflate, atomic rename |
| Partitioning | `tenant=<t>/kind=<k>/hour=<YYYY-MM-DDTHH>`, immutable block files |
| Query | Index pruning, filters, `count/min/max/sum/avg`, grouping, windows |
| Operations | Prometheus metrics, `/v1/stats`, retention, graceful shutdown |
| Tests | 30 unit tests + 8 end-to-end tests (HTTP, WAL, recovery, limits, auth) |
| Benchmarks | In-process stage suite + HTTP load generator with verification |

### Guarantees, stated precisely

* An ingest that returns `202` has been **accepted into the bounded queue**. The
  WAL write happens immediately afterwards on the writer thread; with the
  default `sync_mode = "interval"` a crash can lose at most the last
  `sync_interval_ms` (50 ms) of accepted data.
* Anything in the WAL is replayed at startup, so a clean restart loses nothing.
* Replay is **at-least-once**: if the process dies between writing a block and
  advancing the checkpoint, those points are written again on the next start.
  Telemetry is additive, so this is preferable to losing them; deduplicate on
  `(tenant, kind, name, ts, span_id)` if you need exactly-once semantics.
* The service never grows memory without bound: the queue is fixed, batches are
  fixed, and requests are rejected with `503` (plus `Retry-After`) when the
  queue cannot drain fast enough.

## Requirements

* Rust 1.75 or newer (`rustc --version`). The project was developed against
  1.100.
* A C toolchain is **not** required: `flate2` uses the pure-Rust
  `miniz_oxide` backend.
* Linux, macOS or Windows. The test suite and benchmarks run on all three.
* `curl` for the manual steps below (optional).

Nothing else: no database, no broker, no JVM, no Python.

## Quick start (five minutes)

```bash
# 1. Build
cargo build --release

# 2. Run (defaults to 127.0.0.1:8080, data in ./data)
cargo run --release --bin telemetryd

# 3. In a second shell, send three points
curl -s -X POST http://127.0.0.1:8080/v1/ingest \
  -H 'Content-Type: application/json' \
  -d '{
        "tenant": "acme",
        "points": [
          {"kind":"metric","name":"cpu.usage","value":0.42,"attrs":{"host":"web-1"}},
          {"kind":"log","level":"info","message":"service started"},
          {"kind":"span","name":"GET /healthz","trace_id":"0af7651916cd43dd8448eb211c80319c","span_id":"b7ad6b7169203331","duration_ns":1200000}
        ]
      }'

# 4. Force the batch to disk, then read it back
curl -s -X POST http://127.0.0.1:8080/v1/flush
curl -s 'http://127.0.0.1:8080/v1/query?tenant=acme&kind=metric&range=1h'

# 5. Look at the counters
curl -s http://127.0.0.1:8080/v1/stats
```

Expected: the ingest returns `202` with `{"accepted":3,...}`, the flush reports
`flushed_points: 3`, and the query returns the metric point with its attribute.

## Project layout

```
.
├── Cargo.toml
├── config.example.json          # annotated defaults, exactly what --print-config shows
├── config.backpressure.json     # small queue + rate limit, used by example 04
├── config.wal-demo.json         # long flush interval, used by the recovery demo
├── LICENSE
├── Makefile                     # convenience targets; raw cargo commands work too
├── README.md
├── src
│   ├── main.rs                  # telemetryd CLI
│   ├── lib.rs                   # module wiring
│   ├── model.rs                 # Point, Kind, Limits, validation
│   ├── codec/
│   │   ├── mod.rs               # columnar encoder
│   │   └── decode.rs            # bounds-checked decoder
│   ├── wal.rs                   # WAL segments, sync thread, checkpoint
│   ├── wal/replay.rs            # recovery and torn-tail repair
│   ├── store.rs                 # index, partitions, retention, self-healing
│   ├── store/block.rs           # block file header + atomic write
│   ├── store/write.rs           # partition + chunk + write batches
│   ├── query.rs                 # scans, filters, aggregation
│   ├── pipeline.rs              # ingress queue -> WAL -> batcher
│   ├── queue.rs                 # bounded queue with timeouts
│   ├── service.rs               # wiring, recovery, maintenance
│   ├── http/                    # server + handlers
│   ├── client.rs                # SDK (batching, retries, flush barrier)
│   ├── client/transport.rs      # pooled HTTP client
│   ├── metrics.rs               # counters, histograms, Prometheus text
│   ├── config.rs                # JSON config + env overrides
│   ├── workload.rs              # synthetic metric/log/span generators
│   ├── ratelimit.rs             # per-tenant token bucket
│   ├── cli.rs                   # tiny argument parser
│   ├── timeutil.rs              # UTC helpers, RFC 3339, durations
│   └── checksum.rs              # CRC-32C
├── src/bin
│   ├── tlbench.rs               # HTTP load generator
│   └── benchmark.rs             # in-process stage benchmarks
├── examples
│   ├── 01_metrics_agent.rs
│   ├── 02_tracing_spans.rs
│   ├── 03_log_pipeline.rs
│   ├── 04_edge_backpressure.rs
│   └── 05_alerting_consumer.rs
└── tests/integration.rs         # end-to-end tests
```

## How it works

### 1. Ingest request

`POST /v1/ingest` accepts either an envelope or a bare array:

```json
{"tenant": "acme", "points": [ { "kind": "metric", "name": "cpu.usage", "value": 0.42 } ]}
```

The handler, in order:

1. resolves the API key to a tenant (when `auth.api_keys` is configured);
2. reads the body with a hard byte ceiling (`limits.max_body_bytes`);
3. rejects batches larger than `limits.max_points_per_request`;
4. checks the per-tenant token bucket (default off);
5. fills a missing `ts` with the server clock and validates every point;
6. submits the valid points to the pipeline and answers.

Invalid points do not fail the whole batch: they are counted, the first five
errors are returned, and the valid points are still accepted. A batch where
*every* point is invalid returns `400`.

Status codes: `202` accepted, `400` malformed or entirely invalid, `401` bad
key, `413` body/point limit, `429` rate limited, `503` queue saturated.

### 2. Backpressure

The pipeline owns a **bounded queue** (`pipeline.queue_size`, default 32768
batches). Submitting waits at most `pipeline.submit_timeout_ms` (50 ms). If no
slot frees up the request gets `503` with a `Retry-After` hint. This is the
single most important design decision: the service degrades explicitly instead
of buffering until the OS kills it.

### 3. Write-ahead log

The first worker thread encodes the batch with the columnar codec (uncompressed,
for speed) and appends it to the active WAL segment:

```text
segment file: wal-0000000000000001.log
record:       [seq u64][payload len u32][crc32c u32][payload]
```

* Segments roll at `wal.segment_bytes` (64 MiB).
* `sync_mode = "interval"` fsyncs every `sync_interval_ms` (50 ms) on a dedicated
  thread, which is the group-commit path: many records share one fsync.
  `"always"` fsyncs before `append` returns; `"none"` never fsyncs.
* The sequence number lives in the record, so recovery never has to trust file
  names or a side manifest.
* `checkpoint.seq` in the WAL directory records the highest sequence already
  persisted to blocks. Segments whose records are all at or below it are deleted
  after every flush, which keeps the log small during steady state.

### 4. Recovery

On startup, before accepting traffic:

1. read `checkpoint.seq` (0 if absent);
2. replay every record with a higher sequence, writing them straight to blocks;
3. truncate a torn final record (an interrupted write) instead of failing;
4. refuse to start if an *earlier* segment is corrupt: that is real damage, not
   an interrupted write.

### 5. Batcher and blocks

The second worker thread accumulates points until `pipeline.max_batch_points`
(8192) or `pipeline.flush_interval_ms` (200 ms), then writes blocks. A batch is
partitioned by `(tenant, kind, hour)`. Each block is:

```text
header (32 B): magic "TLMB" | version | flags | count | min_ts | max_ts | payload_len
payload     : columnar codec output, deflate-compressed
```

Blocks are written to a `.tmp` sibling and renamed into place, so a reader never
sees a half-written file. The index is an append-only JSONL file
(`blocks/index.jsonl`) with one line per block:

```json
{"path":"tenant=acme/kind=metric/hour=2026-12-07T03/part-00000001-...tlm",
 "tenant":"acme","kind":"metric","min_ts":1796612400000000000,"max_ts":...,"count":8192,"bytes":19814}
```

At startup the store walks the data directory and adds any block missing from
the index (self-healing after a crash between rename and index append).

### 6. Columnar codec

One batch becomes twelve columns: nine string columns (`tenant`, `name`,
`level`, `message`, `trace_id`, `span_id`, `parent_span_id`, `status`), a one-byte
kind column, `ts`, `duration_ns`, `value`, and an attribute section. Each string
column picks **dictionary encoding only when it is actually smaller** — exact
byte comparison, not a heuristic — which is why repeated tenants and metric
names compress well while unique log bodies stay raw. Numbers are fixed width;
attribute pairs are varint-prefixed. The decoder bounds-checks every read and
caps inflate output, so a corrupt block is an error, not a panic.

### 7. Query

The index is filtered in memory first (tenant, kind, time overlap), so a query
only opens blocks that can contain matching points. Matching points are decoded,
filtered by name/level/trace/attributes, and either returned (sorted by `ts`)
or aggregated in one pass. Grouping supports `name`, `kind`, `level`, `tenant`;
windowing (`window=1m`) buckets by aligned timestamp.

### Concurrency model

| Thread | Owns | Notes |
|---|---|---|
| HTTP workers (`http.threads`) | request parsing, validation | `tiny_http` thread pool; panics are caught per request |
| `ingest-wal` | WAL writer | single writer, so no contention on the log |
| `ingest-flush` | batcher + block writer | keeps block I/O off the ingest path |
| `wal-sync` | fsync timer | group commit |
| maintenance | retention, index compaction | wakes every 60 s |

## Configuration

JSON, with `#[serde(default)]` on every section: a partial file is valid, and
the defaults are always the documented baseline. Run
`telemetryd --print-config` to dump the effective configuration.

```bash
cargo run --release --bin telemetryd -- --config config.example.json
```

### Environment overrides

| Variable | Field |
|---|---|
| `TLM_LISTEN` | `listen` |
| `TLM_DATA_DIR` | `data_dir` |
| `TLM_LOG_LEVEL` | `log.level` |
| `TLM_API_KEYS` | `auth.api_keys` as `key=tenant,key2=tenant2` |
| `TLM_WAL_ENABLED` | `wal.enabled` (`1`/`true`) |

### Fields that matter

| Field | Default | Effect |
|---|---|---|
| `listen` | `127.0.0.1:8080` | bind address; port `0` picks a free port |
| `data_dir` | `./data` | WAL and block root |
| `limits.max_body_bytes` | 8388608 | request ceiling (`413` above it) |
| `limits.max_points_per_request` | 50000 | batch ceiling |
| `limits.max_attr_keys` | 32 | cardinality guard per point |
| `rate_limit.events_per_second` | 0 | per-tenant token bucket; 0 disables |
| `rate_limit.burst` | 0 | bucket size |
| `pipeline.queue_size` | 32768 | bounded ingress queue |
| `pipeline.submit_timeout_ms` | 50 | how long a request waits for space |
| `pipeline.max_batch_points` | 8192 | batch size before a forced flush |
| `pipeline.flush_interval_ms` | 200 | maximum data-at-rest delay |
| `wal.enabled` | true | disable for maximum speed and zero crash safety |
| `wal.sync_mode` | `interval` | `none` / `interval` / `always` |
| `wal.sync_interval_ms` | 50 | group-commit window |
| `wal.segment_bytes` | 67108864 | rotation size |
| `storage.compress` | true | deflate block payloads |
| `storage.max_points_per_block` | 65536 | block chunking |
| `storage.retention_hours` | 72 | blocks older than this are deleted |
| `storage.fsync` | false | fsync block files and index lines |
| `query.max_points` | 100000 | hard ceiling on returned points |
| `query.max_range_hours` | 168 | widest allowed time range |
| `http.threads` | 0 | 0 means one per logical core |

`config.backpressure.json` is a deliberately small configuration (256-entry
queue, 400 events/s per tenant) used by the backpressure example.

## HTTP API

All request and response bodies are JSON. `Content-Type: application/json` is
required on writes.

### `POST /v1/ingest`

Envelope form (recommended):

```json
{
  "tenant": "acme",
  "points": [
    {"kind": "metric", "name": "cpu.usage", "ts": 1796612400000000000, "value": 0.42,
     "attrs": {"host": "web-1", "region": "eu-west-1"}},
    {"kind": "log", "level": "error", "message": "payment declined", "attrs": {"service": "checkout"}},
    {"kind": "span", "name": "GET /checkout", "trace_id": "0af7651916cd43dd8448eb211c80319c",
     "span_id": "b7ad6b7169203331", "parent_span_id": "a1b2c3d4e5f60718",
     "duration_ns": 1200000, "status": "ok"}
  ]
}
```

A bare array `[ {...}, {...} ]` is also accepted; the tenant then comes from
each point.

| Field | Type | Notes |
|---|---|---|
| `tenant` | string | `[A-Za-z0-9._-]{1,64}`; required unless an API key supplies it |
| `kind` | string | `metric`, `log` or `span` |
| `name` | string | required for metrics and spans |
| `ts` | int64 | unix nanoseconds; defaults to server time |
| `value` | float | metrics; must be finite |
| `level` | string | logs |
| `message` | string | logs; required for logs |
| `trace_id` | string | 16 or 32 hex chars |
| `span_id`, `parent_span_id` | string | 16 hex chars |
| `duration_ns` | int64 | spans; >= 0 |
| `status` | string | e.g. `ok`, `error` |
| `attrs` | object | string to string; keys must not contain `=` |

Response `202`:

```json
{"accepted": 3, "rejected": 0, "errors": [], "queue_depth": 0, "took_ms": 0.21}
```

Response `400` (point errors, or a batch where nothing was valid):

```json
{"accepted": 0, "rejected": 1, "errors": [{"index": 0, "field": "value", "reason": "must be finite"}], ...}
```

### `POST /v1/flush`

Forces the current batch to disk and returns once it is durable. Optional
`?timeout_ms=5000`.

```json
{"flushed_points": 8192, "blocks": 1, "took_ms": 31.4}
```

This is the barrier used by the tests, the examples and `tlbench --verify`: when
it returns, every point accepted before the call is queryable.

### `GET /v1/query`

| Parameter | Meaning |
|---|---|
| `tenant` | required |
| `kind` | `metric` / `log` / `span` |
| `name` | exact metric or span name |
| `level` | log level |
| `trace_id` | all spans of a trace |
| `attr` | `key=value` (repeatable, `:` also works) |
| `range` | relative window, e.g. `15m`, `1h` |
| `from`, `to` | unix nanoseconds or RFC 3339 |
| `limit` | max returned points (capped by `query.max_points`) |
| `agg` | `count`, `min`, `max`, `sum`, `avg` |
| `group_by` | `name`, `kind`, `level`, `tenant` |
| `window` | aggregation bucket, e.g. `1m` |

Raw points:

```bash
curl -s 'http://127.0.0.1:8080/v1/query?tenant=acme&kind=log&level=error&range=1h&limit=10'
```

```json
{
  "points": [{"tenant":"acme","kind":"log","level":"error","message":"...","ts":1796612400000000000}],
  "series": [],
  "scanned": 8192,
  "matched": 12,
  "truncated": false,
  "aggregate": "none"
}
```

Aggregation with one-minute windows:

```bash
curl -s 'http://127.0.0.1:8080/v1/query?tenant=acme&kind=metric&name=cpu.usage&range=1h&agg=max&window=1m&group_by=name'
```

```json
{
  "points": [],
  "series": [
    {"key":"cpu.usage","window_start":"2026-12-06T21:41:00.000Z","count":6,"sum":5.28,"min":0.86,"max":0.94,"avg":0.88}
  ],
  "scanned": 180,
  "matched": 180,
  "truncated": false,
  "aggregate": "max"
}
```

### `GET /v1/stats`

Machine-readable state: ingest counters, queue depth and capacity, store size,
recovery summary and the data directory. `tlbench --verify` compares
`store.points` against what the load generator saw accepted.

### `GET /metrics`

Prometheus text exposition. Useful series:

| Metric | Meaning |
|---|---|
| `telemetryd_ingest_points_total` | points accepted into the queue |
| `telemetryd_ingest_rejected_total{reason}` | `busy`, `auth`, `bad_request`, `rate_limited` |
| `telemetryd_pipeline_queue_depth` | current backlog |
| `telemetryd_pipeline_flush_points_total` | points written to blocks |
| `telemetryd_wal_syncs_total` | group commits performed |
| `telemetryd_wal_size_bytes` | live WAL bytes |
| `telemetryd_storage_blocks_total` | block count |
| `telemetryd_query_duration_seconds` | query latency histogram |
| `telemetryd_ingest_duration_seconds` | decode+validate+enqueue histogram |

### Probes

| Route | Answer |
|---|---|
| `GET /healthz` | `200 ok` once the process is up |
| `GET /readyz` | `200 ready` when the pipeline is accepting |
| `GET /v1/version` | `{"service":"telemetryd","version":"0.1.0","api":"v1"}` |
| `GET /` | endpoint index |

### Authentication

With `auth.api_keys` populated, send `X-API-Key: <key>` (or
`Authorization: Bearer <key>`). The key resolves to a tenant, and points whose
`tenant` disagrees are rejected. Without configured keys the service is open and
the payload tenant is used — bind it to localhost or put it behind a proxy.

## Build step by step

### Step 1 — get the source

```bash
cd high-throughput-telemetry-ingestion-service
```

### Step 2 — check the toolchain

```bash
rustc --version    # 1.75 or newer (developed on 1.100)
cargo --version
```

If Rust is missing, install it from <https://rustup.rs>. No extra system
libraries are needed: `flate2` is configured with the pure-Rust backend, so no
`zlib` headers are involved.

### Step 3 — fetch dependencies (optional)

```bash
cargo fetch
```

This downloads `serde`, `serde_json`, `flate2`, `tiny_http`, `ureq` and `ctrlc`.
After this step the build works offline with `--offline`.

### Step 4 — debug build

```bash
cargo build
```

Fast to compile, useful while reading the code. Binaries land in
`target/debug/`.

### Step 5 — release build

```bash
cargo build --release
```

The release profile uses `lto = "thin"` and one codegen unit, which costs a few
seconds of link time and buys roughly 2-4x throughput in the hot paths. A cold
build takes about 15-30 s on a modern laptop.

### Step 6 — check the artefacts

```bash
ls -lh target/release/telemetryd target/release/tlbench target/release/benchmark
```

| Binary | Purpose |
|---|---|
| `telemetryd` | the service |
| `tlbench` | HTTP load generator (`--spawn` runs a service in-process) |
| `benchmark` | in-process stage throughput suite |

Examples build separately:

```bash
cargo build --release --examples
ls target/release/examples
```

## Test step by step

### Step 1 — run everything

```bash
cargo test
```

Expected tail:

```text
test result: ok. 30 passed; 0 failed     # unit tests (lib)
test result: ok. 8 passed; 0 failed      # integration tests
```

### Step 2 — know what is covered

| Test suite | Covers |
|---|---|
| `codec::tests` | round-trip plain/compressed, dictionary choice, empty batch, truncation at every offset, garbage rejected |
| `model::tests` | validation of each signal kind, tenant charset, finite values, span id shape, timestamp defaulting |
| `wal::tests` | append + replay round-trip, segment rotation, torn-tail truncation, checkpoint reclamation |
| `queue::tests` | timeout on a full queue, concurrent producers, close waking a blocked consumer |
| `ratelimit::tests` | burst, deny, refill, independent buckets per tenant |
| `timeutil::tests` | epoch, a known timestamp, leap day, duration parsing |
| `checksum::tests` | CRC-32C check vectors and bit-flip detection |
| `config::tests` | partial JSON, defaults, invalid sync mode |
| `tests/integration.rs` | real HTTP server + WAL + store: round-trip, attribute/trace filters, aggregation, auth, body limits, rate limiting, WAL replay after a simulated crash, partition layout, flush barrier |

The integration tests start a real service on `127.0.0.1:0`, use the real SDK,
and assert against `/v1/query`, so they fail if any layer drifts.

### Step 3 — optimised run

```bash
cargo test --release
```

Same tests against optimised code; useful when a failure only appears with
different timing.

### Step 4 — lint and format

```bash
cargo fmt --check
cargo clippy --all-targets -- -D warnings
```

Both are expected to be clean.

### Step 5 — manual smoke test

```bash
# terminal 1
cargo run --release --bin telemetryd -- --listen 127.0.0.1:8080 --data-dir ./data-smoke

# terminal 2
curl -s -X POST http://127.0.0.1:8080/v1/ingest \
  -H 'Content-Type: application/json' \
  -d '{"tenant":"acme","points":[{"kind":"metric","name":"smoke.value","value":1.5}]}'
curl -s -X POST http://127.0.0.1:8080/v1/flush
curl -s 'http://127.0.0.1:8080/v1/query?tenant=acme&kind=metric&range=1h'
```

You should see `"accepted":1`, then `"flushed_points":1`, then one point in the
query result. Stop the server with Ctrl+C and delete `./data-smoke`.

## Run step by step

### Step 1 — start with defaults

```bash
cargo run --release --bin telemetryd
```

```text
telemetryd 0.1.0 listening on http://127.0.0.1:8080
  data dir  : ./data
  wal       : interval (every 50 ms)
  blocks    : ./data/blocks
  ingest    : POST /v1/ingest   query: GET /v1/query   stats: GET /v1/stats
  press Ctrl+C to stop
```

### Step 2 — command-line flags

| Flag | Effect |
|---|---|
| `--config <PATH>` | load a JSON config |
| `--listen <ADDR>` | override the bind address (`:0` picks a free port) |
| `--data-dir <PATH>` | override the data directory |
| `--log-level <LEVEL>` | `debug`, `info`, `warn`, `error` |
| `--no-wal` | disable durability entirely (benchmarks only) |
| `--print-config` | dump the effective configuration and exit |
| `--version`, `-h` | version / help |

### Step 3 — run with a config file

```bash
cargo run --release --bin telemetryd -- --config config.example.json
```

Or with environment overrides:

```bash
TLM_LISTEN=0.0.0.0:9000 TLM_DATA_DIR=/var/lib/telemetryd \
  TLM_API_KEYS='prod-key:acme,stage-key:staging' \
  cargo run --release --bin telemetryd
```

With keys configured every request needs `X-API-Key`, and the key decides the
tenant.

### Step 4 — inspect the data directory

```text
data/
├── wal/
│   ├── wal-0000000000000001.log     # active segment
│   └── checkpoint.seq               # highest sequence persisted to blocks
└── blocks/
    ├── index.jsonl                  # one line per block
    └── tenant=acme/kind=metric/hour=2026-12-07T03
        └── part-00000001-1796612400000000000.tlm
```

### Step 5 — graceful shutdown

Ctrl+C (or `SIGTERM` on Unix) triggers a drain: the HTTP listener stops, the
pipeline flushes, the index is compacted and the WAL is fsynced and closed. The
exit line reports the final block and point counts.

### Step 6 — crash recovery demonstration

`config.wal-demo.json` sets a 10-minute flush interval so points sit in the WAL
instead of blocks:

```bash
# 1. start with the demo config
cargo run --release --bin telemetryd -- --config config.wal-demo.json

# 2. send a batch (in another shell)
curl -s -X POST http://127.0.0.1:8080/v1/ingest -H 'Content-Type: application/json' \
  -d '{"tenant":"acme","points":[{"kind":"metric","name":"recovered.value","value":42}]}'

# 3. kill the process without letting it flush
#    Linux/macOS: pkill -9 telemetryd        Windows: taskkill /F /IM telemetryd.exe

# 4. start it again with the same config
cargo run --release --bin telemetryd -- --config config.wal-demo.json
```

The startup line now reads `recovered 1 records / 1 points, resumed_from=0`, and
the point is queryable. That is the WAL doing its job.

## The five examples

Every example is a real program that talks to a running service through the SDK
(`telemetryd::client`). Build them once, then run any of them:

```bash
cargo build --release --examples
```

All accept `--url` (default `http://127.0.0.1:8080`) and `--tenant` (default
`acme`; example 4 uses `edge`), plus `--api-key` when the server requires one. Start the service first
in another terminal:

```bash
cargo run --release --bin telemetryd
```

### Example 1 — metrics agent (`01_metrics_agent`)

Scrapes three hosts every 100 ms for ten rounds, streams 90 points, then reads
back per-metric averages.

```bash
cargo run --release --example 01_metrics_agent
```

```text
=== 01 metrics agent ===
service: http://127.0.0.1:8080

-- client --
enqueued=90 accepted=90 rejected=0 dropped=0 requests=9

-- per-metric averages (last hour) --
metric              count            avg
cpu.usage              30           0.52
disk.io.ops            30         572.50
mem.used.bytes         30  4525000000.00

matched 90 points
```

Shows: batching, attribute-based series, `agg=avg&group_by=name`.

### Example 2 — distributed tracing (`02_tracing_spans`)

Emits 20 traces of four spans each (root plus auth/cart/payment children), then
reconstructs one trace from `trace_id` and prints a waterfall.

```bash
cargo run --release --example 02_tracing_spans
```

```text
-- trace 0000000000000000000000000abc0000 --
GET /checkout          12.500 ms  status=ok  start=+0.000 ms
  └ auth.verify             1.200 ms  status=ok  start=+0.200 ms
  └ cart.load               2.400 ms  status=ok  start=+1.500 ms
  └ payment.charge          8.500 ms  status=error  start=+4.000 ms

4 spans in trace, 4 matched
```

Shows: span validation (hex ids), parent/child reconstruction, trace queries.

### Example 3 — log pipeline (`03_log_pipeline`)

Streams 300 logs from three services with weighted levels, then reports a
per-level breakdown and the most recent errors.

```bash
cargo run --release --example 03_log_pipeline
```

```text
emitted 300 logs

-- count by level (last hour) --
debug         120
error          15
info          120
warn           45

-- most recent errors --
2026-12-06T21:59:53.131Z  error    auth      auth: request 95 completed with status 500
...
15 error logs matched (showing 8)
```

Shows: `agg=count&group_by=level`, filtered tail queries, `limit` behaviour.
(Run it twice against the same data directory and the counts include the first
run — the query is honest about that.)

### Example 4 — edge backpressure (`04_edge_backpressure`)

200 devices push as fast as possible through a 64-point client buffer. The SDK
drops locally instead of blocking, and the service keeps every accepted point.

```bash
cargo run --release --example 04_edge_backpressure
```

```text
-- client result --
attempted           8300200
dropped (local)     7708496  (92.87%)
accepted             591704
retries                   0
failed batches            0
attempt rate        2766670 points/s over 3.00s

-- service result --
accepted into pipeline 968660
rate limited (429)     0
rejected with 503      0
persisted points       969130   # includes points from earlier runs in this data dir
```

On a clean data directory `persisted points` equals `accepted into pipeline`
after the final flush, which is the property the example is demonstrating.

To add server-side pushback, run the service with the strict configuration:

```bash
cargo run --release --bin telemetryd -- --config config.backpressure.json
cargo run --release --example 04_edge_backpressure -- --tenant edge
```

The 429/503 paths then appear in `ingest.rate_limited` and
`ingest.rejected_busy` in `/v1/stats`, and the SDK's retry-with-backoff becomes
visible in the `retries` counter. A real run against the strict config:

```text
dropped (local)     8835136  (99.98%)
accepted               2064
retries                  62
failed batches            0

-- service result --
accepted into pipeline 2064
rate limited (429)      62
rejected with 503        0
persisted points       2064
```

Nothing was lost and nothing failed: the client sacrificed freshness, the server
protected its queue, and every point it accepted was durable.

### Example 5 — alerting consumer (`05_alerting_consumer`)

Backfills 30 minutes of CPU samples containing a four-minute spike, then polls
with one-minute windows and fires alerts above 0.80.

```bash
cargo run --release --example 05_alerting_consumer
```

```text
backfilled 180 samples (24 above the threshold)

-- 1-minute windows, max cpu.usage --
ALERT  2026-12-06T21:41:00.000Z  cpu.usage max=0.86 >= 0.80  (samples=6)
ALERT  2026-12-06T21:42:00.000Z  cpu.usage max=0.94 >= 0.80  (samples=6)
ALERT  2026-12-06T21:43:00.000Z  cpu.usage max=0.94 >= 0.80  (samples=6)
ALERT  2026-12-06T21:44:00.000Z  cpu.usage max=0.94 >= 0.80  (samples=6)
ALERT  2026-12-06T21:45:00.000Z  cpu.usage max=0.94 >= 0.80  (samples=6)

5 alerting windows out of 31 observed
```

Shows: historical timestamps, windowed aggregation, a read path that never
touches the write path.

## Benchmarks

Two tools, two questions:

| Tool | Question it answers |
|---|---|
| `benchmark` | How fast is each stage (codec, WAL, block write, full pipeline)? |
| `tlbench` | How many points per second can the HTTP service actually absorb, and does anything get lost? |

### In-process stage suite

```bash
cargo run --release --bin benchmark
```

Flags: `--quick`, `--iters N`, `--points N`, `--only <filter>`, `--json`.

Measured on a 24-vCPU Windows workstation, release build, local SSD:

```text
benchmark               ops/sec       unit      MiB/s    p50 ms    p99 ms  note
------------------------------------------------------------------------------------------
codec.encode          3,469,542     points       33.6     0.575     0.647  deflate, 19.8 KiB per batch
codec.decode          1,627,862     points       15.7     1.228     1.278  inflate + 12 columns
wal.append            7,746,984     points      582.8     0.250     0.317  154.1 KiB per record, buffered
store.write           1,007,742     points        9.7     1.847     3.936  partition + encode + rename, no fsync
pipeline.e2e            583,592     points        5.6     3.311     6.079  queue -> WAL -> blocks, flush barrier per batch
```

Reading it:

* `wal.append` is not the bottleneck — it is a buffered write plus a CRC, and it
  sustains ~7.7M points/s.
* `codec.encode` at 3.5M points/s is the real CPU cost of the ingest path.
* `pipeline.e2e` (584k points/s) is slower than the HTTP benchmark because it
  pays a full flush barrier per 2000-point batch, i.e. it measures worst-case
  durability, not steady state.
* `store.write` reaches ~1M points/s; its p99 follows filesystem rename latency,
  and that cost is amortised over 8192-point batches in production.

### HTTP load test

The simplest reproducible run — it starts a service in the same process, keeps
it honest with `--verify` (flush, then compare accepted vs persisted), and shuts
down cleanly:

```bash
cargo run --release --bin tlbench -- --spawn --duration 5s --workers 8 --points 100 --verify
```

```text
tlbench: 8 workers x 100 metric points/request for 5.0s against http://127.0.0.1:58153

  wall time      5.00 s
  requests       65,735  (13,145 req/s)
  events         6,573,500  (1,314,450 events/s)
  payload        1.0 GiB  (206.4 MiB/s)
  latency        p50 0.49 ms   p95 1.41 ms   p99 1.88 ms   max 4.14 ms
  status         2xx 65,735   429 0   4xx 0   5xx 0   transport errors 0
  verified       6,573,500 points in blocks (delta 0)
```

Against an already running service:

```bash
cargo run --release --bin tlbench -- --url http://127.0.0.1:8080 \
  --workload span --workers 16 --points 200 --duration 10s --verify --json
```

Workloads: `metric`, `log`, `span`. `--json` emits the same numbers as a single
object, for CI trend tracking.

### Method

* Payloads are generated once per worker before the timer starts, so JSON
  encoding is not part of the measured loop.
* Each worker keeps a pooled keep-alive connection (`ureq` agent), matching how a
  real agent behaves.
* `--verify` is the important flag: through the run the service reports accepted
  points, and afterwards `tlbench` flushes and reads `store.points`. The delta
  must be zero. Throughput without that check is just a number.
* Latency percentiles are per HTTP request, not per point.

### Caveats

* These numbers are a single node with a local disk. Network, TLS termination,
  multi-tenant cardinality and larger attribute payloads all move them.
* The synthetic metrics compress extremely well (~10 bytes/point stored). Logs
  with unique messages and real span attributes are far less compressible; the
  stage benchmark shows the codec cost directly rather than hiding it.
* `--spawn` runs the load generator and the service in one process, so they
  share CPU. That is a fair single-box result, not a claim about a dedicated
  server.

## Operations

### What to watch

| Signal | Meaning | Action |
|---|---|---|
| `telemetryd_pipeline_queue_depth` near `queue_capacity` | the flusher cannot keep up | check disk latency first; raise `queue_size` only with RAM headroom |
| `telemetryd_ingest_rejected_total{reason="busy"}` rising | sustained overload | scale out or lower per-client rates |
| `telemetryd_ingest_rejected_total{reason="rate_limited"}` | a tenant over quota | expected for the strict config |
| `telemetryd_wal_sync_duration_seconds` p99 | fsync latency | move to a faster disk; consider `sync_mode = none` if data loss is acceptable |
| `telemetryd_storage_blocks_total` growing unexpectedly fast | cardinality explosion or retention off | check `retention_hours` and tenant labels |
| `telemetryd_flush_errors_total` | block write failures | check disk space and permissions; points remain in the WAL |

### Retention and disk

Blocks older than `storage.retention_hours` are deleted by the maintenance
thread once a minute. Deleting is whole-block only, so files never shrink.

A rough capacity number from the benchmark: synthetic metrics store at about
10 bytes/point after deflate, including the block header. Real logs and spans
land higher — measure your own data with `/v1/stats`:

```
stored_bytes_per_point = store.bytes / store.points
```

### Backup

After a flush, the `blocks/` directory (block files plus `index.jsonl`) is the
complete dataset. Copy it with the service stopped, or copy it live and rely on
the self-healing index scan (a block copied without its index line is adopted at
next start; an index line without a block is dropped).

The WAL only needs to be backed up if you cannot tolerate losing the
`sync_interval_ms` window.

### Sizing starting points

| Target | Configuration |
|---|---|
| single agent, < 50k points/s | defaults, `storage.fsync = true` if you care about block-level durability |
| a few hundred thousand points/s | defaults; raise `pipeline.queue_size` to 65536 and `http.threads` to cores |
| bursty, latency-sensitive | `wal.sync_mode = "always"` only if required; otherwise keep `interval` at 50 ms |
| maximum raw throughput, disposable data | `--no-wal` |

## Troubleshooting

| Symptom | Cause | Fix |
|---|---|---|
| `503` with `queue unavailable: Busy` | ingest faster than blocks can be written | inspect disk latency; scale out; increase `queue_size` |
| `429` | per-tenant rate limit | raise `rate_limit.events_per_second` or slow the producer |
| `413 body exceeds ...` | `limits.max_body_bytes` | send smaller batches or raise the limit |
| `400 invalid JSON: ...` | malformed body / wrong content type | send `application/json`; check the envelope shape |
| query returns nothing but ingest said 202 | batch not flushed yet (default 200 ms) | `POST /v1/flush`, or query a wider `range` |
| startup error `wal: corrupt record ... (not the active segment)` | real damage in an old segment | restore from backup; the active tail is the only auto-repaired part |
| `bind 127.0.0.1:8080: address in use` | another process holds the port | `--listen 127.0.0.1:8081` or stop the other process |
| Windows cannot replace `telemetryd.exe` during `cargo build` | a running instance holds the file | stop the service first |
| queries get slower as data grows | full scan of matched blocks | narrow `range`, add `name`/`kind`, or lower retention |

## Design limits

This is a deliberate single-node design, not a distributed system. Knowing the
boundaries is part of using it well:

* **No replication.** One process owns one data directory. Durability is single
  disk plus WAL.
* **At-least-once replay.** A crash between writing a block and advancing
  `checkpoint.seq` re-writes those points on restart. Deduplicate downstream on
  `(tenant, kind, name, ts, span_id)` if it matters.
* **Reads see flushed data.** There is no in-memory memtable query path; the
  freshness window is `pipeline.flush_interval_ms` (or an explicit
  `POST /v1/flush`).
* **No OTLP/gRPC.** The wire format is JSON. Protobuf would be a smaller change
  to the decoder than to the pipeline, but it is not implemented.
* **No TLS and no per-tenant authorization.** API keys map to tenants; anything
  finer belongs in a proxy.
* **Queries scan matched blocks.** The index prunes by tenant, kind and time, but
  there is no per-series index, so a query spanning the whole retention window
  over one tenant reads every block for that tenant.
* **No compaction or merge.** Blocks are immutable; many small blocks mean more
  index lines and more files to open per query.
* **Windows path length.** Partition directories are short by design
  (`tenant=…/kind=…/hour=…`), but deeply nested `data_dir` values can still
  approach the legacy limit.

## License

MIT. See [LICENSE](LICENSE).
