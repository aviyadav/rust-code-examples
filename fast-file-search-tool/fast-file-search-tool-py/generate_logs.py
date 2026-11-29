#!/usr/bin/env python3
"""
Generate random log records as JSON and write them into a `logs/` folder.

Modes
-----
  multi   (default) one .json file per log record  -> N files
  jsonl             one file, one JSON object per line
  single            one file containing a JSON array

Examples
--------
  python generate_logs.py 100
  python generate_logs.py 5000 --mode jsonl --seed 42
  python generate_logs.py 250 -o logs --mode single --indent 2 --hours 6
"""

from __future__ import annotations

import argparse
import json
import random
import uuid
from collections import Counter
from datetime import datetime, timedelta, timezone
from pathlib import Path

# --------------------------------------------------------------------------- #
# Vocabulary used to fake realistic log data
# --------------------------------------------------------------------------- #
LEVELS = ("DEBUG", "INFO", "WARNING", "ERROR", "CRITICAL")
LEVEL_WEIGHTS = (12, 55, 18, 12, 3)

SERVICES = (
    "auth-service", "api-gateway", "orders-service", "payments-service",
    "inventory-service", "notification-service", "search-service",
)
MODULES = ("handlers", "repository", "client", "worker", "middleware", "cache")
HOSTS = tuple(f"app-node-{i:02d}" for i in range(1, 6))

ENDPOINTS = (
    ("GET", "/api/v1/users"),
    ("GET", "/api/v1/orders/{id}"),
    ("POST", "/api/v1/orders"),
    ("POST", "/api/v1/auth/login"),
    ("GET", "/api/v1/products"),
    ("PUT", "/api/v1/users/{id}"),
    ("DELETE", "/api/v1/cart/{id}"),
    ("GET", "/health"),
)

STATUS_BY_LEVEL = {
    "DEBUG": (200, 200, 204),
    "INFO": (200, 200, 201, 204),
    "WARNING": (200, 301, 404, 429),
    "ERROR": (400, 401, 403, 404, 500, 502),
    "CRITICAL": (500, 503),
}

MESSAGES = {
    "DEBUG": (
        "Cache lookup for key '{cache_key}' -> {cache_hit}",
        "Entering handler {method} {path}",
        "DB query finished in {duration_ms} ms (rows={rows})",
        "Request payload size {bytes} bytes",
    ),
    "INFO": (
        "User {user_id} logged in from {ip}",
        "{method} {path} completed with {status} in {duration_ms} ms",
        "Order {order_id} created for user {user_id}",
        "Payment of {amount} {currency} captured for order {order_id}",
        "Service {service} listening on port {port}",
        "Scheduled job '{job}' finished in {duration_ms} ms",
    ),
    "WARNING": (
        "Slow request: {method} {path} took {duration_ms} ms (threshold 500 ms)",
        "Rate limit approaching for client {ip} ({requests}/1000)",
        "Retrying upstream call to {service} (attempt {attempt}/3)",
        "Deprecated endpoint {path} called by user {user_id}",
        "Connection pool at {pool_pct}% capacity",
    ),
    "ERROR": (
        "Failed to process order {order_id}: {exception}",
        "{method} {path} returned {status} for user {user_id}",
        "Upstream {service} unreachable: {exception}",
        "Database write failed after {attempt} attempts: {exception}",
    ),
    "CRITICAL": (
        "Service {service} unavailable: {exception}",
        "Out of memory: worker {pid} killed by kernel",
        "Data integrity check failed for table '{table}'",
        "Circuit breaker OPEN for {service}; failing fast",
    ),
    "FATAL": (
        "System crash: {exception}",
        "Kernel panic on worker {pid}",
    )
}

EXCEPTIONS = (
    "ConnectionResetError: peer closed connection",
    "TimeoutError: upstream did not respond within 3000 ms",
    "OperationalError: too many database connections",
    "ValueError: invalid literal for int()",
    "PermissionError: token lacks scope 'orders:write'",
    "ConnectionError: redis connection refused",
)


