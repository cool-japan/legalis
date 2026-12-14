# legalis-net

The TLS-correct HTTP client for Legalis-RS integrations.

The workspace builds `reqwest` with its `rustls-no-provider` feature, so no C
crypto library (aws-lc, ring, OpenSSL) is linked. A plain
`reqwest::Client::new()` then panics with "No rustls crypto provider is
configured". `legalis-net` is the one place that builds HTTP clients
correctly:

- each client gets a preconfigured `rustls::ClientConfig` built on the Pure
  Rust crypto provider `oxitls-rustcrypto-provider`, safe default protocol
  versions (TLS 1.2 and 1.3) and the Mozilla root certificates from
  `webpki-roots`, with full certificate verification;
- defaults: user agent `legalis-net/<version>`, connect timeout 10 s, total
  timeout 120 s (configurable or removable), at most 10 redirects;
- private CAs can be trusted in addition to (or instead of) the public roots,
  from PEM or DER;
- the proxy environment variables (`HTTP_PROXY`, `HTTPS_PROXY`, `ALL_PROXY`,
  `NO_PROXY`) are honoured by default; `HttpClientOptions::no_proxy()`
  connects directly;
- building a client never reads or changes the process-wide rustls provider.

The trust settings live in the protocol-neutral `TlsOptions`, which non-HTTP
TLS clients (SMTP, LDAP, database drivers, ...) use directly:

```rust
// No HTTP ALPN identifiers are advertised; pass your protocol's, or none.
let config = legalis_net::TlsOptions::new()
    .add_root_certificates_pem(&ca_pem)?
    .client_config(&[])?;
```

`legalis_net::http::rustls_client_config()` is the HTTP-flavoured
configuration (ALPN `http/1.1`, plus `h2` with the `http2` feature).

## Usage

```rust
use std::time::Duration;

// Default client.
let client = legalis_net::client()?;

// Custom options and a private CA.
let ca_pem = std::fs::read("internal-ca.pem")?;
let internal = legalis_net::HttpClientOptions::new()
    .timeout(Duration::from_secs(30))
    .add_root_certificates_pem(&ca_pem)?
    .build()?;
```

`client_builder()` and `HttpClientOptions::client_builder()` return a
`reqwest::ClientBuilder` for further settings. Because the TLS configuration
is handed to reqwest preconfigured, reqwest's own TLS settings on that builder
(`add_root_certificate`, `tls_version_min`, ...) have no effect; configure
roots through `HttpClientOptions`.

Code that builds its own rustls or reqwest clients (for example the
OpenTelemetry OTLP exporter) should call
`legalis_net::install_default_crypto_provider()` once at start-up. It is
idempotent and keeps a provider that is already installed.

`is_certificate_error(&err)` tells whether a request failed because the
server certificate did not verify (unknown issuer, expired, wrong name,
revoked, none presented).

The builder returned by `client_builder()` ignores reqwest's
`danger_accept_invalid_certs` / `danger_accept_invalid_hostnames`: the
preconfigured rustls configuration always verifies; the test suite pins
this.

## Features

- `http2`: enable reqwest's HTTP/2 support and offer `h2` via ALPN in addition
  to `http/1.1`. Off by default.

## Dependencies

`cargo tree -p legalis-net -e normal,build --target all` contains no `ring`,
`aws-lc-*`, `openssl*` or `cc`. reqwest 0.13's rustls backend always depends
on `rustls-platform-verifier`, which brings `security-framework-sys` and
`core-foundation-sys` (Apple targets) and `jni-sys` (Android); these link
system libraries but compile no C, and `legalis-net` does not use the platform
verifier.

License: Apache-2.0. Part of [Legalis-RS](https://github.com/cool-japan/legalis).
