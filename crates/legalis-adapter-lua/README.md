# legalis-adapter-lua

Quarantine adapter: a sandboxed Lua 5.4 script runner for the Legalis CLI.

This crate **contains FFI**: it links a vendored C Lua runtime through
[`mlua`](https://crates.io/crates/mlua) (`mlua-sys`, `lua-src`, built with a
C compiler). Under the COOLJAPAN Pure Rust policy, irreducible FFI lives in a
separately named quarantine crate that pure crates never depend on, so:

- it depends on **no** other workspace crate, and **no** workspace crate
  depends on it;
- it is excluded from the cargo-deny purity graph by name (`deny.toml`);
- the CLI runs `.lua` scripts by starting the `legalis-lua` binary from this
  crate as a subprocess and exchanging JSON, as described below.

## The `legalis-lua` binary

```text
legalis-lua run [--request FILE]   request JSON on stdin (or FILE; "-" = stdin),
                                   response JSON on stdout, diagnostics on stderr
legalis-lua validate FILE          compile FILE without executing it
legalis-lua protocol-version       print the protocol version (1)
legalis-lua --version | --help
```

| Exit code | Meaning |
| --- | --- |
| 0 | success (`validate`: no syntax error) |
| 1 | script error: `syntax`, `runtime`, `permission_denied`, `return_value` |
| 2 | command-line usage error |
| 3 | limit exceeded: `timeout`, `memory_limit`, `output_limit` |
| 4 | protocol error: `invalid_request`, `unsupported_protocol_version`, `unsupported_permission`, `io` |
| 5 | internal error |

`validate FILE`, `run --request FILE` and a request's `script.path` accept
only regular files of at most 64 MiB. A FIFO, device, socket or directory is
refused with `invalid_request` (exit code 4) instead of being opened, so the
runner never blocks waiting for a writer or reads an endless device. The type
is checked on the path and again on the opened handle; only a FIFO swapped in
between those two steps can still block the open.

`run` always writes exactly one response document to stdout, including for
protocol errors (then `output` is empty). Script `print` output never goes to
the process stdout; it is captured into the response.

## Protocol (version 1)

The contract is defined by `legalis_adapter_lua::protocol`. Hosts should
check `protocol_version` first: the runner rejects any version other than `1`
with `unsupported_protocol_version` before reading the rest of the message.
Requests reject unknown fields, so a misspelt permission is an error rather
than silently ignored.

### Request

| Field | Type | Default | Meaning |
| --- | --- | --- | --- |
| `protocol_version` | integer | required | must be `1` |
| `script_name` | string | `"script"` | name used in error messages |
| `script` | `{"source": text}` or `{"path": file}` | required | inline source, or a file read by the runner (relative to its working directory) |
| `args` | array of strings | `[]` | the 1-based `args` table |
| `env` | object of strings | `{}` | the `env` table; must be empty unless `permissions.env` |
| `cwd` | string | `"."` | the `cwd` global; base for relative filesystem grants and `fs` paths |
| `permissions.env` | bool | `false` | expose `env`; the runner never reads its own process environment |
| `permissions.filesystem.read` | array of dirs | `[]` | directories readable through `fs` |
| `permissions.filesystem.write` | array of dirs | `[]` | directories writable (and readable) through `fs` |
| `permissions.network` | bool | `false` | not implemented: `true` is rejected (`unsupported_permission`) |
| `permissions.process` | bool | `false` | not implemented: `true` is rejected (`unsupported_permission`) |
| `limits.timeout_ms` | integer | `30000` | wall-clock timeout (1 to 86400000) |
| `limits.memory_bytes` | integer | `104857600` | memory limit of the Lua state (at least 262144) |
| `limits.max_output_bytes` | integer | `1048576` | cap on captured output and on the encoded return value |

### Response

| Field | Type | Meaning |
| --- | --- | --- |
| `protocol_version` | integer | always `1` |
| `success` | bool | the script finished within its limits |
| `output` | string | captured `print` output (values joined by tabs, one line per call) |
| `output_truncated` | bool | `output` was cut at `max_output_bytes` (at a UTF-8 boundary) |
| `value` | JSON | the return value: `null` for none, the value for one, an array for several |
| `error` | `null` or `{"kind": ..., "message": ...}` | set when `success` is `false` |
| `duration_ms` | integer | wall-clock duration |

`error.kind` is one of `syntax`, `runtime`, `permission_denied`,
`return_value`, `timeout`, `memory_limit`, `output_limit`, `invalid_request`,
`unsupported_protocol_version`, `unsupported_permission`, `io`, `internal`.

Return values are converted without running metamethods: a non-empty table
whose keys are exactly `1..n` becomes an array, any other table (including
`{}`) an object with string or integer keys. Functions, coroutines,
userdata, NaN, infinities, non-UTF-8 strings, cycles and nesting deeper than
128 levels are `return_value` errors.

### Example

This request and response are kept byte-for-byte in
`tests/fixtures/request.json` and `tests/fixtures/response.json`; the test
suite checks that this README, the fixtures and the runner agree, so a host
can pin its own serde types against the same files.

