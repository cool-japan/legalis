//! Pins the environment variable names the API server reads, and checks
//! that the deployment files (Dockerfiles, docker-compose, Kubernetes
//! manifests, deployment guides) only set names the server actually reads.

use legalis_api::config::{CacheBackend, CompressionConfig, Config};
use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};

/// Every name `Config::from_lookup` asks for, in order.
fn names_config_reads(vars: &HashMap<&str, &str>) -> Vec<String> {
    let asked = RefCell::new(Vec::new());
    let _ = Config::from_lookup(|name| {
        asked.borrow_mut().push(name.to_string());
        vars.get(name).map(|v| (*v).to_string())
    });
    asked.into_inner()
}

fn names_compression_reads() -> Vec<String> {
    let asked = RefCell::new(Vec::new());
    let _ = CompressionConfig::from_lookup(|name| {
        asked.borrow_mut().push(name.to_string());
        None
    });
    asked.into_inner()
}

#[test]
fn config_reads_exactly_these_names() {
    assert_eq!(
        names_config_reads(&HashMap::new()),
        vec![
            "LEGALIS_API_HOST",
            "LEGALIS_API_PORT",
            "LEGALIS_API_STRUCTURED_LOGGING",
            "LEGALIS_API_LOG_LEVEL",
            "LEGALIS_API_CORS_ORIGINS",
            "LEGALIS_API_MAX_BODY_SIZE",
            "LEGALIS_API_REQUEST_TIMEOUT",
            "LEGALIS_API_CACHE_BACKEND",
            "LEGALIS_API_REDIS_URL",
            "REDIS_URL",
            "LEGALIS_API_CACHE_TTL",
            "LEGALIS_API_CACHE_COMPRESSION",
        ]
    );
    // The generic REDIS_URL is only a fallback.
    let with_api_redis = HashMap::from([("LEGALIS_API_REDIS_URL", "redis://a")]);
    assert!(!names_config_reads(&with_api_redis).contains(&"REDIS_URL".to_string()));
}

#[test]
fn config_from_lookup_applies_values() {
    let vars = HashMap::from([
        ("LEGALIS_API_HOST", "0.0.0.0"),
        ("LEGALIS_API_PORT", "8080"),
        ("LEGALIS_API_STRUCTURED_LOGGING", "1"),
        ("LEGALIS_API_LOG_LEVEL", "debug"),
        ("LEGALIS_API_CORS_ORIGINS", "https://a.example"),
        ("LEGALIS_API_MAX_BODY_SIZE", "1024"),
        ("LEGALIS_API_REQUEST_TIMEOUT", "7"),
        ("LEGALIS_API_CACHE_BACKEND", "Redis"),
        ("REDIS_URL", "redis://fallback"),
        ("LEGALIS_API_CACHE_TTL", "60"),
        ("LEGALIS_API_CACHE_COMPRESSION", "true"),
    ]);
    let config = Config::from_lookup(|name| vars.get(name).map(|v| (*v).to_string()));
    assert_eq!(config.bind_addr(), "0.0.0.0:8080");
    assert!(config.structured_logging);
    assert_eq!(config.log_level, "debug");
    assert_eq!(config.cors_origins.as_deref(), Some("https://a.example"));
    assert_eq!(config.max_body_size, 1024);
    assert_eq!(config.request_timeout_secs, 7);
    assert_eq!(config.cache_backend, CacheBackend::Redis);
    assert_eq!(config.redis_url.as_deref(), Some("redis://fallback"));
    assert_eq!(config.cache_default_ttl, 60);
    assert!(config.cache_compression);
}

#[test]
fn unprefixed_host_and_port_are_not_read() {
    let vars = HashMap::from([("LEGALIS_HOST", "0.0.0.0"), ("LEGALIS_PORT", "9999")]);
    let config = Config::from_lookup(|name| vars.get(name).map(|v| (*v).to_string()));
    assert_eq!(config.bind_addr(), Config::default().bind_addr());
}

fn crate_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// The workspace root, when the crate is built inside the repository.
fn workspace_root() -> Option<PathBuf> {
    let root = crate_dir().parent()?.parent()?.to_path_buf();
    let manifest = std::fs::read_to_string(root.join("Cargo.toml")).ok()?;
    manifest.contains("[workspace]").then_some(root)
}

fn legalis_names(text: &str) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    let bytes = text.as_bytes();
    let mut i = 0;
    while let Some(pos) = text[i..].find("LEGALIS_") {
        let start = i + pos;
        let mut end = start + "LEGALIS_".len();
        while end < bytes.len()
            && (bytes[end].is_ascii_uppercase()
                || bytes[end].is_ascii_digit()
                || bytes[end] == b'_')
        {
            end += 1;
        }
        names.insert(text[start..end].to_string());
        i = end;
    }
    names
}

fn check_file(path: &Path, known: &BTreeSet<String>, bad: &mut Vec<String>) {
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) => panic!("{}: {e}", path.display()),
    };
    for name in legalis_names(&text) {
        if !known.contains(&name) {
            bad.push(format!("{}: {name}", path.display()));
        }
    }
}

#[test]
fn deployment_files_only_set_names_the_server_reads() {
    let mut known: BTreeSet<String> = names_config_reads(&HashMap::new())
        .into_iter()
        .chain(names_compression_reads())
        .collect();
    known.retain(|n| n.starts_with("LEGALIS_"));

    let dir = crate_dir();
    let mut files = vec![
        dir.join("DEPLOYMENT.md"),
        dir.join("README.md"),
        dir.join("Dockerfile"),
        dir.join("docker-compose.yml"),
    ];
    let k8s = match std::fs::read_dir(dir.join("k8s")) {
        Ok(entries) => entries,
        Err(e) => panic!("k8s: {e}"),
    };
    files.extend(k8s.filter_map(|e| e.ok().map(|e| e.path())));
    if let Some(root) = workspace_root() {
        for name in [
            "Dockerfile",
            "Dockerfile.dev",
            "docker-compose.yml",
            "docker-compose.dev.yml",
            "DEPLOYMENT.md",
        ] {
            files.push(root.join(name));
        }
    }

    let mut bad = Vec::new();
    for file in &files {
        check_file(file, &known, &mut bad);
    }
    assert!(
        bad.is_empty(),
        "deployment files set variables the API server never reads: {bad:#?}"
    );
}
