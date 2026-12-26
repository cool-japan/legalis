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

The server side (feature `tls-server`) is `tls::TlsServerOptions` (certificate
and key, demanded client certificates, the same key-exchange policies) and
`tls::TlsListener`, which runs the handshakes of a TCP listener concurrently
under a time limit and hands out only connections that completed one.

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
most one value per requested key, and a value block is read as its bytes
arrive rather than allocated at the size the server announced.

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
chain with validity at `genTime` (the shared `x509` path validator), and, for
fresh tokens, `genTime` within a tolerance of the clock (default 5 minutes).
Signatures are verified by the `x509` module: RSA PKCS #1 v1.5 and RSASSA-PSS,
ECDSA P-256 / P-384 / P-521, Ed25519, and ML-DSA-44 / 65 / 87 (RFC 9882). A
stored token (`TimeStampToken::as_der`) can be re-verified against a digest at
any later time with `TimeStampToken::verify`. Revocation of the TSA's
certificates is checked at `genTime` with the CRLs and the `RevocationPolicy`
given to the verifier's builder, and `VerifiedTimeStamp::revocation` names the
status of every certificate (`NotChecked` without a policy). The verifier does
not download CRLs (use `x509::CrlFetcher`) and there is no OCSP. A token signed with an algorithm the
verifier does not know is reported as `TsaError::UnsupportedAlgorithm`.

## X.509, CRLs and CMS (`x509`)

`x509::Certificate` parses DER and PEM strictly and with bounds (typed
extensions, unknown critical extensions recorded, SHA-256 fingerprint).
`x509::PathValidator` is an RFC 5280 section 6 implementation of its own (not
`rustls-webpki`, which keeps serving TLS): caller trust anchors and
intermediates plus those carried in a message, validation at a caller-chosen
time, an explicit `Purpose` (document signing, time stamping, ... or any), key
usage, basic and path-length constraints, name constraints (refusing forms it
cannot process), certificate policies, an `AlgorithmPolicy` (RSA below 2048
bits refused; SHA-1 only under `AlgorithmPolicy::legacy_allow_sha1`; MD5
never), and bounded path length and search work (path building follows only
edges whose signature verifies, checks each edge once, and charges every
anchor check, signature verification and step to the policy's work budget,
`ValidationPolicy::max_candidates`, default 64; a message full of
certificates that share one name ends in `PathCheck::WorkLimit` within
milliseconds). A failure names the
`PathCheck` and the certificate; a success names the path and the revocation
status of every certificate. Revocation is never implied: a
`ValidationPolicy` needs a `RevocationPolicy` (`None`, `IfAvailable`,
`Required`), and statuses come from CRLs supplied by the caller or fetched
from distribution points through `HttpClient` (bounded, no redirects, every
fetch recorded). A listing in any authentic CRL revokes, even an expired
one; CRLs carried inside a CMS message prove revocations but establish
"good" only while still current at the clock time, so an old CRL embedded
with a back-dated signature cannot hide a later key compromise.
OCSP is not implemented and reports a typed `Unsupported`.
`x509::cms` verifies CMS `SignedData` (attached or detached content, signed
attributes, ESS signing-certificate v1 / v2 - required with
`CmsVerifier::require_signing_certificate` when the caller relies on the
certificate's purpose or identity - several signers, selection by
issuer and serial or key id, signer paths validated at the signing time or a
caller time) and creates it through a `RawSigner` (a key store or cloud KMS)
or the in-memory `SoftwareSigner`: Ed25519, ECDSA, RSA (PSS by default) and
ML-DSA-44 / 65 / 87. Checked against NIST PKITS (230 of 244 cases agree; the
14 others are documented design choices in `tests/x509_pkits.rs`), the RFC
9881 / 9882 ML-DSA examples, and OpenSSL in both directions.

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
cached and replaced once on `401`; the account's `private_key` must be an RSA
key of 2048 to 8192 bits in PKCS #8 or PKCS #1 PEM). So every answer has a size limit (object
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
`eth_call`, receipts with their logs, and transactions; no redirects are followed unless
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

## Redis (`redis`, feature `redis`)

