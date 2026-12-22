# legalis-net

Outbound network clients for Legalis-RS integrations, built on a TLS-correct
Pure Rust HTTP stack, and the in-process mock servers their tests run against.

Every operation does the real thing or returns a typed `NetError`; an
integration that is not configured reports `NetError::NotConfigured`, never a
silent success.

The workspace builds `reqwest` with its `rustls-no-provider` feature, so no C
crypto library (aws-lc, ring, OpenSSL) is linked. A plain
`reqwest::Client::new()` then panics with "No rustls crypto provider is
configured". `legalis-net` is the one place that builds HTTP clients
correctly:

- each client gets a preconfigured `rustls::ClientConfig` built on the Pure
  Rust crypto provider `oxitls-rustcrypto-provider` (with this crate's own
  key-exchange groups, the hybrid post-quantum X25519MLKEM768 first), safe
  default protocol versions (TLS 1.2 and 1.3) and the Mozilla root
  certificates from `webpki-roots`, with full certificate verification;
- defaults: user agent `legalis-net/<version>`, connect timeout 10 s, total
  timeout 120 s (configurable or removable), at most 10 redirects for a plain
  `HttpClient` (the clients that carry credentials or signed payloads follow
  none unless asked to; see "Redirects" below);
- a client certificate (mutual TLS) can be presented with
  `TlsOptions::client_identity` / `HttpClientOptions::client_identity`;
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

## Resilient requests (`http::HttpClient`)

```rust
use legalis_net::http::{HttpClient, Request, RetryPolicy};

let client = HttpClient::builder(legalis_net::HttpClientOptions::new())
    .retry_policy(RetryPolicy::new().max_attempts(4))
    .build()?;
let item: serde_json::Value = client.get_json("https://api.example/items/1").await?;
let created = client
    .send(Request::post("https://api.example/items")?
        .json(&item)?
        .idempotency_key("items-create-42")?)
    .await?;
```

- Retries: exponential backoff with full jitter (delay drawn uniformly from
  `[0, min(max_backoff, initial * 2^(n-1))]`), `Retry-After` in seconds or as
  an HTTP date (a longer wait than `max_retry_after` ends the retries; a
  number of seconds too large to represent counts as an infinite wait), a
  maximum elapsed time, retryable statuses 408/425/429/500/502/503/504 and
  transient connect/connection failures. Only idempotent requests are retried:
  `GET`, `HEAD`, `PUT`, `DELETE`, `OPTIONS`, or any request marked
  `idempotent(true)` or carrying an idempotency key (sent as
  `Idempotency-Key`). TLS and certificate failures are never retried.
- Timeouts per attempt and in total; a response-size limit checked against
  `Content-Length` and enforced while streaming.
- A final non-2xx answer is `NetError::Status { status, url, body_excerpt }`
  (at most 512 bytes of body); exhausted retries are
  `NetError::RetryExhausted { attempts, last }`.
- Credentials never appear in errors or log lines: URL user info, sensitive
  query parameters (`access_token`, `api_key`, `X-Amz-Signature`, ...) and the
  values of `Authorization`, cookie, token and key headers are replaced by
  `REDACTED` (`legalis_net::redact`).
- Time and randomness are injected (`Clock`, `RandomSource`), so retry tests
  run instantly and deterministically. Signers (`RequestSigner`) run before
  every attempt, so time-dependent signatures stay fresh on retries.

## Signed webhooks (`webhook`)

`WebhookSender::deliver` POSTs an event through the retry layer and returns a
`DeliveryReport` (event id, attempts, final status, elapsed time). Wire format:

| Header | Value |
|---|---|
| `Legalis-Event-Id` | event id (`evt_` + 32 hex digits when generated; 1-200 printable ASCII characters, no space, no `.`); identical on every retry and covered by the signature |
| `Idempotency-Key` | the event id again (not covered by the signature) |
| `Legalis-Signature` | `t=<unix seconds>,v1=<hex HMAC-SHA256(secret, "<t>.<event id>.<body>")>` |

