# legalis-registry

Statute registry and collection management for Legalis-RS.

## Overview

`legalis-registry` provides an in-memory storage system for managing collections of legal statutes with versioning, tagging, and jurisdiction-based organization.

## Features

- **In-Memory Storage**: Fast statute storage with full CRUD operations
- **Versioning**: Track multiple versions of the same statute
- **Tag-Based Organization**: Organize statutes with flexible tagging
- **Jurisdiction Indexing**: Quick lookup by jurisdiction
- **Search**: Find statutes by ID, tags, or jurisdiction

## Usage

```rust
use legalis_registry::{StatuteRegistry, RegistryEntry};
use legalis_core::{Statute, Effect, EffectType};

// Create a registry
let mut registry = StatuteRegistry::new();

// Add a statute
let statute = Statute::new(
    "adult-rights",
    "Adult Rights",
    Effect::new(EffectType::Grant, "Full legal capacity"),
);

registry.add(statute.clone())?;

// Query by jurisdiction
let us_statutes = registry.find_by_jurisdiction("US")?;

// Query by tag
let civil_statutes = registry.find_by_tag("civil-rights")?;

// Get specific version
let statute_v1 = registry.get_version("adult-rights", 1)?;
```

## API

### StatuteRegistry

| Method | Description |
|--------|-------------|
| `new()` | Create empty registry |
| `add(statute)` | Add a statute |
| `get(id)` | Get latest version |
| `get_version(id, version)` | Get specific version |
| `find_by_jurisdiction(jurisdiction)` | Find by jurisdiction |
| `find_by_tag(tag)` | Find by tag |
| `list_all()` | List all statutes |
| `remove(id)` | Remove a statute |

## Persistent Storage (optional)

The `sqlite` and `postgres` features add `storage::SqliteBackend` and
`storage::PostgresBackend`, both implementing the async
`storage::StorageBackend` trait (`store`, `get`, `get_version`, `list`,
`list_page`, `list_versions`, `delete`, `find_by_jurisdiction`,
`find_by_tag`, `count`). Both are Pure Rust: SQLite goes through
`oxisql-sqlite-compat` (no `libsqlite3`), PostgreSQL through `oxisql-pool`
/ `tokio-postgres`. A Tokio runtime is required.

```rust,ignore
use legalis_registry::storage::{SqliteBackend, StorageBackend};

let backend = SqliteBackend::open("registry.db").await?; // or ::new("sqlite://registry.db?mode=rwc")
backend.store(&entry).await?;
let latest = backend.get("adult-rights").await?;
let page = backend.list_page(0, 50).await?;
```

- The schema is created on open and versioned in `registry_schema_version`;
  a database written by a newer release is refused.
- `SqliteBackend::new` accepts a plain path, `sqlite://path`, `sqlite:path`,
  `:memory:` and `sqlite::memory:`, with the options `mode=rwc` (default),
  `mode=rw` and `mode=memory`; other options (e.g. `mode=ro`) are rejected.
- `PostgresBackend` connects without TLS and stores timestamps as
  `TIMESTAMPTZ` (microsecond precision). Its integration test runs when
  `LEGALIS_TEST_POSTGRES_URL` names a disposable database.
- Errors are reported as `RegistryError::InvalidOperation`.

## License

Apache-2.0