`RedisClient` speaks RESP2 and RESP3 (`HELLO 3`; by default it falls back
to RESP2 on servers without `HELLO`, and a client that requires RESP3 gets a
typed error instead), with `AUTH` by password or ACL user and password (sent
only over TLS unless allowed), `SELECT`, and TLS through `TlsOptions`, over
one shared connection. Replies are a typed `Value` (simple and bulk
strings, integers, doubles, big numbers, booleans, null, arrays, maps, sets,
pushes, verbatim strings) parsed strictly with caps on bulk length, element
count and nesting depth. `call` runs any command; typed helpers cover `GET`,
`SET` with `EX` / `PX` / `KEEPTTL` / `NX` / `XX`, `DEL`, `EXISTS`, `EXPIRE`,
`TTL`, `INCR` / `INCRBY`, `MGET`, `MSET`, `SCAN` (one page or all, with
`MATCH` / `COUNT` / `TYPE`), `HSET` / `HGET` / `HGETALL` / `HDEL` /
`HEXISTS` / `HINCRBY` and `PUBLISH`; `pipeline` sends many commands in one
round trip and returns one result per command. Every command has a
deadline that covers the whole call (waiting for the shared connection,
connecting, the handshake, every retry). A failed command is retried under the crate's `RetryPolicy` only
when nothing was written, when the command is idempotent, or when the
server answered with a transient error (`LOADING`, `BUSY`, `TRYAGAIN`, ...);
otherwise the caller gets `RedisError::OutcomeUnknown` and decides.
`RedisClient::subscriber` opens a dedicated connection for `SUBSCRIBE` /
`PSUBSCRIBE` whose messages arrive as a stream; it subscribes again after a
reconnect and reports the gap as an event.

## NATS (`nats`, feature `nats`)

`NatsClient` implements the core NATS protocol: TLS (upgrade after `INFO`, or
TLS first), authentication by token, user and password, NKey (Ed25519
signature of the server nonce) or user JWT with NKey seed, `PUB` / `HPUB`
with headers, subscriptions as bounded streams, queue groups, request /
reply over one multiplexed inbox with deadlines and "no responders"
detection, `max_payload` enforced before sending, and reconnection with
resubscription (gaps are reported to each subscription). `jetstream::JetStream`
adds stream and consumer management over the `$JS.API` JSON API, publish
with `PubAck` (message id for de-duplication; a lost `PubAck` is retried
with the same id, and when every attempt fails the error carries the id
to publish again with), and pull consumers whose messages are acknowledged with
`ack`, `ack_confirmed`, `nak` (optionally delayed), `in_progress` or `term`
(at-least-once). Push and ordered consumers, the key/value and object
stores, mirrors and sources are not provided; `JetStream::push_consumer`
returns a typed `Unsupported` error.

## MQTT (`mqtt`, feature `mqtt`)

`MqttClient` speaks MQTT 3.1.1 and 5.0: `CONNECT` with clean start, session
expiry, keep-alive, a will (with MQTT 5 properties and delay) and user name /
password (only over TLS unless allowed); `PUBLISH` at QoS 0, 1 and 2 with
the full acknowledgement flows, retained messages and MQTT 5 message
properties; `SUBSCRIBE` / `UNSUBSCRIBE` with validated topic filters
(wildcards, shared subscriptions, no-local, retain handling);
`PINGREQ` keep-alive; `DISCONNECT` with reason codes. Packet sizes are
capped both ways (MQTT 5 announces the client's limit; the broker's limit,
maximum QoS, retain availability, receive maximum and server keep-alive are
honoured). After a lost connection the client reconnects under the crate's
`RetryPolicy`, resumes the session and re-sends unacknowledged publishes
with the DUP flag (or `PUBREL` for QoS 2 messages already received by the
broker). When the broker lost the session it subscribes again (each
granted filter once; a subscription whose `SUBACK` is still pending is sent
only by its own `SUBSCRIBE`, so a retained message arrives once), re-sends
QoS 1 messages, and fails QoS 2 messages that may already have been
delivered with `MqttError::SessionLost`. A timed-out publish stays in the
session and is still sent. Consecutive connection losses while a publish
is being re-sent, without any acknowledgement (an MQTT 3.1.1 broker
closing on an oversized packet), back off and then fail that publish with
`MqttError::SendFailed`; MQTT 3.1.1 publishes above 1 MiB are refused
before sending unless `max_outbound_packet_size` says otherwise.
`connect_with_subscriptions` creates subscriptions before the first packet
is read, so a resumed session's queued messages are not missed (messages
matching no subscription are counted as unrouted). Enhanced authentication, topic
aliases, MQTT over WebSocket and on-disk session persistence are not
provided.

## Kafka (`kafka`, feature `kafka`)