Each attempt is signed with the time it is sent. Up to 8 `v1=` entries may be
present (secret rotation); unknown keys are ignored. Receivers call
`webhook::verify(header, event_id, body, secret, tolerance, now)`
(constant-time comparison, timestamp checked in both directions) and
de-duplicate with `ReplayGuard`, which records only the authenticated event id
of a verified delivery: a captured delivery cannot be replayed under a new id.
The sender does not follow redirects, whatever its HTTP client was built with,
so a subscriber's `3xx` is a failed delivery and the signed body never reaches
another origin; `WebhookSender::follow_redirects(true)` opts in.

## AWS Signature Version 4 (`sigv4`)

`SigV4Signer` signs in the header form (`Authorization`, `X-Amz-Date`,
`X-Amz-Security-Token`, optionally `X-Amz-Content-Sha256`) and produces
presigned URLs; `SigV4Signer::s3` applies the S3 rules (path encoded once,
`UNSIGNED-PAYLOAD` presigning). It is tested against the AWS SigV4 test suite
and the S3 presigned-URL example, and implements `RequestSigner`.

## JSON-RPC 2.0 (`jsonrpc`)

`JsonRpcClient` makes calls, notifications and batches over `HttpClient`.
Replies are matched by id (batch replies may arrive in any order); a remote
error object is `NetError::Rpc { code, message, data }`, a malformed reply is
`NetError::Protocol`. Redirects are not followed (a `3xx` is
`NetError::Status`) even if the `HttpClient` passed in would follow them;
`JsonRpcClient::follow_redirects(true)` opts in.

## SMTP submission (`smtp`)

`SmtpClient` submits mail per RFC 5321 / RFC 6409. TLS is required by
default: with `TlsMode::StartTls` the client stops after `EHLO` with
`SmtpError::StartTlsUnavailable` when the server does not offer `STARTTLS`,
and refuses clear-text data sent after the `STARTTLS` reply (command
injection). `TlsMode::Implicit` uses TLS from the first byte (port 465);
`TlsMode::Plaintext` is an explicit choice. `AUTH PLAIN` and `AUTH LOGIN` are
used only over TLS unless `allow_auth_without_tls(true)` is set, and
credentials never appear in errors, `Debug` output or log lines (server replies
received during `AUTH` are scrubbed). Multi-line replies and RFC 3463 enhanced
status codes are parsed, every recipient gets its own result (greylisting is a
transient rejection), a server `SIZE` limit is checked before `MAIL FROM`,
content is CRLF-normalised and dot-stuffed, and every phase has a deadline
(`SmtpTimeouts`, RFC 5321 §4.5.3.2 defaults).

`Message::builder()` writes RFC 5322 headers (RFC 2047 encoded words for
non-ASCII text, `Message-ID` and the MIME boundary from an injected random
source, `Date` from an injected clock), a UTF-8 text body as quoted-printable
or base64, and attachments as `multipart/mixed` (RFC 2231 file names). A CR or
LF in any header value, display name or address is an error, and `Bcc`
recipients are envelope-only.

## Syslog (`syslog`)