# --------------------------------------------------------------------------- #
# Record generation
# --------------------------------------------------------------------------- #
def _random_ip(rng: random.Random) -> str:
    if rng.random() < 0.3:  # internal traffic
        return f"10.0.{rng.randint(0, 255)}.{rng.randint(1, 254)}"
    return f"{rng.randint(11, 223)}.{rng.randint(0, 255)}.{rng.randint(0, 255)}.{rng.randint(1, 254)}"


def build_record(ts: datetime, rng: random.Random) -> dict:
    """Create one fake log entry as a plain dict (JSON-serializable)."""
    level = rng.choices(LEVELS, weights=LEVEL_WEIGHTS)[0]
    service = rng.choice(SERVICES)
    method, path = rng.choice(ENDPOINTS)
    path = path.replace("{id}", str(rng.randint(1000, 9999)))
    pid = rng.randint(1000, 32000)

    duration_ms = round(rng.lognormvariate(3.6, 0.9), 1)  # long-tailed latency
    if level in ("WARNING", "ERROR", "CRITICAL"):
        duration_ms = round(duration_ms * rng.uniform(2, 8), 1)

    ctx = {
        "service": service,
        "method": method,
        "path": path,
        "status": rng.choice(STATUS_BY_LEVEL[level]),
        "duration_ms": duration_ms,
        "ip": _random_ip(rng),
        "user_id": f"u_{rng.randint(10000, 99999)}",
        "order_id": f"ord_{rng.randint(100000, 999999)}",
        "cache_key": f"{rng.choice(('user', 'product', 'session'))}:{rng.randint(1, 9999)}",
        "cache_hit": rng.choice(("HIT", "MISS")),
        "rows": rng.randint(0, 500),
        "bytes": rng.randint(64, 65536),
        "amount": f"{rng.uniform(5, 999):.2f}",
        "currency": rng.choice(("USD", "EUR", "GBP", "PLN")),
        "port": rng.choice((8080, 8000, 3000, 5000)),
        "job": rng.choice(("cleanup-sessions", "reindex-products", "send-digest", "sync-inventory")),
        "requests": rng.randint(800, 999),
        "attempt": rng.randint(1, 3),
        "pool_pct": rng.randint(80, 99),
        "table": rng.choice(("orders", "users", "payments", "inventory")),
        "pid": pid,
        "exception": rng.choice(EXCEPTIONS),
    }

    record = {
        "timestamp": ts.isoformat(timespec="milliseconds").replace("+00:00", "Z"),
        "level": level,
        "service": service,
        "env": rng.choices(("prod", "staging", "dev"), weights=(80, 15, 5))[0],
        "host": rng.choice(HOSTS),
        "logger": f"{service}.{rng.choice(MODULES)}",
        "message": rng.choice(MESSAGES[level]).format(**ctx),
        "trace_id": uuid.UUID(int=rng.getrandbits(128), version=4).hex,
        "span_id": f"{rng.getrandbits(64):016x}",
        "user_id": ctx["user_id"],
        "request": {
            "method": method,
            "path": path,
            "status": ctx["status"],
            "duration_ms": duration_ms,
            "client_ip": ctx["ip"],
        },
        "process": {"pid": pid, "thread": f"worker-{rng.randint(1, 16)}"},
    }

    if level in ("ERROR", "CRITICAL") and rng.random() < 0.8:
        exc_type, _, exc_msg = ctx["exception"].partition(": ")
        pkg = service.replace("-", "_")
        record["error"] = {
            "type": exc_type,
            "message": exc_msg,
            "stack_trace": [
                f'  File "/app/{pkg}/handlers.py", line {rng.randint(20, 400)}, in handle_request',
                f'  File "/app/{pkg}/repository.py", line {rng.randint(20, 400)}, in execute',
                f"{exc_type}: {exc_msg}",
            ],
        }
    return record