`KafkaClient` implements the Kafka protocol in this crate, on its TLS
configuration (the `rskafka` crate was not used: its TLS transport enables
rustls' `ring` provider and its compression codecs are C-backed or
otherwise banned here, and it has no consumer-group protocol). It speaks
the flexible versions of each API (Kafka 2.8 and later: `Produce` v9 and
`ListOffsets` v6 first appeared in 2.8) after checking
`ApiVersions`; metadata is cached and refreshed after
`NOT_LEADER_OR_FOLLOWER`, unknown-topic and similar errors. The producer
writes message-format-v2 record batches (varints, CRC-32C, headers,
timestamps; gzip, Snappy, LZ4 or Zstandard through the OxiArc crates) with
`acks=all` and idempotence by default, picks partitions like the Java
client (murmur2 of the key), and retries only when a retry cannot
duplicate a record (an idempotent producer, or an error that guarantees
nothing was appended); otherwise it returns `KafkaError::OutcomeUnknown`.
A send cancelled by its caller leaves the partition's sequence number in
doubt, and the next send obtains a new producer id before writing.
`fetch` decodes every codec with output limits, honours the isolation
level (aborted transactions and control batches are removed) and checks
every CRC; `list_offset` covers earliest, latest and timestamps.
`KafkaConsumer` reads assigned partitions with positions and commits under
a group id; `GroupConsumer` is a consumer-group member (JoinGroup /
SyncGroup / Heartbeat / LeaveGroup, the `range` assignor, background
heartbeats, rejoining on rebalance, commits within its generation). A
coordinator that is still loading or has moved (`COORDINATOR_LOAD_IN_PROGRESS`,
`COORDINATOR_NOT_AVAILABLE`, `NOT_COORDINATOR`, also from `FindCoordinator`)
is waited for with backoff until `KafkaTimeouts::coordinator` (60 s by
default) has passed, which then ends in `NetError::Timeout`. SASL
PLAIN and SCRAM-SHA-256 / 512 are sent only over TLS unless allowed.
Frames are size-limited both ways and correlation ids are checked.
Transactions, the KIP-848 group protocol, other assignors, static
membership, fetch sessions, message formats v0 / v1, GSSAPI and
OAUTHBEARER, and `acks=0` are not provided.

## Kinesis (`kinesis`, feature `kinesis`)

`KinesisClient` sends `PutRecord` and `PutRecords` (split into requests of
at most 500 records and 5 MiB) over the Kinesis JSON protocol, signed with
the crate's SigV4 signer and sent by `HttpClient` without following
redirects. Each record's outcome is reported; records refused with
`ProvisionedThroughputExceededException` or `InternalFailure` are sent
again under the retry policy. A request whose outcome is unknown (lost
answer, 5xx) is not retried unless `retry_ambiguous(true)` accepts
duplicates. Limits (partition keys, record and request sizes, explicit
hash keys) are checked before sending. When a later request of
`put_records` fails as a whole, the records already written keep their
outcome, the failed request's records carry its error and the remaining
ones `KinesisError::NotSent`. Reading from streams and stream
management are not provided.

The Kafka client is tested against its mock broker and, in ignored tests,
against Apache Kafka 4.3.1 (`apache/kafka`): records produced here are
read by `kafka-console-consumer.sh` and validated by `kafka-dump-log.sh`
for every codec, console-producer batches of every codec are fetched
here, keyed records land on the Java client's partitions, consumer groups
and committed offsets are checked with `kafka-consumer-groups.sh`, and
SASL PLAIN / SCRAM-SHA-256 / SCRAM-SHA-512 authenticate against a
`SASL_PLAINTEXT` listener. The Kinesis client is tested against its mock
(which verifies signatures) and against LocalStack 3, which does not verify
signatures.

The three messaging clients are tested against their in-process mocks and,
in ignored tests, against Redis 8.12, nats-server 2.15 (with JetStream) and
Eclipse Mosquitto 2.1 (both protocol versions; each with TLS); see the header of
each `tests/*_interop.rs` file for the environment variables.

## Remote key stores (`kms`, features `kms-aws`, `kms-azure`)

`kms::aws::AwsKmsKeyStore` and `kms::azure::KeyVaultKeyStore` implement
legalis-crypto's `KeyBackend` with keys that never leave AWS KMS or Azure
Key Vault; `AwsKmsClient` and `KeyVaultClient` expose the services'
operations directly.

- AWS KMS (SigV4 with explicit static or session credentials; missing
  credentials are `NotConfigured`): describe, public key, sign and verify
  with ML-DSA-44/65/87 (the key store signs legalis-crypto's framed
  transcript as an `EXTERNAL_MU` computed here; raw messages up to 4 KiB
  go as `RAW`), ECDSA
  P-256/P-384 and RSA PKCS#1 v1.5 / PSS (classical, named as such),
  encrypt / decrypt, `GenerateDataKey` envelope encryption through the
  crate's AEAD (the wrapped data key is stored next to the ciphertext),
  create, tag, rotate and retire keys.
- Azure Key Vault: `kms::entra::EntraClientCredentials` fetches and caches
  Entra ID client-credentials tokens (single flight, refresh before
  expiry, invalidation on 401) for any Azure client through the
  `AccessTokenSource` trait; get / list keys and versions, sign / verify
  (ES256/ES384, RS256-512, PS256-512), RSA-OAEP-256 wrap / unwrap /
  encrypt / decrypt, create, rotate, update and delete. Data keys are
  generated locally and wrapped by the vault.