`SyslogMessage` formats RFC 5424 messages: PRI, version 1, an RFC 3339 UTC
timestamp with microseconds, HOSTNAME / APP-NAME / PROCID / MSGID checked
against the RFC character set and lengths, structured data with `"`, `\` and
`]` escaped, and a body that is UTF-8 text (after a BOM) or raw octets.
`SyslogClient` sends one datagram per message over UDP (RFC 5426) or keeps a
TCP (RFC 6587 octet counting) or TLS (RFC 5425) connection. Before each
message it checks with a non-blocking read system call whether the collector
closed the connection, and reconnects; a failed write is retried once on a
new connection. Messages over the size limit (2048 bytes for UDP, 8192 for
streams, configurable) are refused, never truncated. The TLS transport takes
a `TlsOptions`, so it presents a client certificate
(`TlsOptions::client_identity`) and offers post-quantum key exchange like
every other client.

## Memcached (`memcached`)

`MemcachedClient` speaks the text protocol over TCP or TLS: `get` / `gets`
(single and multi-key), `set` / `add` / `replace` / `append` / `prepend` /
`cas`, `delete`, `incr` / `decr`, `touch`, `flush_all` and `version`. Keys
are validated before anything is sent (1 to 250 bytes, no whitespace or
control characters), values are capped in both directions (1 MiB by default),
expiries over 30 days are sent as absolute times, every operation has a
deadline, and a connection that failed mid-command is never reused. Error
replies are `MemcachedError::{UnknownCommand, ClientError, ServerError}`.
ASCII authentication (`memcached -Y`) is supported; the client first probes
with `version` and sends the credentials only to a server that asks for them.
Credentials without TLS are refused when the client is built
(`MemcachedError::AuthRequiresTls`) unless `allow_auth_without_tls(true)` is
set. A reply that repeats a key is a protocol error, so a retrieval holds at
most one value per requested key.

## LDAP (`ldap`)

`LdapClient` is an LDAPv3 client (RFC 4511) over `ldap://` with STARTTLS (the
default), `ldaps://`, or plain TCP by explicit choice. Simple binds refuse an
empty password client-side (RFC 4513 unauthenticated binds succeed on many
servers without checking anything) and are refused over an unencrypted
connection unless `allow_cleartext_bind(true)` is set. Searches take a base,
scope, size and time limit, attribute selection and an RFC 4515 filter
(`Filter::parse`, or the typed constructors); result codes become
`LdapError::Operation` with a typed `ResultCode`, referrals are reported as
`LdapError::Referral` and never followed, and a notice of disconnection or a
protocol error poisons the connection. One search accepts at most
`max_entries` entries (10 000), `max_references` search result references
(1 000) and `max_result_bytes` of both together (16 MiB); beyond any of them
it fails with `LdapError::ResultTooLarge`. The BER codec is bounded (definite
lengths, depth and message-size limits) and property-tested against arbitrary
input. `escape_filter_value` and `escape_dn_value` escape user input for
RFC 4515 filters and RFC 4514 DNs.

`LdapAuthenticator` implements the usual login flow: bind as the service
account, search for the user with an escaped filter (exactly one entry, or
`UserNotFound` / `AmbiguousUser`), bind as that DN with the user's password,
and return the entry's attributes and, optionally, its groups. Passwords never
appear in errors, `Debug` output or log lines.

## RFC 3161 time stamps (`tsa`)