def generate_records(count: int, hours: float, rng: random.Random) -> list[dict]:
    """`count` records with timestamps spread over the last `hours`, sorted ascending."""
    now = datetime.now(timezone.utc)
    window = hours * 3600.0
    start = now - timedelta(seconds=window)
    offsets = sorted(rng.uniform(0.0, window) for _ in range(count))
    return [build_record(start + timedelta(seconds=off), rng) for off in offsets]


# --------------------------------------------------------------------------- #
# Writing
# --------------------------------------------------------------------------- #
def unique_path(path: Path) -> Path:
    """Never overwrite an existing file: foo.json -> foo_1.json -> foo_2.json ..."""
    if not path.exists():
        return path
    i = 1
    while True:
        candidate = path.with_name(f"{path.stem}_{i}{path.suffix}")
        if not candidate.exists():
            return candidate
        i += 1


def dumps(record, indent: int | None) -> str:
    return json.dumps(record, ensure_ascii=False, indent=indent)


def write_multi(records, out_dir: Path, prefix: str, stamp: str, indent) -> list[Path]:
    written = []
    for i, rec in enumerate(records, start=1):
        path = unique_path(out_dir / f"{prefix}_{stamp}_{i:06d}.json")
        path.write_text(dumps(rec, indent if indent is not None else 2) + "\n", encoding="utf-8")
        written.append(path)
    return written


def write_jsonl(records, path: Path) -> None:
    with path.open("w", encoding="utf-8") as fh:
        for rec in records:
            fh.write(dumps(rec, None) + "\n")  # one compact object per line


def write_single(records, path: Path, indent) -> None:
    path.write_text(dumps(records, indent if indent is not None else 2) + "\n", encoding="utf-8")


# --------------------------------------------------------------------------- #
# CLI
# --------------------------------------------------------------------------- #
def positive_int(value: str) -> int:
    n = int(value)
    if n <= 0:
        raise argparse.ArgumentTypeError("must be a positive integer")
    return n


def main() -> None:
    parser = argparse.ArgumentParser(
        description="Generate random JSON logs into a folder (standard library only).",
        formatter_class=argparse.ArgumentDefaultsHelpFormatter,
    )
    parser.add_argument("count", type=positive_int, help="number of log records to generate")
    parser.add_argument("-o", "--output-dir", type=Path, default=Path("logs"), help="target folder")
    parser.add_argument("-m", "--mode", choices=("multi", "jsonl", "single"), default="multi",
                        help="multi = one file per log, jsonl = one line-delimited file, "
                             "single = one JSON array file")
    parser.add_argument("--prefix", default="log", help="filename prefix")
    parser.add_argument("--seed", type=int, default=None, help="seed for reproducible output")
    parser.add_argument("--hours", type=float, default=24.0,
                        help="spread timestamps over the last N hours")
    parser.add_argument("--indent", type=int, default=None,
                        help="pretty-print indent (ignored in jsonl mode)")
    args = parser.parse_args()

    if args.hours <= 0:
        parser.error("--hours must be greater than 0")

    rng = random.Random(args.seed)
    args.output_dir.mkdir(parents=True, exist_ok=True)

    records = generate_records(args.count, args.hours, rng)
    stamp = datetime.now(timezone.utc).strftime("%Y%m%dT%H%M%S")

    if args.mode == "multi":
        paths = write_multi(records, args.output_dir, args.prefix, stamp, args.indent)
        target = f"{args.output_dir}/ ({len(paths)} files, first: {paths[0].name})"
    else:
        ext = ".jsonl" if args.mode == "jsonl" else ".json"
        path = unique_path(args.output_dir / f"{args.prefix}_{stamp}{ext}")
        if args.mode == "jsonl":
            write_jsonl(records, path)
        else:
            write_single(records, path, args.indent)
        target = str(path)

    breakdown = Counter(r["level"] for r in records)
    summary = ", ".join(f"{lvl}={breakdown.get(lvl, 0)}" for lvl in LEVELS)
    print(f"Wrote {len(records)} log records -> {target}")
    print(f"Levels: {summary}")


if __name__ == "__main__":
    main()