Every signature a service returns is verified locally against the key's
public half before it is returned, and an answer naming another key than
the one asked for is refused. This protects against a faulty service; the
key stores also pin the public key recorded at registration, which the
clients alone (fetching the public key from the same service) cannot do
against an impersonated one. Responses are bounded and parsed
strictly; service errors are typed (`KmsError`); throttling is retried
under the retry policy, access denied is not, and a non-idempotent call
whose answer is lost is reported as `OutcomeUnknown`. Through the key
stores (`KeyBackend`), unavailability, access denied, throttling and lost
answers reach the caller as `CryptoError::Remote` with the matching
`RemoteFailure`, and `generate_data_key` returns a fresh data key with its
wrapped form (`GeneratedDataKey`). Plaintext key
material is held in zeroising buffers and never logged, cached or shown
in `Debug`. Key Vault has no post-quantum keys; its key store therefore
offers only classical algorithms and says so.

Tested against the mocks (`MockAwsKms`, `MockKeyVault`, which use real
keys) and, in ignored tests, against `nsmithuk/local-kms` (ECDSA, RSA
PKCS#1 v1.5, encryption, data keys, tags and rotation; it has no ML-DSA,
and its RSA-PSS signatures use the maximum salt length instead of AWS's
digest-length salt, so they are refused by the local check) and
`nagyesta/lowkey-vault` (signatures, wrapping, rotation and the key store).
ML-DSA signatures produced through `EXTERNAL_MU` are verified with the
`openssl` command line tool.

## Language models (`llm`, feature `llm`)

`llm::ChatRequest` makes the chat request for OpenAI, services and local
servers with its interface, Anthropic and Cohere; the caller sends it through
`HttpClient`. `llm::ChatAnswer` reads the response: text, why the model
stopped (complete, cut off, declined, other, not said), token counts, and the
mean probability of the tokens if every one was reported. What a provider did
not report is `None`.

## Consul (`consul`, feature `consul`)

`consul::ConsulClient` reads health-filtered service instances (passing
only, tags) and the catalog with blocking queries (`index`, `wait`,
consistency modes), and `watch_health` yields each change of a service's
instances (index resets and errors handled with back-off). It registers
and deregisters agent services with HTTP / TCP / TTL checks, updates TTL
checks, and reads and writes KV entries with check-and-set (`cas`) for
puts and deletes. The ACL token is sent as `X-Consul-Token` and redacted
from logs; TLS and client certificates come from `TlsOptions`; plain HTTP
must be allowed explicitly. Check-and-set writes are never retried.
Tested against `MockConsul` and, in an ignored test, against a Consul 2.1
dev agent with ACLs enabled (default policy deny).

## SAML 2.0 service provider (`saml`, feature `saml`)

`saml::ServiceProvider` is the service-provider side of SAML 2.0 Web Browser
SSO. It sends `AuthnRequest`s over HTTP-Redirect (DEFLATE, base64, URL
encoding, optional detached signature) or HTTP-POST (optionally with an
enveloped signature), with a `RelayState` of at most 80 bytes. It processes
responses posted back to the assertion consumer service into a
`VerifiedAssertion` (subject, attributes, conditions, session), and
generates its own metadata. `saml::IdentityProvider` reads identity-provider
metadata, unsigned, signed or fetched over HTTPS, or is configured by hand.
`saml::SamlStateStore` keeps pending requests (`InResponseTo`, `RelayState`,
consumed once) and accepted assertion IDs (replay). `InMemorySamlStore` is
the bounded in-process implementation.

Security model:

- **Only signed bytes reach the caller.** For each signature, `SignedInfo`
  is canonicalized and verified with a configured certificate. The
  reference is read from those canonical `SignedInfo` octets, parsed again.
  The referenced element (the one that contains the signature, found by a
  unique `ID`) is canonicalized and its digest compared. The canonical
  octets are parsed again, and every delivered value comes from that
  second parse, never from the received tree.
- Structure is strict:
  - exactly one assertion, directly inside the `Response`;
  - signatures only on the response and on that assertion;
  - one `#ID` reference;
  - transforms exactly enveloped-signature plus exclusive C14N;
  - no `Object` elements;
  - no duplicate IDs.
- Keys come only from the configured identity provider: a `KeyInfo`
  certificate only selects among them. X.509 path validation of the signing
  certificate is optional (`validate_certificates`).
- Algorithms:
  - RSA PKCS #1 v1.5 and RSASSA-PSS signatures with SHA-256 / 384 / 512,
    and ECDSA (`ecdsa-sha256`, `ecdsa-sha384`) with P-256, P-384 or P-521
    keys; `ecdsa-sha512` is not offered;
  - SHA-1 only under `XmlSignaturePolicy::legacy_allow_sha1()`;
  - XML Signature has no standardized post-quantum method, so these
    signatures are classical.