Request:

```json
{
  "protocol_version": 1,
  "script_name": "summary",
  "script": {
    "source": "print(\"items:\", #args)\nfor i, item in ipairs(args) do\n  print(i, item)\nend\nreturn { count = #args, items = args, lang = env.LANG, cwd = cwd }\n"
  },
  "args": ["statute-a.legalis", "statute-b.legalis"],
  "env": { "LANG": "en" },
  "cwd": ".",
  "permissions": {
    "env": true,
    "filesystem": { "read": [], "write": [] },
    "network": false,
    "process": false
  },
  "limits": {
    "timeout_ms": 5000,
    "memory_bytes": 16777216,
    "max_output_bytes": 65536
  }
}
```

Response (`duration_ms` varies):

```json
{
  "protocol_version": 1,
  "success": true,
  "output": "items:\t2\n1\tstatute-a.legalis\n2\tstatute-b.legalis\n",
  "output_truncated": false,
  "value": {
    "count": 2,
    "cwd": ".",
    "items": ["statute-a.legalis", "statute-b.legalis"],
    "lang": "en"
  },
  "error": null,
  "duration_ms": 1
}
```

## Script API

Scripts get a fresh environment containing only:

- `args` (1-based table of strings), `env` (table), `cwd` (string), `print`;
- `assert error ipairs next pairs rawequal rawget rawlen rawset select
  tonumber tostring type getmetatable setmetatable pcall xpcall _VERSION _G`;
- `string` (without `dump`), `table`, `math`, `utf8`, `coroutine`, and `os`
  reduced to `date`, `time`, `clock`, `difftime`;
- `fs` only when a filesystem grant exists: `fs.read(path)`,
  `fs.write(path, data)`, `fs.list(dir)` (sorted names), `fs.exists(path)`.

Not available: `require`, `package`, `io`, `debug`, `dofile`, `loadfile`,
`load`, `loadstring`, `collectgarbage`, `warn`, `string.dump`, and every other
`os` function. Source is loaded in text mode only (bytecode is rejected).

## Sandbox and limits

- **Metatables**: the string metatable and the environment carry
  `__metatable = false`, so `getmetatable('')` cannot hand out the real
  `string` table and `setmetatable(_G, ...)` fails. `setmetatable` refuses
  `__gc` metamethods, because Lua runs finalizers with hooks disabled.
- **Timeout**: an instruction-count hook installed for every coroutine
  checks the deadline. Limit trips are sticky: `pcall`, `xpcall` (including
  its message handler), `coroutine.resume` and `coroutine.close` re-raise
  them, so a script cannot swallow a timeout, memory or output error.
- **Watchdog**: the hook cannot interrupt one long C library call (such as a
  pathological `string.find` pattern). The binary therefore runs a watchdog
  that, one second after the deadline, writes a `timeout` response and exits
  with code 3. Callers of the library function `run` in-process do not get
  this backstop.
- **Memory**: the Lua allocator enforces `memory_bytes`; `fs.read` refuses
  files larger than the limit before reading them.
- **Output**: `print` stops at `max_output_bytes` with an `output_limit`
  error and `output_truncated: true`. The cap is enforced while each
  argument is written, and at most the remaining room is copied out of a
  Lua string, so `print(s, s, ...)` cannot make the host allocate more than
  the cap however large `s` is.
- **Filesystem**: grants are canonicalised up front. Every target is
  canonicalised (resolving `..` and symlinks) and must lie inside a grant, so
  symlinks pointing outside are denied. Writes canonicalise the parent
  directory, refuse a final component that is a symlink, and replace the
  target by renaming a temporary file (`.legalis-lua-write-*`) over it. The
  permission bits of a replaced file are kept (a new file gets `0666` minus
  the umask), but the replacement is a new file: hard links to the old one
  keep the old content and ownership becomes the runner's user. If the
  process is killed mid-write (for example by the watchdog) the temporary
  file can be left behind. A process that swaps a checked
  directory for a symlink between check and use could still redirect one
  operation; the runner is meant for a user's own scripts, not for hostile
  local users.

## Building and testing

The crate is not part of the pure workspace gates. They run on the pure set
only: `cargo nextest run --workspace --exclude legalis-adapter-lua` (default
and `--all-features`), `cargo tree --workspace --exclude legalis-adapter-lua
-e normal,build -i cc` (must find nothing), and `cargo deny check bans`,
whose `[graph] exclude` in `deny.toml` names this crate. This crate is built
and tested separately (a C compiler is required for the vendored Lua):

```text
cargo build -p legalis-adapter-lua
cargo nextest run -p legalis-adapter-lua
```

The CLI's Lua end-to-end test then runs against the built binary:
`LEGALIS_LUA_BIN="$PWD/target/debug/legalis-lua" cargo nextest run -p legalis --test script_engines`
(without the variable it reports SKIPPED and passes).

License: Apache-2.0. Part of [Legalis-RS](https://github.com/cool-japan/legalis).
