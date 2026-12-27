# High-Performance REST APIs with Axum

A small REST API for managing users, built with [Axum](https://github.com/tokio-rs/axum), [SQLx](https://github.com/launchbadge/sqlx), and PostgreSQL.

## Features

- Full user CRUD (`GET`, `POST`, `PUT`, `DELETE`) with pagination
- PostgreSQL persistence via a configured `sqlx` connection pool (see `src/db.rs`: 1–20 connections by default, 5s acquire timeout, 10m idle timeout, 30m max lifetime)
- Shared, reusable `reqwest::Client` in app state for outbound HTTP calls
- Blocking/CPU-bound work offloaded with `tokio::task::spawn_blocking`
- CORS with a configurable set of allowed origins, methods, and headers
- Request body size limit of **1 MiB** (`1024 * 1024` bytes)
- JSON error responses and graceful shutdown

## Prerequisites

- Rust (edition 2024)
- PostgreSQL
- `curl` (for the examples below)
- `python3` (optional, only for generating the oversized request body)

## Setup

### 1. Create the project and add dependencies

```bash
cargo new high-performance-rest-apis-with-axum
cd high-performance-rest-apis-with-axum
```

To add the dependencies manually:

```bash
cargo add axum
cargo add tokio@1 --features full
cargo add serde@1 --features derive
cargo add serde_json@1
cargo add sqlx@0.8 --features runtime-tokio-rustls,postgres,uuid,chrono,macros
cargo add uuid@1 --features v4,serde
cargo add chrono@0.4 --features serde
cargo add tower-http@0.6 --features cors,trace
cargo add tracing
cargo add tracing-subscriber@0.3 --features env-filter
cargo add dotenvy
cargo add reqwest@0.12 --no-default-features --features json,rustls-tls
cargo add --dev tower@0.5 --features util
```

### 2. Create the database table

```sql
CREATE TABLE IF NOT EXISTS users (
    id UUID PRIMARY KEY,
    name TEXT NOT NULL,
    email TEXT NOT NULL UNIQUE,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);
```

### 3. Configure environment variables

Create a `.env` file in the project root:

```dotenv
DATABASE_URL=postgres://user:password@localhost:5432/rust_api
APP_HOST=0.0.0.0
APP_PORT=3000
```

| Variable       | Required | Default   | Description                    |
| -------------- | -------- | --------- | ------------------------------ |
| `DATABASE_URL` | Yes      | —         | PostgreSQL connection string   |
| `APP_HOST`     | No       | `0.0.0.0` | Interface to bind the server   |
| `APP_PORT`     | No       | `3000`    | Port to listen on              |
| `DB_MAX_CONNECTIONS` | No | `20`    | Maximum size of the connection pool |

## Run

```bash
cargo run
```

The server logs `Server listening on <host>:<port>` once it starts.

## Middleware

The middleware is defined in `src/middleware.rs` and applied to the router in `src/main.rs`:

- **CORS** (`cors_layer`): allows origin `https://example.com`, methods `GET`, `POST`, `PUT`, `DELETE`, and the `Content-Type` header.
- **Request size limit** (`body_limit_layer`): caps request bodies at `1024 * 1024` bytes (`MAX_REQUEST_SIZE`). Requests larger than that are rejected with `413 Payload Too Large`.
- **Tracing** (`TraceLayer`): logs HTTP requests/responses, outermost so it sees all traffic including CORS preflight requests.

## Performance & runtime notes

- **Avoid blocking the async runtime**: request handlers stay fully async (SQLx async pool, Tokio I/O). Blocking or CPU-heavy work should go through `blocking::run_blocking` in `src/blocking.rs`, which delegates to `tokio::task::spawn_blocking` so worker threads are not stalled. Loading `.env` at startup already uses it; use the same helper for future tasks like password hashing or synchronous file I/O.
- **Reuse HTTP clients**: `http_client::create_client` in `src/http_client.rs` builds one `reqwest::Client` at startup with connection pooling and timeouts (5s connect, 10s total, 90s idle timeout, 10 idle connections per host). It is stored in `AppState.http`; clone that handle when making outbound requests instead of creating a new client per request.

## API

Base URL: `http://localhost:3000`

| Method   | Path             | Description                                |
| -------- | ---------------- | ------------------------------------------ |
| `GET`    | `/api/health`    | Health check (`200 OK`, body `OK`)         |
| `POST`   | `/api/users`     | Create a user (`201 Created`)              |
| `GET`    | `/api/users`     | List users, optional `?limit=N` (1–100, default 20) and `?offset=N` (default 0) |
| `GET`    | `/api/users/{id}`| Get a user by UUID                         |
| `PUT`    | `/api/users/{id}`| Update a user                              |
| `DELETE` | `/api/users/{id}`| Delete a user (`204 No Content`)           |

Error responses have the shape:

```json
{
  "success": false,
  "message": "Resource not found"
}
```

## Test

### Create User

```bash
curl -X POST http://localhost:3000/api/users \
  -H "Content-Type: application/json" \
  -d '{"name": "John Doe", "email": "john@example.com"}'
```

Response (`201 Created`):

```text
{
  "id":"34625ed8-ee5b-4560-a696-0a12853575d5",
  "name":"John Doe",
  "email":"john@example.com",
  "created_at":"2026-12-27T21:55:43.561372Z"
}
```

### Retrieve All Users

```bash
curl http://localhost:3000/api/users
```

With pagination:

```bash
curl "http://localhost:3000/api/users?limit=10"
```

Next page:

```bash
curl "http://localhost:3000/api/users?limit=2&offset=0"  # page 1
curl "http://localhost:3000/api/users?limit=2&offset=2"  # page 2
```

### Retrieve a User

```bash
curl http://localhost:3000/api/users/{user-id}
```

### Update a User

```bash
curl -X PUT http://localhost:3000/api/users/{user-id} \
  -H "Content-Type: application/json" \
  -d '{"name": "John Smith", "email": "john.smith@example.com"}'
```

### Delete a User

```bash
curl -X DELETE http://localhost:3000/api/users/{user-id}
```

Expected HTTP status:

```text
204 No Content
```

### Cause the request size limit violation

Generate a valid JSON body larger than 1 MiB and send it to `POST /api/users`:

```bash
python3 -c 'import json; print(json.dumps({"name": "a" * 1048577, "email": "a@b.com"}))' > big.json

curl -i -X POST http://localhost:3000/api/users \
  -H "Content-Type: application/json" \
  --data-binary @big.json
```

Expected HTTP status:

```text
413 Payload Too Large
```

### Run the automated tests

Unit tests cover the request size limit (`413` for oversized bodies), the shared HTTP client, and the blocking-work helper:

```bash
cargo test
```

## Deployment

See [deployment-related.md](deployment-related.md) for the containerization, Kubernetes, benchmarking, and production checklist guide.