- Checks on each response:
  - status, issuer, `Destination`, and the age of the signed assertion
    (and of the response);
  - the response's `ID` is delivered only when the response is signed;
  - `InResponseTo` and `RelayState` against the store;
  - a bearer subject confirmation (recipient, `NotOnOrAfter`,
    `InResponseTo`);
  - conditions with an explicit clock skew, and the audience;
  - `SessionNotOnOrAfter`;
  - assertion-ID replay.
- Unsolicited responses are refused unless `allow_unsolicited(true)`.
- Binding the login to the browser that started it is the caller's job:
  keep `AuthnRequest::id()` in the user's own session (an `HttpOnly`,
  `SameSite` cookie or a server-side session) and process the response with
  `ServiceProvider::process_post_response_for(store, response, relay_state,
  &session_request_id)`, which refuses a response that answers another
  request (constant-time comparison) before consuming anything. The plain
  `process_post_response` does not bind: an attacker could otherwise post
  his own response into a victim's browser (login CSRF).
- Before any signature is checked, `SignedInfo` must hold exactly
  `CanonicalizationMethod`, `SignatureMethod` and one `Reference` within 64
  nodes and 8 KiB, and canonicalization is linear in its input, so an
  unauthenticated message costs about as much as parsing it.
- The XML parser refuses every DOCTYPE, so entity bombs and external
  entities never load. It bounds size, depth, node, attribute and
  namespace counts.
- Encrypted assertions use RSA-OAEP key transport (SHA-256, MGF1-SHA-256)
  with AES-128/256-GCM content.
- Typed `Unsupported` errors:
  - AES-CBC content, refused because it would give a padding decryption
    oracle on unsigned responses;
  - `rsa-oaep-mgf1p` (SHA-1);
  - `EncryptedID` and `EncryptedAttribute`.
- Not provided: single logout and the Artifact / SOAP bindings.

The exclusive canonicalization is checked byte for byte against
`xmllint --exc-c14n` on a corpus under `tests/data/saml/c14n`. In ignored
tests, xmlsec1 1.3 signs and legalis verifies (with an independent openssl
digest of legalis's canonical form compared to xmlsec1's), and legalis signs
and xmlsec1 verifies, across RSA PKCS #1 v1.5 and PSS with SHA-256 / 384 /
512 and ECDSA P-256 / P-384. Encrypted assertions are decrypted by xmlsec1,
and assertions xmlsec1 encrypted are decrypted by legalis. Responses signed
once by xmlsec1 are verified in every
run (`tests/data/saml/xmlsec`). `tests/saml_attacks.rs` runs the attack
corpus against both the signed-response and the signed-assertion policy:
XSW1-8, comment truncation, duplicate IDs, reference tricks, forbidden
transforms, DOCTYPE / entity bomb / XXE, modification after signing,
foreign `KeyInfo` keys, SHA-1, and extra or misplaced assertions.

## OpenTimestamps (`opentimestamps`, feature `opentimestamps`)

`opentimestamps::DetachedTimestamp` parses and serializes `.ots` proofs
(header magic and version, the SHA-256 / legacy SHA-1 / RIPEMD-160 file
hash, the operation tree with `append`, `prepend`, `sha256`, `ripemd160`,
`sha1`, `keccak256`, `reverse`, `hexlify` and forks, and pending, Bitcoin,
Litecoin, Ethereum and unknown attestations). Parsing is strict and bounded
(minimal varints, depth, node, attestation and message-size limits);
serialization is canonical, so the published example proofs re-serialize
byte-identically.

`opentimestamps::CalendarClient` submits a digest (blinded with a random
nonce; batches combined in a Merkle tree) to several calendars through
`HttpClient`, requires a minimum number of answers and merges them into one
proof. `upgrade` completes pending attestations, contacting only calendars
on an allow list (the public calendars by default). An answer that would
take the proof past its limits is reported as that calendar's failure and
not merged, so a stamped or upgraded proof can always be stored; a batch is
all or nothing. Calendar requests carry the neutral User-Agent
`opentimestamps` (`CALENDAR_USER_AGENT`), not the crate's own.

`opentimestamps::Verifier::verify_document(&proof, document)` (or
`verify_digest`) first checks that the proof is for the record (a proof
for another document is `OtsError::DigestMismatch`), then replays the
operations and compares the result with the Merkle root of the Bitcoin
block at the attested height. `verify` alone does not look at the
document; use it only after checking the document yourself. Headers
come from `HeaderSource`s (an Esplora HTTP API and / or Bitcoin Core
JSON-RPC through `JsonRpcClient`); each header must hash to the block hash
its source named, meet its proof-of-work target and a work floor
(checkpoints on mainnet), and every source must return the same header.
The result is pending, confirmed (height, block time, the sources that
vouched for the header) or invalid; too few confirmations is reported
separately. One verification asks each source once per distinct height
(and once for its tip) and looks up at most `MAX_VERIFIED_HEIGHTS` (16)
heights; a proof naming more is refused before any request.

