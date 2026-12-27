# Deployment & Production Guide

This guide covers containerizing, deploying, and productionizing this Axum + SQLx REST API. It is written against the current repository layout and configuration.

## Contents

1. [Application configuration reference](#1-application-configuration-reference)
2. [Containerize with Docker](#2-containerize-with-docker)
3. [Run locally with Docker Compose](#3-run-locally-with-docker-compose)
4. [Deploy to Kubernetes](#4-deploy-to-kubernetes)
5. [Performance optimization and benchmarking](#5-performance-optimization-and-benchmarking)
6. [Production best practices checklist](#6-production-best-practices-checklist)
7. [CI/CD pipeline](#7-cicd-pipeline)
8. [Pre-deployment checklist](#8-pre-deployment-checklist)

---

## 1. Application configuration reference

### Environment variables

| Variable             | Required | Default   | Notes                                              |
| -------------------- | -------- | --------- | -------------------------------------------------- |
| `DATABASE_URL`       | Yes      | —         | PostgreSQL connection string. Store as a secret.   |
| `APP_HOST`           | No       | `0.0.0.0` | Bind address. Use `0.0.0.0` inside containers.     |
| `APP_PORT`           | No       | `3000`    | Listen port; keep in sync with container port.     |
| `DB_MAX_CONNECTIONS` | No       | `20`      | Max connections in the SQLx pool (see `src/db.rs`). |
| `RUST_LOG`           | No       | `info`    | Tracing filter, e.g. `info`, `debug`, `my_crate=debug`. |

The application loads these from the process environment, or from a `.env` file in the working directory when present.

### Endpoints

| Endpoint         | Purpose                                              |
| ---------------- | ---------------------------------------------------- |
| `/api/health`    | Process liveness check; currently returns `200 OK` without touching the database. |
| `/api/ready`     | Readiness check that verifies the database. **Not implemented yet** — see [Kubernetes probes](#kubernetes-probes). |

### Built-in production controls

Already implemented in this codebase:

- CORS middleware (`src/middleware.rs`) — origin `https://example.com`, methods `GET`/`POST`/`PUT`/`DELETE`, `Content-Type` header.
- Request body size limit of 1 MiB (`DefaultBodyLimit`).
- Structured logging via `tracing` and `tracing-subscriber` (`RUST_LOG` filter).
- Database connection pool with timeouts (`src/db.rs`): 1–20 connections, 5s acquire timeout, 10m idle, 30m max lifetime.
- Graceful shutdown on `Ctrl+C` — see [Graceful termination](#graceful-termination) for the Kubernetes gap.
- Shared `reqwest::Client` and `blocking::run_blocking` helper for outbound HTTP and CPU-bound work.

---

## 2. Containerize with Docker

A multi-stage build keeps the runtime image small: compile in the Rust image, ship only the binary and CA certificates.

> Note: the package/binary name is `high-performance-rest-apis-with-axum`, so the compiled artifact is `target/release/high-performance-rest-apis-with-axum`. The examples copy it to `/app/rust-api` inside the image.

### Dockerfile

```dockerfile
# syntax=docker/dockerfile:1

# ---- Build stage ----
FROM rust:1-slim-bookworm AS builder

WORKDIR /app

COPY Cargo.toml Cargo.lock ./
COPY src ./src
RUN cargo build --release --locked

# ---- Runtime stage ----
FROM debian:bookworm-slim

RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --system --uid 10001 --create-home appuser

WORKDIR /app

COPY --from=builder --chown=appuser:appuser \
    /app/target/release/high-performance-rest-apis-with-axum \
    /app/rust-api

USER appuser

EXPOSE 3000

CMD ["/app/rust-api"]
```

Notes:

- The app uses runtime `sqlx::query_as` calls, not compile-time `query!` macros, so no `DATABASE_URL` is required during `docker build`.
- The second stage only needs `ca-certificates` for outbound TLS (e.g. HTTPS via the shared `reqwest::Client`). If you link other native libraries, verify they are present in the runtime image.
- **For production:** pin the base images to an exact version/digest, run as a non-root user (shown above), scan images (e.g. `trivy`, `docker scout`), and use `--locked` for reproducible builds.

### .dockerignore

Keep the build context small:

```gitignore
target/
.git/
.gitignore
.env
*.md
```

### Build the image

```sh
docker build -t rust-api:1.0 .
```

For better layer caching, you can pre-fetch dependencies in a separate layer (e.g. `cargo-chef`), since copying `src/` invalidates the dependency build layer on every source change.

### Run the container

```sh
docker run -d \
  --name rust-api \
  -p 3000:3000 \
  -e DATABASE_URL="postgres://postgres:password@host.docker.internal:5432/rust_api" \
  -e APP_HOST="0.0.0.0" \
  -e APP_PORT="3000" \
  rust-api:1.0
```

- On Linux, `host.docker.internal` may require `--add-host=host.docker.internal:host-gateway`, or use a user-defined Docker network.
- **Never pass production credentials on the command line** — they end up in shell history and inspect output. Use an orchestrator secret store, a Docker secret, or an `--env-file` with restricted permissions.

---

## 3. Run locally with Docker Compose

For a production-like local stack with PostgreSQL:

```yaml
services:
  api:
    build: .
    image: rust-api:1.0
    ports:
      - "3000:3000"
    environment:
      DATABASE_URL: postgres://postgres:password@db:5432/rust_api
      APP_HOST: 0.0.0.0
      APP_PORT: "3000"
      DB_MAX_CONNECTIONS: "20"
      RUST_LOG: info
    depends_on:
      db:
        condition: service_healthy

  db:
    image: postgres:16-alpine
    environment:
      POSTGRES_USER: postgres
      POSTGRES_PASSWORD: password
      POSTGRES_DB: rust_api
    healthcheck:
      test: ["CMD-SHELL", "pg_isready -U postgres -d rust_api"]
      interval: 5s
      timeout: 3s
      retries: 10
    volumes:
      - pgdata:/var/lib/postgresql/data

volumes:
  pgdata:
```

Start it with `docker compose up --build`. The credentials above are for local development only; use secrets in real environments.

---

## 4. Deploy to Kubernetes

Kubernetes handles deployment, scaling, service discovery, and rolling updates. The following manifests are a baseline.

### Create the secret

```sh
kubectl create secret generic rust-api-secret \
  --from-literal=database-url='postgres://user:password@postgres:5432/rust_api'
```

Do not commit plaintext secrets to the manifest files.

### `deployment.yaml`

```yaml
apiVersion: apps/v1
kind: Deployment
metadata:
  name: rust-api
  labels:
    app: rust-api
spec:
  replicas: 3
  revisionHistoryLimit: 5
  strategy:
    type: RollingUpdate
    rollingUpdate:
      maxUnavailable: 0
      maxSurge: 1
  selector:
    matchLabels:
      app: rust-api
  template:
    metadata:
      labels:
        app: rust-api
    spec:
      terminationGracePeriodSeconds: 30
      securityContext:
        runAsNonRoot: true
        runAsUser: 10001
        fsGroup: 10001
      containers:
        - name: rust-api
          image: rust-api:1.0
          imagePullPolicy: IfNotPresent
          ports:
            - name: http
              containerPort: 3000
          env:
            - name: APP_HOST
              value: "0.0.0.0"
            - name: APP_PORT
              value: "3000"
            - name: DB_MAX_CONNECTIONS
              value: "10"
            - name: RUST_LOG
              value: "info"
            - name: DATABASE_URL
              valueFrom:
                secretKeyRef:
                  name: rust-api-secret
                  key: database-url
          startupProbe:
            httpGet:
              path: /api/health
              port: http
            periodSeconds: 5
            failureThreshold: 30
          readinessProbe:
            httpGet:
              path: /api/ready
              port: http
            initialDelaySeconds: 5
            periodSeconds: 10
            timeoutSeconds: 2
            failureThreshold: 3
          livenessProbe:
            httpGet:
              path: /api/health
              port: http
            initialDelaySeconds: 10
            periodSeconds: 20
            timeoutSeconds: 2
            failureThreshold: 3
          resources:
            requests:
              cpu: "100m"
              memory: "128Mi"
            limits:
              cpu: "500m"
              memory: "512Mi"
          securityContext:
            allowPrivilegeEscalation: false
            readOnlyRootFilesystem: true
            capabilities:
              drop: ["ALL"]
```

### `service.yaml`

```yaml
apiVersion: v1
kind: Service
metadata:
  name: rust-api
spec:
  selector:
    app: rust-api
  ports:
    - name: http
      port: 80
      targetPort: http
  type: ClusterIP
```

### Deploy and verify

```sh
kubectl apply -f deployment.yaml
kubectl apply -f service.yaml

kubectl get pods
kubectl get services
kubectl logs deployment/rust-api
```

### Kubernetes probes

- **Liveness** (`/api/health`) should only say whether the process is functioning. The current handler always returns `200 OK` and never touches the database, which is correct for liveness: a temporary database outage should not restart every pod.
- **Readiness** (`/api/ready`) is referenced above but **is not implemented in this codebase yet**. Add a handler that checks critical dependencies, e.g.:

```rust
pub async fn readiness_check(
    State(state): State<AppState>,
) -> Result<&'static str, AppError> {
    sqlx::query("SELECT 1")
        .execute(&state.db)
        .await
        .map_err(AppError::Database)?;
    Ok("OK")
}
```

Register it with `.route("/api/ready", get(handlers::readiness_check))`, then rebuild the image.

### Graceful termination

Kubernetes sends `SIGTERM` before killing a pod, but the current `shutdown_signal()` in `src/main.rs` only listens for `Ctrl+C`. Before production, add a `SIGTERM` listener so in-flight requests finish during rollout. On Unix:

```rust
async fn shutdown_signal() {
    let ctrl_c = async {
        tokio::signal::ctrl_c()
            .await
            .expect("failed to install Ctrl+C handler");
    };

    #[cfg(unix)]
    let terminate = async {
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .expect("failed to install SIGTERM handler")
            .recv()
            .await;
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {}
        _ = terminate => {}
    }

    tracing::info!("Shutdown signal received");
}
```

Also make sure `terminationGracePeriodSeconds` is longer than the time needed to drain requests.

### Production Kubernetes considerations

Before going live, configure:

- Readiness, liveness, and (when needed) startup probes.
- Resource requests and limits.
- Secret management (External Secrets, Sealed Secrets, cloud secret manager — not plaintext manifests).
- Rolling updates with `maxUnavailable: 0`.
- Graceful termination (see above).
- **Database connection budget:** total connections across all pods should stay below PostgreSQL's `max_connections`. With 3 replicas and `DB_MAX_CONNECTIONS=10`, budget ~30+ connections plus headroom for migrations/admin.
- Network policies restricting ingress to the API and egress to the database.
- Non-root containers, read-only root filesystem, dropped capabilities (shown above).
- `HorizontalPodAutoscaler` when load-based scaling is needed — remember each new replica opens new DB connections.

---

## 5. Performance optimization and benchmarking

Building an API in Rust does not automatically guarantee high performance. Measure before optimizing.

### Tools

| Tool              | Purpose                         |
| ----------------- | ------------------------------- |
| `wrk`             | HTTP benchmarking               |
| `k6`              | Load testing / scenario testing |
| Prometheus        | Metrics collection              |
| Grafana           | Performance visualization       |
| `perf`            | Linux CPU profiling             |
| `cargo flamegraph`| CPU profiling / flame graphs    |

### Metrics to measure

- Requests per second
- P50, P95, and P99 latency
- CPU utilization and memory consumption
- Database connection pool usage
- Error rate

Always compare results under identical workloads and infrastructure, e.g.:

```sh
wrk -t4 -c100 -d30s http://localhost:3000/api/users?limit=20
```

Seed the database first so pagination and query costs are realistic.

### Likely wins in this codebase

- **Database indexes:** the list query orders by `created_at DESC, id DESC`; add a matching composite index (e.g. `CREATE INDEX users_created_at_id_idx ON users (created_at DESC, id DESC)`) and verify with `EXPLAIN ANALYZE`. The `email` uniqueness constraint already provides an index for conflict checks.
- **Pagination:** offset pagination (`LIMIT/OFFSET`) gets slower for deep pages and can skip/duplicate rows under concurrent writes; consider keyset/cursor pagination for large datasets.
- **Connection pool:** tune `DB_MAX_CONNECTIONS` against database capacity and replica count. The current 5s acquire timeout fails fast if the pool is saturated rather than queueing indefinitely.
- **Payload limits:** the 1 MiB body limit and CORS middleware are already configured; ensure any reverse proxy (ingress/LB) has compatible limits and timeouts.
- **Profiling:** use `cargo flamegraph` or `perf` for CPU hotspots, and SQLx query logging/metrics to find slow queries.

The most important optimization is often not a language-level change. It may be a database index, query improvement, cache strategy, or network architecture adjustment.

---

## 6. Production best practices checklist

### Database

- [ ] Use migrations (e.g. `sqlx migrate`) instead of ad-hoc schema changes.
- [x] Use parameterized SQL (all queries in `src/handlers.rs` bind parameters).
- [x] Configure connection pools (`src/db.rs`).
- [ ] Add indexes for frequently queried columns (see benchmark section).
- [ ] Define transaction boundaries for multi-step operations.
- [x] Handle database errors consistently (`AppError` in `src/error.rs`; unique violations map to `409 Conflict`, internal details are not leaked).

### Security

- [ ] Validate all incoming requests (current validation only trims `name`/`email` and rejects empties).
- [ ] Implement authentication and authorization.
- [x] Keep secrets out of the repository; inject `DATABASE_URL` via environment/secret store.
- [x] Apply request-size limits (1 MiB `DefaultBodyLimit`).
- [ ] Configure CORS correctly — the allowed origin is currently hardcoded to `https://example.com` in `src/middleware.rs`; make it configurable per environment.
- [x] Avoid exposing internal errors (database errors return a generic `500` message).
- [ ] Audit dependencies regularly:
  - `cargo audit` — checks dependencies against known security advisories.
  - `cargo clippy` — additional linting and suggestions.

### Observability

- [x] Use structured logging (`tracing` fields across handlers, errors, startup).
- [ ] Add request correlation IDs (e.g. `tower-http` `RequestIdLayer` + propagation).
- [ ] Expose application metrics (Prometheus via `axum-prometheus` or `metrics`).
- [ ] Track request latency and database connection pool metrics.
- [ ] Integrate distributed tracing (OpenTelemetry export) when calling other services.

### Reliability

- [ ] Implement graceful shutdown for `SIGTERM` (currently only `Ctrl+C`).
- [ ] Configure server/request timeouts (client timeouts exist for outbound HTTP: 5s connect, 10s total; no inbound request timeout yet).
- [ ] Configure database/HTTP retry policies carefully where appropriate.
- [ ] Use idempotency for operations that may be retried (e.g. `POST /api/users` currently always inserts).
- [ ] Avoid unbounded queues in background work.
- [ ] Test failure scenarios (database down, pool exhaustion, oversized payloads, slow clients).
- [ ] Add readiness endpoint (`/api/ready`) that checks the database; keep liveness dependency-free.

---

## 7. CI/CD pipeline

Automate build and quality checks on every push/PR:

```sh
cargo fmt --check
cargo clippy -- -D warnings
cargo test
cargo build --release --locked
```

Notes:

- `cargo clippy -- -D warnings` currently fails on the pre-existing unused `post` import in `src/main.rs`; remove it before enforcing `-D warnings`.
- Run the container build and image scan in CI as well (e.g. `docker build`, `trivy image rust-api:1.0`).
- A minimal GitHub Actions job can simply run the four commands above against the toolchain, then build/push the image to your registry and deploy with `kubectl apply` or GitOps (Argo CD / Flux).

---

## 8. Pre-deployment checklist

- [ ] `DATABASE_URL` stored in a secret manager, not in command history or manifests.
- [ ] Pinned Docker base images; non-root runtime user enabled.
- [ ] Readiness endpoint implemented and wired to `/api/ready`.
- [ ] `SIGTERM` graceful shutdown implemented.
- [ ] CORS allowed origin configurable and set for the target environment.
- [ ] Database migrations applied; indexes verified with `EXPLAIN ANALYZE`.
- [ ] Total pool connections across replicas fits PostgreSQL `max_connections`.
- [ ] Probes, resource limits, and rolling update strategy configured.
- [ ] Metrics/alerting and log aggregation in place.
- [ ] `cargo fmt --check`, `cargo clippy -- -D warnings`, `cargo test`, `cargo build --release --locked` all pass in CI.
- [ ] `cargo audit` clean.

---

## Conclusion

Rust with Axum and Tokio provides a capable foundation for modern asynchronous REST APIs: performance, memory safety, and strong compile-time guarantees. This project already covers the core building blocks — CRUD endpoints, pooled SQLx access to PostgreSQL, consistent errors, middleware and security controls (CORS, body limits), structured logging, and the `spawn_blocking`/shared-client patterns needed for production workloads.

Deployment is not the end of the work: containerize consistently, use orchestrator probes and secrets, measure and tune based on real data, and close the remaining production gaps listed above before serving traffic.