`TsaClient` builds a `TimeStampReq` (SHA-256, SHA-384 or SHA-512 imprint, a
64-bit nonce from the operating system's CSPRNG, `certReq`), POSTs it as
`application/timestamp-query` through the resilient `HttpClient`, parses the
`TimeStampResp` and verifies the token before returning it. A
`TimeStampVerifier` holds the caller's trust anchors and checks the status,
the imprint, nonce and policy, the CMS `SignedData` signature over the signed
attributes (content-type, message-digest, ESS signing-certificate v1 or v2),
the signer's critical `id-kp-timeStamping` extended key usage, the certificate
chain with validity at `genTime` (`rustls-webpki`), and, for fresh tokens,
`genTime` within a tolerance of the clock (default 5 minutes). Signatures are
verified with `oxicrypto-sig`: RSA PKCS #1 v1.5, ECDSA P-256 / P-384 / P-521
and Ed25519. A stored token (`TimeStampToken::as_der`) can be re-verified
against a digest at any later time with `TimeStampToken::verify`. Revocation
(CRL, OCSP) is not checked. The TSA chooses the signature scheme; a token
signed with an algorithm the verifier does not know (including post-quantum
schemes, which have no settled CMS time-stamp profile yet) is reported as
`TsaError::UnsupportedAlgorithm`.

## OpenID Connect relying party (`oidc`)

`OidcClient::builder(issuer, client_id)...discover()` fetches
`<issuer>/.well-known/openid-configuration` and requires its `issuer` to be
byte-for-byte the configured one (a trailing slash is a different issuer).
`authorization_url()` returns the URL and a `PendingAuthorization` (fresh
`state`, `nonce` and PKCE S256 verifier); `exchange_code(pending, &response)`
consumes it, compares `state` in constant time, checks the RFC 9207 `iss`
parameter when present, and exchanges the code with `client_secret_basic`
(id and secret form-encoded before Base64), `client_secret_post` or as a
public client. Token requests are never retried and no back-channel call
follows redirects (unless `OidcClientBuilder::follow_redirects(true)`).

The ID token is verified with `legalis_crypto::jwt`: signature by a JWKS key
with an algorithm from the configured list (default EdDSA, ES256, PS256,
RS256; never `none`, HS256 only if listed), `iss`, `aud` (extra audiences only
if trusted; several audiences require `azp`), `azp`, `exp` / `iat` / `nbf`
with leeway, `nonce`, and `at_hash` when present (left half of SHA-256, or of
SHA-512 for EdDSA). The JWKS is cached (1 h); a token naming an unknown `kid`
triggers one refetch, at most once a minute, and a bad signature with a known
key never does. `userinfo` checks the subject, `refresh` keeps it, and
`logout_url` builds an RP-initiated logout URL whose `Debug` output hides the
`id_token_hint`. Tokens, secrets, codes and verifiers never appear in errors
or `Debug` output. The signature algorithms are the provider's choice; no new
asymmetric scheme is introduced here.

## Neo4j over HTTP (`neo4j`)

Both API families, implemented from the official documentation:
`Neo4jApi::Query` (Query API v2 of Neo4j 5 and Aura: `/db/{db}/query/v2`,
`/db/{db}/query/v2/tx/...`, with the Aura `neo4j-cluster-affinity` header
echoed on every request of a transaction) and `Neo4jApi::LegacyHttp` (the
transactional HTTP API of 4.x, deprecated in 5.26: `/db/{db}/tx/commit`,
`/db/{db}/tx/...`). `Statement::new(cypher).param("id", 1)` always sends
values as parameters; there is no string-interpolation helper. Basic and
bearer authentication, typed rows (`Row::get::<T>`,
`QueryResult::deserialize_rows::<T>`), auto-commit `run` and explicit
`begin` / `run` / `commit` / `rollback`. The `errors` array is checked on
every response and mapped by classification (`Neo4jError::Auth`, `Client`,
`Transient`, `Database`); a failed statement closes the transaction. Commits
and auto-commit queries are sent exactly once.

## Kubernetes (`k8s`)

`KubeConfig::in_cluster()` reads the service-account token, CA bundle and
namespace (paths and environment injectable with `in_cluster_with`), or
`KubeConfig::explicit(server, token, ca_pem)`, or
`KubeConfig::explicit_client_certificate(server, identity, ca_pem)` for
client-certificate authentication (`with_client_identity` adds a
certificate to any configuration); the CA bundle is the only trust anchor. A token read from a file is re-read after a minute and after
any `401`, so rotated tokens are picked up. `KubeClient` reads and patches
the scale subresource of Deployments and StatefulSets (JSON merge patch) and
reads pod metrics from `metrics.k8s.io/v1beta1`, converting quantities
(`250m`, `123456n`, `4Gi`, `1e3`) exactly to nanocores and bytes, rejecting
overflow and unknown suffixes. Failures carry the API server's `Status`
(`KubeError::Api`); names are validated before anything is sent.

## Object storage (`blob`, features `blob-s3`, `blob-azure`, `blob-gcs`)

`BlobClient` is one facade over S3-compatible stores, Azure Blob Storage and
Google Cloud Storage, each behind its own feature (all off by default, all
Pure Rust, none adding a dependency). `BlobClient::from_config(None)` is
`NetError::NotConfigured`. Operations: `put`, `get` (size-limited), `head`,
`delete`, `list(prefix)` (all pages), `put_if_absent`, `put_reader`
(streaming upload) and `download_to` (streaming download).

Every request of every backend is sent by `HttpClient`: signed with `sigv4`
(S3), Shared Key (Azure, HMAC-SHA256 over the full canonical request,
conditional and range headers included) or a bearer token from the OAuth 2.0
service-account flow (GCS, RS256 assertion dated by the injected clock, token
cached and replaced once on `401`). So every answer has a size limit (object
bytes: `max_object_bytes`; metadata, listings and acknowledgements: 8 MiB),
retries pause on the injected clock, redirects are not followed (unless
`BlobClientBuilder::follow_redirects(true)`), and nothing
is guessed: an answer without the object's size, or a listing truncated
without a continuation token, is `BlobError::InvalidResponse`.

| operation | S3 | Azure | GCS |
|---|---|---|---|
| `put_if_absent` (atomic) | `If-None-Match: *` | `If-None-Match: *` | `ifGenerationMatch=0` |
| `put_reader` | multipart, 5 MiB parts | Put Block / Put Block List | resumable upload |
| `download_to` | ranged reads | ranged reads | ranged reads |
| `head` size | `Content-Length` required | `Content-Length` required | `size` required |

Error messages carry the store's error code at most, shortened and scrubbed of
signatures and tokens.

## Ethereum (`ethereum`)

`EthereumClient` wraps `jsonrpc` with typed calls (`eth_chainId`,
`eth_blockNumber`, nonces, gas estimation, priority fee, fee history,
`eth_call`, receipts and transactions; no redirects are followed unless
`EthereumClient::follow_redirects(true)`) and waits for receipts and
confirmations on the injected clock. `rlp` is a strict RLP encoder and
decoder (canonical forms only). `Eip1559Transaction` builds and signs type-2
transactions with `legalis_crypto::secp256k1`; `SignedTransaction::decode`
re-checks the encoding, the signature and the sender. `eth_sendRawTransaction`
goes through a separate, never-retried client and the returned hash must
match the local one. The anchoring helper (`EthereumClient::anchor`) sends a
digest in calldata (`LGAN` magic, version, length, digest) and
`verify_anchor` checks receipt status, block, calldata, sender, recipient and
confirmations. RLP and signed transactions are tested against the published
`ethereum/tests` RLP vectors and the ethereumjs EIP-1559 vectors.
secp256k1 is fixed by Ethereum; no new asymmetric scheme is introduced here.

## Mock servers (`test-util` feature)

```toml
[dev-dependencies]
legalis-net = { workspace = true, features = ["test-util"] }
```

- `MockHttpServer` (plain or TLS): routes by method and path, a queue of
  responses per route (`[503, 503, 200]` scripts "fail twice, then succeed";
  the last one repeats), computed responses, delays, connection reset (RST)
  or close, every request recorded; `client_options()` trusts the server.
- `MockLineServer`: scripted line protocols (`expect`, `expect_block` for
  SMTP `DATA`, rules usable at any point) with implicit TLS or a STARTTLS
  upgrade; per-connection transcripts.
- `MockUdpSink`: collects datagrams.
- `smtp::MockSmtpServer`: a stateful SMTP server (STARTTLS, implicit TLS,
  AUTH PLAIN / LOGIN, SIZE) that records accepted messages and sessions, with
  injectable faults: greylisting, rejected recipients, a rejected message, a
  connection reset during `DATA`, a stalled or malformed greeting, data
  injected after `STARTTLS`.
- `syslog::MockSyslogCollector`: UDP, TCP and TLS collectors (octet
  counting); can close each connection after N frames or stall.
- `memcached::MockMemcachedServer`: real state (flags, CAS, expiry on a
  movable clock), ASCII authentication, TLS, injectable stalls and replies.
- `resp::MockRedisServer`: RESP2 with real state: `PING`, `AUTH`, `SELECT`,
  `GET`, `SET` with `EX` / `PX` / `NX` / `XX`, `DEL`, `EXISTS`, `EXPIRE`,
  `TTL`, `INCR`, `HSET` / `HGET` / `HGETALL`, `PUBLISH` (counted), pipelining
  and inline commands. Tested with the workspace's `redis` crate.
- `ldap::MockLdapServer`: an LDAPv3 directory with real entries and password
  checks, scopes, size limits and attribute selection, STARTTLS and LDAPS, and
  scripted faults: any result code (invalid credentials, size limit, ...),
  referrals, protocol errors, disconnects, notices of disconnection, stalls,
  data injected after `STARTTLS`.
- `tsa::MockTsa`: an RFC 3161 time-stamp authority over HTTP that issues real
  signed tokens (ECDSA P-256, Ed25519 or RSA-2048 key; CA and time-stamping
  certificate generated at run time) and misbehaves on request: wrong nonce,
  imprint or policy, bad signature, wrong signed attributes, expired,
  untrusted or wrongly-purposed certificate, skewed `genTime`, missing
  certificates, rejection status, wrong media type.

The stateful mocks read counted, binary-safe data (memcached data blocks,
RESP bulk strings, octet-counted syslog frames) and are built on the same
socket plumbing as `MockLineServer` rather than on its one-line-one-step
scripts.
- `oidc::MockIdentityProvider`: an OpenID Connect provider over TLS
  (discovery, JWKS, token endpoint with the three client authentication
  methods and PKCE, UserInfo) that issues real EdDSA or ES256 ID tokens,
  rotates keys, and misbehaves on request: wrong issuer, audience or `azp`,
  expired or future tokens, bad signature, unknown key, `alg: none`, HS256
  with the client secret, replayed or missing nonce, wrong `at_hash`, missing
  ID token, mix-up `iss`, redirects, error statuses, delays, malformed JSON.
- `neo4j::MockNeo4j`: both Neo4j HTTP APIs with authentication, transactions
  (statements visible only after commit), the Aura affinity header, a query
  handler, and injectable errors, statuses, delays and malformed replies.
- `k8s::MockKubeApi`: a Kubernetes API server over TLS with real scale state,
  pod metrics, label selectors, bearer-token checks, `Status` objects and
  injectable faults.
- `blob::MockAzureBlob`: an Azure Blob Storage endpoint that recomputes every
  Shared Key signature; `blob::MockGcs`: a GCS JSON API endpoint with its own
  token endpoint that verifies the RS256 service-account assertion.
- `blob::MockS3`: a path-style S3 endpoint that verifies every SigV4
  signature with `sigv4`, with paging, conditional puts, ranges, multipart
  uploads (5 MiB minimum parts) and injectable faults.
- `ethereum::MockEthereumNode`: a JSON-RPC node that decodes and validates
  raw EIP-1559 transactions (chain id, nonce, fees, intrinsic gas), mines
  blocks on request, and misbehaves on request.
- `TestPki`: a CA and a server certificate for `localhost` / `127.0.0.1`
  generated at run time (ECDSA P-256, `oxitls-rcgen`), client certificates
  from the same CA (`client_certificate`, `expired_client_certificate`),
  and server configurations that require client certificates
  (`require_client_certificates`, verified with webpki) or use a given
  key-exchange policy (`with_key_exchange`). The mock servers record the
  negotiated key-exchange group and the client certificate of each request;
  `k8s::MockKubeApi::accept_client_certificates` authorises by certificate.
- `ManualClock` and `ScriptedRandom` for `HttpClient`.

Servers bind `127.0.0.1:0`, run on background threads (usable from `#[test]`
and `#[tokio::test]`), stop when dropped, and every wait takes a deadline.

## Post-quantum key exchange

Every TLS client of this crate offers the hybrid group X25519MLKEM768
(`draft-ietf-tls-ecdhe-mlkem`, code point `0x11EC`) first, then X25519, P-256
and P-384; the test servers accept it the same way. The group is implemented
here in Pure Rust (`ml-kem` for ML-KEM-768, `oxicrypto-kex` for X25519) and
plugged into the provider; it is not part of `oxitls-rustcrypto-provider`.
The wire format is that of rustls's `aws-lc-rs` provider, ML-KEM part first:

| field | content | bytes |
|---|---|---|
| client key share | ML-KEM-768 encapsulation key, then X25519 public key | 1184 + 32 |
| server key share | ML-KEM-768 ciphertext, then X25519 public key | 1088 + 32 |
| shared secret | ML-KEM-768 shared key, then X25519 shared secret | 32 + 32 |

A share of any other length, an encapsulation key failing the FIPS 203
modulus check, or an X25519 value giving the all-zero secret ends the
handshake with rustls's `InvalidKeyShare` error, never a panic; secrets are
zeroised. The client sends its X25519 key share as the X25519 half of the
hybrid one, so a classical server costs no extra round trip.

`KeyExchangePolicy` selects the groups (`TlsOptions::key_exchange`,
`HttpClientOptions::key_exchange`): `PreferPostQuantum` (default),
`RequirePostQuantum` (X25519MLKEM768 only, TLS 1.3 only; shortcut
`require_post_quantum()`), `ClassicalOnly`.

What the hybrid group protects is the confidentiality of the session keys:
traffic recorded today stays secret against a future quantum computer as
long as X25519 or ML-KEM-768 holds. Peer authentication remains classical:
the server certificate chain and the CertificateVerify signature (and client
certificates) are ECDSA, RSA or Ed25519, because no post-quantum certificate
scheme is deployed in the WebPKI. `RequirePostQuantum` therefore does not
make a connection post-quantum authenticated; an adversary who can forge
classical signatures during the handshake can still impersonate the peer. A handshake refused because the
peer has no post-quantum group is reported as `NetError::Transport` with
`TransportKind::KeyExchange`. Tests check known-answer values (ML-KEM-768
values produced by OpenSSL, X25519 from RFC 7748), handshakes in process
(negotiated group, fallback, refusal, malformed shares) and, in ignored tests
run with `cargo nextest run --run-ignored only --test openssl_interop`,
handshakes with the `openssl` binary in both directions.

## Redirects

`HttpClient` follows at most 10 redirects by default. The clients that carry
credentials or signed payloads follow none unless the caller opts in, even
when handed an `HttpClient` that would follow them
(`HttpClient::without_redirects`): `JsonRpcClient`, `EthereumClient`,
`TsaClient`, `WebhookSender`, `OidcClient` (back channel), `Neo4jClient`,
`KubeClient` and `BlobClient`, each with a `follow_redirects(bool)` opt-in.
A redirect answer is then an error carrying the `3xx` status.

## Features

- `http2`: enable reqwest's HTTP/2 support and offer `h2` via ALPN in addition
  to `http/1.1`. Off by default.
- `test-util`: the mock servers, test PKI and manual clock above. Off by
  default; enable it for dev-dependencies only.
- `blob-s3`, `blob-azure`, `blob-gcs`: the object-storage backends of
  `blob::BlobClient` (implemented on `HttpClient`; no extra dependency). Off by
  default.

## Dependencies

`cargo tree -p legalis-net -e normal,build --target all --all-features`
contains no `ring`, `aws-lc-*` or OpenSSL bindings (`openssl-probe`, which
only locates certificate files and is Pure Rust, arrives through
`rustls-platform-verifier` → `rustls-native-certs`). The only `cc` in the tree is a
build dependency of `blake3` (pulled in by `oxicrypto-hash` / `oxicrypto-mac`),
which this crate builds with blake3's `pure` feature: its build script then
compiles nothing. reqwest 0.13's rustls backend always depends
on `rustls-platform-verifier`, which brings `security-framework-sys` and
`core-foundation-sys` (Apple targets) and `jni-sys` (Android); these link
system libraries but compile no C, and `legalis-net` does not use the platform
verifier.

License: Apache-2.0. Part of [Legalis-RS](https://github.com/cool-japan/legalis).
