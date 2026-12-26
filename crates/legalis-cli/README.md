# legalis

Command-line interface for Legalis-RS.

## Overview

`legalis` provides a comprehensive command-line tool for working with legal statutes, including parsing, verification, visualization, simulation, and more.

## Installation

```bash
# From crates.io (when published)
cargo install legalis

# From source
cargo install --path crates/legalis-cli
```

## Commands

### Core Commands

| Command | Description |
|---------|-------------|
| `parse` | Parse and validate DSL files |
| `verify` | Verify statute consistency |
| `viz` | Generate visualizations |
| `format` | Format DSL files |

### Export Commands

| Command | Description |
|---------|-------------|
| `export` | Export to smart contracts |
| `lod` | Export to RDF/TTL/JSON-LD |

### Analysis Commands

| Command | Description |
|---------|-------------|
| `diff` | Compare statute versions |
| `simulate` | Run population simulations |
| `audit` | Generate audit reports |
| `complexity` | Analyze statute complexity |

### Interoperability Commands

| Command | Description |
|---------|-------------|
| `import` | Import from external formats |
| `convert` | Convert between formats |
| `port` | Port to different jurisdictions |

### Infrastructure Commands

| Command | Description |
|---------|-------------|
| `serve` | Start API server |
| `init` | Initialize new project |
| `script` | Run, create, install and validate scripts |
| `completions` | Generate shell completions |

## Scripting

Scripts are written in **Rhai by default**. Rhai is built into `legalis`
(Pure Rust), so `.rhai` scripts need nothing else. **Lua** scripts (`.lua`)
run through the separate `legalis-lua` binary of the
[`legalis-adapter-lua`](../legalis-adapter-lua) crate, which contains the C
Lua runtime and is therefore not part of the default build.

```bash
# Create a script (Rhai template) and run it
legalis script new --name report --template report
legalis script run --script report/main.rhai first.legalis second.legalis

# Create a Lua script instead (needs the legalis-lua adapter)
legalis script new --name report-lua --template report --engine lua

# Validate: compiles only, never runs the script
legalis script validate --script report/main.rhai

# List the built-in (Rhai) script library
legalis script builtin --show-code
```

The engine is chosen per script: by the `engine = "rhai" | "lua"` field of
`script.toml`, otherwise by the extension of its `main` file (`.rhai` or
`.lua`). Manifests with `main = "main.lua"` keep working unchanged.

Both engines give scripts `args` (Rhai: 0-based array; Lua: 1-based table),
`env`, `cwd`, a captured `print`, and a return value that is shown as JSON.
Rhai scripts also get `date()` (Lua: `os.date()`).

Permissions in `script.toml` are enforced, never silently ignored:

| Permission | Effect |
|------------|--------|
| `filesystem = true` | Rhai: `fs::read`, `fs::write`, `fs::list`, `fs::exists`; Lua: `fs.read`, `fs.write`, `fs.list`, `fs.exists`. Access is confined to the working directory; `..` and symlinks leading out of it are refused. Rhai reads and writes only regular files (FIFOs, sockets and devices are refused), and a single read is capped at a quarter of `memory_limit` |
| `env = true` | Exposes the environment variables as `env` |
| `network = true`, `process = true` | Not implemented: the script is refused with an error |
| `timeout` (seconds, default 30) | Wall-clock limit. Rhai also gets an operation budget, and call and expression depth limits of 64 |
| `memory_limit` (MiB, default 100) | Lua: the memory limit of the Lua state. Rhai: in the `legalis` command, the growth of the process heap during the run (measured by its tracking allocator); in addition, and for library callers that register no heap gauge, each single string is capped at a quarter of the limit (at most 16 MiB), and each array and map at one element per 64 bytes |

Captured output is capped at 1 MiB. A script that hits a limit exits with
code 3; a script error (syntax, runtime, refused file access) exits with
code 1.

