# legalis-api

REST API server for Legalis-RS.

## Overview

`legalis-api` provides a production-ready REST API server built with Axum for managing and evaluating legal statutes programmatically.

## Features

- **REST API**: Full CRUD operations for statutes
- **Verification Endpoints**: Validate statute consistency
- **Evaluation Endpoints**: Check eligibility for entities
- **Health Checks**: Kubernetes-ready health endpoints
- **OpenAPI Compatible**: Standard REST conventions
- **Response Compression**: gzip / deflate with RFC 9110 `Accept-Encoding` negotiation, built on the Pure Rust `oxiarc-http` codecs; streamed bodies stay streamed, Server-Sent Events and WebSocket upgrades are never touched
- **GraphQL** (optional `graphql` feature): `POST /graphql` and `GET /graphql/playground`

## Endpoints

### Statutes

| Method | Path | Description |
|--------|------|-------------|
| `GET` | `/api/v1/statutes` | List all statutes |
| `GET` | `/api/v1/statutes/:id` | Get statute by ID |
| `POST` | `/api/v1/statutes` | Create new statute |
| `PUT` | `/api/v1/statutes/:id` | Update statute |
| `DELETE` | `/api/v1/statutes/:id` | Delete statute |

### Verification

| Method | Path | Description |
|--------|------|-------------|
| `POST` | `/api/v1/verify` | Verify statute(s) |
| `POST` | `/api/v1/verify/:id` | Verify specific statute |

### Evaluation

| Method | Path | Description |
|--------|------|-------------|
| `POST` | `/api/v1/evaluate` | Evaluate entity against statutes |
| `POST` | `/api/v1/evaluate/:id` | Evaluate against specific statute |

### Health

| Method | Path | Description |
|--------|------|-------------|
| `GET` | `/health` | Health check |
| `GET` | `/ready` | Readiness check |

## Usage

### As Library

```rust
use legalis_api::{create_router, AppState};
use std::sync::Arc;

#[tokio::main]
async fn main() {
    let state = Arc::new(AppState::new());
    let app = create_router(state);

    let listener = tokio::net::TcpListener::bind("0.0.0.0:3000").await.unwrap();
    axum::serve(listener, app).await.unwrap();
}
```

### Via CLI

```bash
# Start API server
legalis serve --host 0.0.0.0 --port 3000
```

### API Examples

```bash
# Create a statute
curl -X POST http://localhost:3000/api/v1/statutes \
  -H "Content-Type: application/json" \
  -d '{"id": "adult-rights", "title": "Adult Rights", ...}'

# Verify all statutes
curl -X POST http://localhost:3000/api/v1/verify

# Evaluate an entity
curl -X POST http://localhost:3000/api/v1/evaluate \
  -H "Content-Type: application/json" \
  -d '{"entity": {"age": 25, "income": 50000}}'
```

## Configuration

| Environment Variable | Default | Description |
|---------------------|---------|-------------|
| `LEGALIS_API_HOST` | `127.0.0.1` | Server bind address |
| `LEGALIS_API_PORT` | `3000` | Server port |
| `LEGALIS_API_LOG_LEVEL` | `info` | Logging level |
| `LEGALIS_API_COMPRESSION` | `true` | Compress responses (gzip / deflate) |
| `LEGALIS_API_COMPRESSION_LEVEL` | `6` | Compression level, `0` to `9` |
| `LEGALIS_API_COMPRESSION_MIN_SIZE` | `1024` | Bodies of known size below this many bytes are sent uncompressed |

The server binary (`legalis-api-server`) reads the compression variables with
`CompressionConfig::from_env()` and refuses to start on an invalid value. As a
library, `create_router(state)` uses the defaults and
`create_router_with_compression(state, config)` takes explicit settings.

Responses are compressed only when the client asks for it (`Accept-Encoding`),
and never when they already carry `Content-Encoding`, are `text/event-stream`,
`101`/`204`/`206`, answers to `HEAD`, images/audio/video/archives/PDF, or
smaller than the threshold. Compressed responses carry `Vary: Accept-Encoding`.

## Cargo Features

The following features are available:

- **grpc** (enabled by default): gRPC API server with reflection and health checking. The protobuf code is generated at build time by the Pure Rust `protox` compiler; no `protoc` binary is needed
- **graphql**: GraphQL endpoint (`POST /graphql`, `GET /graphql/playground`) and the `graphql`, `dataloader`, `live_queries`, `persisted_queries` and `query_batch` modules. Off by default, because `async-graphql` compiles C and assembly (`psm` / `stacker`) at build time; without it the server has no GraphQL routes
- **redis-cache**: Redis-based caching support for improved performance
- **oauth2-auth**: OAuth2 authentication and authorization (`OAuth2Manager`). Token and user-info requests go through a `legalis-net` client (Pure Rust TLS, redirects never followed); `OAuth2Manager::with_http_options` takes custom client options such as a private CA or timeouts
- **otel-tracing**: OpenTelemetry tracing integration for observability

Programs that serve the API should call `legalis_api::init_process()` once at
start-up (the bundled `legalis-api-server` does). It installs the Pure Rust
rustls crypto provider process-wide, so that libraries which build their own
TLS or HTTP clients (such as the OpenTelemetry exporters) do not panic.

### Default Build (Includes gRPC)

```bash
cargo build
```

### Minimal Build (No gRPC)

If you don't need the gRPC API and want to reduce dependencies:

```toml
[dependencies]
legalis-api = { version = "0.1", default-features = false }
```

Or build with:
```bash
cargo build --no-default-features
```

### Custom Feature Combination

```toml
[dependencies]
legalis-api = { version = "0.1", default-features = false, features = ["redis-cache", "oauth2-auth"] }
```

### With GraphQL

```toml
[dependencies]
legalis-api = { version = "0.1", features = ["graphql"] }
```

## License

Apache-2.0