Tests check the OpenTimestamps project's example proofs (parsed,
re-serialized byte-identically, verified against the real headers of their
blocks), and, in ignored tests, the reference Python client in both
directions (it verifies proofs made here, including merged and batched
ones, and proofs it made are read and verified here), live calendars
(`LEGALIS_TEST_OTS_CALENDARS`, sending only the digest of a random nonce)
and a live Esplora API (`LEGALIS_TEST_ESPLORA_URL`).

## IPFS (`ipfs`, feature `ipfs`)

`ipfs::KuboClient` talks to the Kubo RPC API: `add` (streamed multipart
upload with chosen CID version, hash, raw leaves and chunk size), `cat`,
`block get / put / stat`, `dag get / put`, `pin add / rm / ls`, `id` and
`version`. `ipfs::GatewayClient` reads raw blocks and CARs from a
trustless gateway. Bearer, basic or custom-header credentials (`IpfsAuth`)
are zeroized and never printed.

Every byte returned for a CID is verified against it: blocks directly,
files by walking their DAG (`FileReader`: strict dag-pb and UnixFS
decoding, sizes checked at every node, bounded depth, size and block
count, and one deadline, `ReadLimits::total_timeout`, for the whole read).
A block that the DAG links more than once is fetched once and served again
from a cache of verified blocks bounded by `ReadLimits::block_cache`, so a
small DAG that repeats a block many times costs one request per distinct
block. `add` recomputes the root CID locally with a Kubo-compatible
importer (fixed-size chunker, balanced layout of 174 links) and rejects a
different answer; `block put` and `dag put` check the node's CID against
the data. An answer that cannot be checked (for example a hash function
this crate does not provide, such as `blake2b-256`) is a typed
`Unverifiable` error unless the caller chose `Verification::TrustNode`.
Directories, HAMT shards and symbolic links are reported as `NotAFile`;
the trickle layout and content-defined chunkers are not offered for `add`
(files made with them are still read and verified).

The importer's CIDs, CAR archives, dag-pb nodes and dag-json transcoding
are checked against output of Kubo 0.43.2 (`tests/data/ipfs`). In ignored
tests (`LEGALIS_TEST_KUBO_RPC_ADDR`, `LEGALIS_TEST_KUBO_GATEWAY_ADDR`,
`LEGALIS_TEST_KUBO_CONTAINER`) an offline Kubo node in a container reads
files added here with its CLI, and files added with the CLI (including
trickle, Rabin, Buzhash and inlined ones) are read and verified here,
through `dag/export`, `block/get` and its gateway. These tests skip (and
pass) when their prerequisites are missing; set
`LEGALIS_TEST_REQUIRE_INTEROP=1` to make a missing prerequisite a failure,
so that a green run is evidence that the interoperability checks ran. The
same applies to the reference-client tests of `opentimestamps`.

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
- `resp::MockRedisServer`: RESP2 and RESP3 (`HELLO`) with real state:
  `PING`, `AUTH` (password or ACL users), `SELECT`, `GET`, `SET` with `EX` /
  `PX` / `KEEPTTL` / `NX` / `XX`, `DEL`, `EXISTS`, `EXPIRE`, `TTL`, `INCR` /
  `INCRBY`, `MGET`, `MSET`, `SCAN`, hashes, `PUBLISH`, `SUBSCRIBE` /
  `PSUBSCRIBE`, pipelining and inline commands, TLS, and injectable lost or
  slow replies and resets. Tested with the workspace's `redis` crate.
- `nats::MockNatsServer` (with `nats`): real subject routing, queue groups,
  token / password / NKey / JWT authentication (signatures verified), TLS
  upgrade or TLS first, `max_payload`, and a JetStream emulation (streams,
  pull consumers, acknowledgements, redelivery, de-duplication); faults:
  killed connections, lost `PubAck`s, ignored pings.
- `mqtt::MockMqttBroker` (with `mqtt`): MQTT 3.1.1 and 5.0 with persistent
  sessions (queued messages, re-sends with DUP), QoS 0 / 1 / 2 both ways,
  retained messages, wills, shared subscriptions, subscription options,
  limits (packet size, QoS, retain, receive maximum, server keep-alive),
  user name and password, TLS; faults: acknowledgements dropped with the
  connection or held, sessions forgotten, connections reset, pings ignored.
  Records each `CONNECT` and every received `PUBLISH` with its DUP flag and
  packet identifier.