Any other key under `[permissions]` (for example a misspelled `timout`)
makes the manifest fail to load with an error naming the key. An installed
script's `main` must be a regular file inside its own directory: absolute
paths, `..` and symbolic links leading out of the directory are refused.

### Installing the Lua adapter

`legalis` looks for `legalis-lua` in this order: the `LEGALIS_LUA_BIN`
environment variable (when set, it must point to the binary), the directory
of the `legalis` executable, then `PATH`. Install it with
`cargo install legalis-adapter-lua`, or build it inside the Legalis
workspace with `cargo build -p legalis-adapter-lua`. A C compiler is
required. Without the adapter, Lua scripts fail with an error that explains
how to install it. Rhai scripts are not affected.

Compared with the Lua support of 0.1.6, scripts run in a sandbox. `io`,
`require`, `load` and `debug` are gone, and `os` keeps only `date`, `time`,
`clock` and `difftime`. Use `fs.*` with `filesystem = true` for files.

## GraphQL

`legalis serve` starts the REST API. The GraphQL endpoint (`/graphql`,
`/graphql/playground`) is an opt-in cargo feature, because its dependencies
compile C and assembly:

```bash
cargo install legalis --features graphql
```

On startup, `legalis serve` says whether GraphQL is available in the
running build.

## Usage Examples

```bash
# Parse a DSL file
legalis parse laws/adult-rights.legalis

# Verify all statutes
legalis verify laws/*.legalis --strict

# Generate Mermaid diagram
legalis viz laws/adult-rights.legalis --format mermaid

# Export to Solidity
legalis export laws/adult-rights.legalis --format solidity

# Run simulation with 1000 entities
legalis simulate laws/*.legalis --population 1000

# Compare two versions (.json files are read as JSON); fail from a severity on
legalis diff --old laws/v1.legalis --new laws/v2.legalis
legalis diff --old laws/v1.statute.json --new laws/v2.statute.json --fail-on major

# Import from Catala
legalis import --from catala input.catala_en

# Start API server
legalis serve --host 0.0.0.0 --port 3000

# Generate shell completions
legalis completions bash > ~/.bash_completion.d/legalis
```

## Global Options

| Option | Description |
|--------|-------------|
| `-v, --verbose` | Increase verbosity (can be repeated) |
| `-f, --format` | Output format (json, yaml, text) |
| `-h, --help` | Show help |
| `-V, --version` | Show version |

## Shell Completions

Generate completions for your shell:

```bash
# Bash
legalis completions bash > ~/.bash_completion.d/legalis

# Zsh
legalis completions zsh > ~/.zsh/completions/_legalis

# Fish
legalis completions fish > ~/.config/fish/completions/legalis.fish

# PowerShell
legalis completions powershell > legalis.ps1
```

## Audit Log

`legalis audit-log verify` checks the whole log: every line, every record hash
and every link to the record before it. It exits with an error when a record
was changed, inserted or reordered, when one was removed from the beginning or
the middle, and also while the log still holds records written by release
0.1.6, whose hash does not show tampering.

What the log alone cannot show: that its newest records were cut off, or that
somebody who can write the file built a whole new chain. Keep a copy of the
last `record_hash` somewhere else to find that.

```bash
# Set unreadable lines aside (kept in <log>.quarantine), then verify
legalis audit-log verify --repair

# Re-seal records of release 0.1.6 in the current format, then verify
legalis audit-log verify --migrate
```

After a repair that set lines aside the command says that records may be
missing: the lines could have been records.

Both options keep the original log next to the new one (`.before-repair`,
`.v016`). A log whose chain is broken is never migrated.

## Exit Codes

| Code | Description |
|------|-------------|
| `0` | Success |
| `1` | General error |
| `2` | Parse error |
| `3` | Verification failed (`verify`), or a script hit a resource limit (`script run`, see Scripting) |
| `4` | I/O error |

## License

Apache-2.0