- `kafka::MockKafkaBroker` (with `kafka`): a single-node broker speaking
  the binary protocol: metadata, topic creation, produce (CRC checks,
  offsets, idempotent-producer sequence checks that answer retries of the
  last five batches with their original offsets), fetch (held for
  `max_wait`, aborted-transaction lists), list offsets, the classic
  consumer-group protocol (member-id handshake, rebalances, session
  expiry), committed offsets, SASL PLAIN / SCRAM-SHA-256 / 512 (server
  side of RFC 5802) and TLS; faults: injected error codes per API, produce
  answers lost after the append (timed out or connection dropped),
  disconnects, APIs left out of `ApiVersions`.
- `kinesis::MockKinesis` (with `kinesis`): `PutRecord` / `PutRecords` on
  `MockHttpServer`, verifying SigV4 signatures, targets and record limits;
  faults: per-record error codes, whole-request errors, records stored but
  the answer lost.
- `saml::MockIdentityProvider` (with `saml`): a SAML 2.0 identity provider
  with RSA (PKCS #1 v1.5, PSS) or ECDSA keys from the test PKI. It reads
  redirect and POST requests (checking request signatures), issues
  responses with the assertion, the response, both or neither signed,
  encrypts assertions, and produces each attack of
  `test_util::saml::Attack` on request.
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
- `x509::TestCa`: a run-time X.509 PKI: roots, intermediates and end entities
  with chosen key types (Ed25519, ECDSA P-256 / P-384, RSA, ML-DSA-44 / 65 /
  87), purposes, validity periods, name constraints, policies and CRL
  distribution points; CRLs with chosen entries and times; `serve_crls` puts
  CRLs behind a mock HTTP server.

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
- `kms::MockAwsKms`, `kms::MockKeyVault` (features `kms-aws`, `kms-azure`):
  AWS KMS (SigV4 checked) and Azure Key Vault with an Entra ID token
  endpoint, with real keys, injectable failures and tampered signatures.
- `consul::MockConsul` (feature `consul`): health, catalog, agent, KV with
  check-and-set, blocking queries and ACL tokens.
- `opentimestamps::{MockCalendar, MockEsplora, MockBitcoind}` (feature
  `opentimestamps`): a calendar that mines its submissions into regtest
  blocks with real proof of work, and Esplora / Bitcoin Core header sources
  that can be told to lie.
- `ipfs::MockIpfsNode` (feature `ipfs`): Kubo RPC API and trustless gateway
  with faults (corrupt blocks, wrong CIDs, error replies, malformed CARs,
  CARs without duplicates).
- `ManualClock` and `ScriptedRandom` for `HttpClient`.

Servers bind `127.0.0.1:0`, run on background threads (usable from `#[test]`
and `#[tokio::test]`), stop when dropped, and every wait takes a deadline.

Every parser that reads what a peer sent (Redis RESP, NATS operations and
headers, MQTT packets and properties, Kafka responses and record batches,
SMTP replies, LDAP BER, memcached replies, SCRAM server messages,
X25519MLKEM768 key shares, JSON and XML answers including OIDC token
responses, object-store `Content-Range` and listings, URL, form,
`Retry-After` and signature-header text) is property-tested with arbitrary
bytes and with valid encodings from the crate's own encoders or mocks that
are then truncated, bit-flipped, given edited length and number fields,
and spliced (CR, LF, NUL and multi-byte UTF-8 inserted, segments
duplicated or dropped). The stateful clients (Redis, NATS, MQTT, Kafka,
memcached, SMTP, LDAP, syslog) are also run against scripted hostile peers
on their own tasks, joined so a panic is caught, with deadlines, checking
that a connection left in an unknown state is not reused.

## Post-quantum key exchange

Every TLS client of this crate offers the hybrid group X25519MLKEM768
(`draft-ietf-tls-ecdhe-mlkem`, code point `0x11EC`) first, then X25519, P-256
and P-384; the test servers accept it the same way. The group is implemented
here on `legalis_crypto::kem::raw` (ML-KEM-768 and X25519, with randomness
from legalis-crypto's CSPRNG) and plugged into the provider; it is not part of `oxitls-rustcrypto-provider`.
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
- `llm`: the chat requests and answers above (no extra dependency). Off by
  default.
- `redis`, `nats`, `mqtt`: the messaging clients above, implemented in this
  crate on its TLS configuration (no extra dependency). Off by default.
- `kafka`: the Kafka client above (adds `oxiarc-deflate`, `oxiarc-snappy`,
  `oxiarc-lz4` and `oxiarc-zstd`, all Pure Rust; SCRAM's PBKDF2 and HMAC
  come from legalis-crypto). Off by default.
- `kinesis`: the Kinesis producer above (no extra dependency). Off by
  default.
- `saml`: the SAML 2.0 service provider above (adds `oxixml-xml`,
  `oxiarc-deflate`, all Pure Rust; the AES-GCM of encrypted assertions
  comes from legalis-crypto). Off by default.
- `kms-aws`, `kms-azure`: the remote key stores above (no extra dependency;
  the local ML-DSA checks over μ use legalis-crypto). Off by default.
- `consul`: the Consul client above (no extra dependency). Off by default.
- `opentimestamps`: the OpenTimestamps client above (no extra dependency).
  Off by default.
- `ipfs`: the IPFS clients above (adds `tokio-stream`). Off by default.

## Dependencies

`cargo tree -p legalis-net -e normal,build --target all --all-features`
contains no `ring`, `aws-lc-*` or OpenSSL bindings (`openssl-probe`, which
only locates certificate files and is Pure Rust, arrives through
`rustls-platform-verifier` → `rustls-native-certs`). The only `cc` in the tree is a
build dependency of `blake3` (pulled in by legalis-crypto), which is built
with blake3's `pure` feature: its build script then
compiles nothing. reqwest 0.13's rustls backend always depends
on `rustls-platform-verifier`, which brings `security-framework-sys` and
`core-foundation-sys` (Apple targets) and `jni-sys` (Android); these link
system libraries but compile no C, and `legalis-net` does not use the platform
verifier.

## Cryptography

Every cryptographic operation of this crate goes through legalis-crypto's
public API; `legalis-net` depends on no hash, MAC, cipher, signature, KEM or
random-number crate of its own. The hashes and HMACs of SigV4, Azure Shared
Key and webhooks (`hash`, `mac`), every random number (`rand`: webhook
secrets and event ids, backoff jitter, nonces, test serial numbers), Kafka
SCRAM (`kdf::pbkdf2_hmac`, `mac::hmac_secret`, `hash::digest_secret`, with
every intermediate key a zeroised `SecretBytes`), the raw Ed25519 signature
of a NATS NKey (`external::RawEd25519Signer`), the RS256 service-account
assertion of Google Cloud Storage (`classical::ClassicalPrivateKey`), the
OpenID Connect ID-token checks (`jwt`) and the hybrid TLS key exchange
(`kem::raw`) use it, and so do the document formats:

- `x509`, `tsa`: certificate, CRL, CMS and time-stamp-token signatures are
  checked with `external::ExternalPublicKey::verify` (RSA PKCS #1 v1.5 and
  PSS, ECDSA P-256 / P-384 / P-521, Ed25519, Ed448, ML-DSA-44 / 65 / 87)
  under an `external::ExternalKeyPolicy` (RSA of at least 2048 bits, SHA-1
  only with `AlgorithmPolicy::legacy_allow_sha1`); `SoftwareSigner` signs
  with `external::ExternalPrivateKey` read from PKCS #8 (at most 16 KiB),
  and its `public_key_der` is the canonical SubjectPublicKeyInfo
  (uncompressed EC points, the bytes `openssl pkey -pubout` writes) that
  `external::ExternalPublicKey::from_spki_der` reads; digests
  come from `hash` (SHA-1 only as `hash::legacy::legacy_sha1`). The ASN.1,
  certificate, CRL, CMS and path-validation code is this crate's own.
- `saml`: XML signatures through the `x509` certificate keys above; the AES-GCM
  content encryption of an `EncryptedAssertion` through
  `aead::raw::raw_open_nonce_prefixed`; the content key unwrapped by a
  `DecryptionKey` is a `SecretBytes`.
- `kms`: local checks of the signatures a key-management service returns
  (`classical` for RSA and ECDSA keys, `external` for ML-DSA), the ML-DSA
  external μ (`external::ExternalPublicKey::
  ml_dsa_external_mu` for raw signatures, `sign::PublicKey::
  framed_ml_dsa_mu` for legalis-crypto's framed ones), data keys
  (`keystore::GeneratedDataKey`), and service failures reported as
  `CryptoError::Remote` (unavailable, access denied, throttled, outcome
  unknown).
- `ipfs`, `opentimestamps`, `ethereum`: CIDs and multihashes
  (`multiformats`, `HashAlgorithm::multihash_name`), the OpenTimestamps
  operations, and Keccak-256 / secp256k1 (`hash::keccak256`, `secp256k1`).

Exceptions, each kept on purpose:

- the rustls `CryptoProvider` wiring: `oxitls-rustcrypto-provider` supplies
  the TLS cipher suites, the handshake signature algorithms and the signing
  key of a client certificate (`tls::ClientIdentity`), and `rustls` /
  `rustls-webpki` authenticate TLS servers and check that a client
  certificate matches its key. These run inside the TLS state machine, which
  calls them through rustls's own traits; legalis-crypto does not implement
  those traits, and a second implementation would be a second set of TLS
  rules.
- the `test-util` feature (tests only, off by default) builds its test
  certificates with `oxitls-rcgen` / `rcgen`, which carry their own key
  generation; legalis-crypto has no X.509 certificate builder.

License: Apache-2.0. Part of [Legalis-RS](https://github.com/cool-japan/legalis).
