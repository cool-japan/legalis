//! Request and answer types of the Consul client, and their strict
//! parsers.

use std::collections::BTreeMap;
use std::fmt;
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;
use serde::Deserialize;

/// The longest blocking wait Consul honours.
pub const MAX_WAIT: Duration = Duration::from_secs(600);
/// The most entries accepted in one answer.
pub const MAX_ENTRIES: usize = 100_000;
/// The largest KV value Consul stores by default (512 KiB).
pub const MAX_KV_VALUE: usize = 512 * 1024;
/// The longest key, service name or identifier accepted.
pub const MAX_NAME_LEN: usize = 512;
/// The most tags or metadata entries on a service.
pub const MAX_TAGS: usize = 64;

/// How a read is served by the Consul servers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[non_exhaustive]
pub enum Consistency {
    /// The leader answers (possibly stale during a leader change).
    #[default]
    Default,
    /// The leader confirms its leadership first (slower).
    Consistent,
    /// Any server answers, possibly stale (see [`QueryMeta::last_contact`]).
    Stale,
}

/// Options of a read: blocking query, datacenter, consistency.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct QueryOptions {
    pub(crate) index: Option<u64>,
    pub(crate) wait: Option<Duration>,
    pub(crate) datacenter: Option<String>,
    pub(crate) consistency: Consistency,
}

impl QueryOptions {
    /// A non-blocking read from the agent's datacenter.
    pub fn new() -> Self {
        Self::default()
    }

    /// Block until the data's index exceeds `index` or `wait` passes
    /// (capped at [`MAX_WAIT`]; Consul adds up to `wait / 16` of jitter).
    /// An index of 0 does not block.
    pub fn blocking(mut self, index: u64, wait: Duration) -> Self {
        self.index = Some(index);
        self.wait = Some(wait.min(MAX_WAIT));
        self
    }

    /// Query another datacenter.
    pub fn datacenter(mut self, datacenter: impl Into<String>) -> Self {
        self.datacenter = Some(datacenter.into());
        self
    }

    /// The consistency mode.
    pub fn consistency(mut self, consistency: Consistency) -> Self {
        self.consistency = consistency;
        self
    }

    /// The blocking index, if any.
    pub fn index(&self) -> Option<u64> {
        self.index
    }

    /// The blocking wait, if any.
    pub fn wait(&self) -> Option<Duration> {
        self.wait
    }
}

/// The metadata of a read (`X-Consul-*` headers).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct QueryMeta {
    pub(crate) index: Option<u64>,
    pub(crate) known_leader: bool,
    pub(crate) last_contact: Duration,
}

impl QueryMeta {
    /// `X-Consul-Index`: pass it to the next blocking query.
    pub fn index(&self) -> Option<u64> {
        self.index
    }

    /// `X-Consul-KnownLeader`.
    pub fn known_leader(&self) -> bool {
        self.known_leader
    }

    /// `X-Consul-LastContact`: how stale a stale read may be.
    pub fn last_contact(&self) -> Duration {
        self.last_contact
    }
}

/// A value and the metadata of the read that returned it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueryResult<T> {
    pub(crate) value: T,
    pub(crate) meta: QueryMeta,
}

impl<T> QueryResult<T> {
    /// The value.
    pub fn value(&self) -> &T {
        &self.value
    }

    /// The value, owned.
    pub fn into_value(self) -> T {
        self.value
    }

    /// The read's metadata.
    pub fn meta(&self) -> QueryMeta {
        self.meta
    }
}

/// The status of a health check.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[non_exhaustive]
pub enum CheckStatus {
    /// `passing`.
    Passing,
    /// `warning`.
    Warning,
    /// `critical`.
    Critical,
    /// `maintenance`.
    Maintenance,
    /// A status this crate does not know.
    Other(String),
}

impl CheckStatus {
    /// The API name.
    pub fn as_str(&self) -> &str {
        match self {
            Self::Passing => "passing",
            Self::Warning => "warning",
            Self::Critical => "critical",
            Self::Maintenance => "maintenance",
            Self::Other(s) => s,
        }
    }

    /// The status for an API name.
    pub fn parse(text: &str) -> Self {
        match text {
            "passing" => Self::Passing,
            "warning" => Self::Warning,
            "critical" => Self::Critical,
            "maintenance" => Self::Maintenance,
            other => Self::Other(other.to_string()),
        }
    }
}

impl fmt::Display for CheckStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A catalog node.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Node {
    pub(crate) name: String,
    pub(crate) address: String,
    pub(crate) datacenter: String,
    pub(crate) meta: BTreeMap<String, String>,
}

impl Node {
    /// The node name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The node address.
    pub fn address(&self) -> &str {
        &self.address
    }

    /// The datacenter.
    pub fn datacenter(&self) -> &str {
        &self.datacenter
    }

    /// The node metadata.
    pub fn meta(&self) -> &BTreeMap<String, String> {
        &self.meta
    }
}

/// A service instance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceInstance {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) tags: Vec<String>,
    pub(crate) address: String,
    pub(crate) port: u16,
    pub(crate) meta: BTreeMap<String, String>,
}

impl ServiceInstance {
    /// The instance id.
    pub fn id(&self) -> &str {
        &self.id
    }

    /// The service name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The tags.
    pub fn tags(&self) -> &[String] {
        &self.tags
    }

    /// The registered address (empty when the node address applies).
    pub fn address(&self) -> &str {
        &self.address
    }

    /// The port.
    pub fn port(&self) -> u16 {
        self.port
    }

    /// The service metadata.
    pub fn meta(&self) -> &BTreeMap<String, String> {
        &self.meta
    }
}

/// A health check result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HealthCheck {
    pub(crate) node: String,
    pub(crate) check_id: String,
    pub(crate) name: String,
    pub(crate) status: CheckStatus,
    pub(crate) service_id: String,
    pub(crate) output: String,
}

impl HealthCheck {
    /// The node.
    pub fn node(&self) -> &str {
        &self.node
    }

    /// The check id.
    pub fn check_id(&self) -> &str {
        &self.check_id
    }

    /// The check name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The status.
    pub fn status(&self) -> &CheckStatus {
        &self.status
    }

    /// The service the check belongs to (empty for node checks).
    pub fn service_id(&self) -> &str {
        &self.service_id
    }

    /// The last output.
    pub fn output(&self) -> &str {
        &self.output
    }
}

/// One instance from `/v1/health/service/:name`: node, service, checks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceEntry {
    pub(crate) node: Node,
    pub(crate) service: ServiceInstance,
    pub(crate) checks: Vec<HealthCheck>,
}

impl ServiceEntry {
    /// The node.
    pub fn node(&self) -> &Node {
        &self.node
    }

    /// The service instance.
    pub fn service(&self) -> &ServiceInstance {
        &self.service
    }

    /// The node and service checks.
    pub fn checks(&self) -> &[HealthCheck] {
        &self.checks
    }

    /// The address to connect to: the service address, or the node's when
    /// the service registered none.
    pub fn address(&self) -> &str {
        if self.service.address.is_empty() {
            &self.node.address
        } else {
            &self.service.address
        }
    }

    /// The port.
    pub fn port(&self) -> u16 {
        self.service.port
    }

    /// The worst status of the entry's checks (passing when it has none).
    pub fn aggregated_status(&self) -> CheckStatus {
        let rank = |s: &CheckStatus| match s {
            CheckStatus::Passing => 0,
            CheckStatus::Warning => 1,
            _ => 2,
        };
        self.checks
            .iter()
            .map(|c| &c.status)
            .max_by_key(|s| rank(s))
            .cloned()
            .unwrap_or(CheckStatus::Passing)
    }
}

/// A KV entry.
#[derive(Clone, PartialEq, Eq)]
pub struct KvPair {
    pub(crate) key: String,
    pub(crate) value: Option<Vec<u8>>,
    pub(crate) flags: u64,
    pub(crate) create_index: u64,
    pub(crate) modify_index: u64,
    pub(crate) lock_index: u64,
    pub(crate) session: Option<String>,
}

impl fmt::Debug for KvPair {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Values may be configuration secrets: only their length is shown.
        f.debug_struct("KvPair")
            .field("key", &self.key)
            .field("value_len", &self.value.as_ref().map(Vec::len))
            .field("flags", &self.flags)
            .field("modify_index", &self.modify_index)
            .finish_non_exhaustive()
    }
}

impl KvPair {
    /// The key.
    pub fn key(&self) -> &str {
        &self.key
    }

    /// The value (`None` for a key stored without one).
    pub fn value(&self) -> Option<&[u8]> {
        self.value.as_deref()
    }

    /// The flags.
    pub fn flags(&self) -> u64 {
        self.flags
    }

    /// The index that created the key.
    pub fn create_index(&self) -> u64 {
        self.create_index
    }

    /// The index of the last change: pass it as `cas` to change the key only
    /// if nobody else did.
    pub fn modify_index(&self) -> u64 {
        self.modify_index
    }

    /// How often a lock on the key was acquired.
    pub fn lock_index(&self) -> u64 {
        self.lock_index
    }

    /// The session holding a lock on the key.
    pub fn session(&self) -> Option<&str> {
        self.session.as_deref()
    }
}

// ---- answers ---------------------------------------------------------------

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawNode {
    #[serde(rename = "Node")]
    name: String,
    #[serde(default)]
    address: String,
    #[serde(default)]
    datacenter: String,
    #[serde(default)]
    meta: Option<BTreeMap<String, String>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawService {
    #[serde(rename = "ID")]
    id: String,
    #[serde(rename = "Service")]
    name: String,
    #[serde(default)]
    tags: Option<Vec<String>>,
    #[serde(default)]
    address: String,
    #[serde(default)]
    port: u16,
    #[serde(default)]
    meta: Option<BTreeMap<String, String>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawCheck {
    #[serde(default)]
    node: String,
    #[serde(rename = "CheckID")]
    check_id: String,
    #[serde(default)]
    name: String,
    status: String,
    #[serde(rename = "ServiceID", default)]
    service_id: String,
    #[serde(default)]
    output: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawEntry {
    node: RawNode,
    service: RawService,
    #[serde(default)]
    checks: Option<Vec<RawCheck>>,
}

fn check_count(len: usize) -> Result<(), String> {
    if len > MAX_ENTRIES {
        Err(format!("more than {MAX_ENTRIES} entries"))
    } else {
        Ok(())
    }
}

/// Parses a `/v1/health/service/:name` answer; entries are sorted by node
/// and service id so equal sets compare equal.
pub(crate) fn parse_health(body: &[u8]) -> Result<Vec<ServiceEntry>, String> {
    let raw: Vec<RawEntry> =
        serde_json::from_slice(body).map_err(|e| format!("health entries: {e}"))?;
    check_count(raw.len())?;
    let mut entries: Vec<ServiceEntry> = raw
        .into_iter()
        .map(|e| {
            let mut checks: Vec<HealthCheck> = e
                .checks
                .unwrap_or_default()
                .into_iter()
                .map(|c| HealthCheck {
                    node: c.node,
                    check_id: c.check_id,
                    name: c.name,
                    status: CheckStatus::parse(&c.status),
                    service_id: c.service_id,
                    output: c.output,
                })
                .collect();
            checks.sort_by(|a, b| a.check_id.cmp(&b.check_id));
            ServiceEntry {
                node: Node {
                    name: e.node.name,
                    address: e.node.address,
                    datacenter: e.node.datacenter,
                    meta: e.node.meta.unwrap_or_default(),
                },
                service: ServiceInstance {
                    id: e.service.id,
                    name: e.service.name,
                    tags: e.service.tags.unwrap_or_default(),
                    address: e.service.address,
                    port: e.service.port,
                    meta: e.service.meta.unwrap_or_default(),
                },
                checks,
            }
        })
        .collect();
    entries.sort_by(|a, b| {
        (a.node.name.as_str(), a.service.id.as_str())
            .cmp(&(b.node.name.as_str(), b.service.id.as_str()))
    });
    Ok(entries)
}

/// Parses a `/v1/catalog/services` answer.
pub(crate) fn parse_catalog_services(body: &[u8]) -> Result<BTreeMap<String, Vec<String>>, String> {
    let raw: BTreeMap<String, Option<Vec<String>>> =
        serde_json::from_slice(body).map_err(|e| format!("catalog services: {e}"))?;
    check_count(raw.len())?;
    Ok(raw
        .into_iter()
        .map(|(k, v)| (k, v.unwrap_or_default()))
        .collect())
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawCatalogService {
    node: String,
    #[serde(default)]
    address: String,
    #[serde(default)]
    datacenter: String,
    #[serde(rename = "ServiceID")]
    service_id: String,
    service_name: String,
    #[serde(default)]
    service_tags: Option<Vec<String>>,
    #[serde(default)]
    service_address: String,
    #[serde(default)]
    service_port: u16,
    #[serde(default)]
    service_meta: Option<BTreeMap<String, String>>,
    #[serde(default)]
    node_meta: Option<BTreeMap<String, String>>,
}

/// Parses a `/v1/catalog/service/:name` answer into entries without checks.
pub(crate) fn parse_catalog_service(body: &[u8]) -> Result<Vec<ServiceEntry>, String> {
    let raw: Vec<RawCatalogService> =
        serde_json::from_slice(body).map_err(|e| format!("catalog service: {e}"))?;
    check_count(raw.len())?;
    Ok(raw
        .into_iter()
        .map(|s| ServiceEntry {
            node: Node {
                name: s.node,
                address: s.address,
                datacenter: s.datacenter,
                meta: s.node_meta.unwrap_or_default(),
            },
            service: ServiceInstance {
                id: s.service_id,
                name: s.service_name,
                tags: s.service_tags.unwrap_or_default(),
                address: s.service_address,
                port: s.service_port,
                meta: s.service_meta.unwrap_or_default(),
            },
            checks: Vec::new(),
        })
        .collect())
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawKv {
    key: String,
    #[serde(default)]
    value: Option<String>,
    #[serde(default)]
    flags: u64,
    #[serde(default)]
    create_index: u64,
    #[serde(default)]
    modify_index: u64,
    #[serde(default)]
    lock_index: u64,
    #[serde(default)]
    session: Option<String>,
}

/// Parses a KV read answer.
pub(crate) fn parse_kv(body: &[u8]) -> Result<Vec<KvPair>, String> {
    let raw: Vec<RawKv> = serde_json::from_slice(body).map_err(|e| format!("KV entries: {e}"))?;
    check_count(raw.len())?;
    raw.into_iter()
        .map(|kv| {
            let value = kv
                .value
                .map(|v| {
                    if v.len() > MAX_KV_VALUE * 4 / 3 + 4 {
                        return Err("a value is too long".to_string());
                    }
                    B64.decode(v)
                        .map_err(|_| "a value is not base64".to_string())
                })
                .transpose()?;
            Ok(KvPair {
                key: kv.key,
                value,
                flags: kv.flags,
                create_index: kv.create_index,
                modify_index: kv.modify_index,
                lock_index: kv.lock_index,
                session: kv.session.filter(|s| !s.is_empty()),
            })
        })
        .collect()
}

/// Parses a `?keys` answer.
pub(crate) fn parse_keys(body: &[u8]) -> Result<Vec<String>, String> {
    let keys: Vec<String> = serde_json::from_slice(body).map_err(|e| format!("KV keys: {e}"))?;
    check_count(keys.len())?;
    Ok(keys)
}

/// Parses the `true` / `false` answer of a KV write or delete.
pub(crate) fn parse_bool(body: &[u8]) -> Result<bool, String> {
    match body.trim_ascii() {
        b"true" => Ok(true),
        b"false" => Ok(false),
        _ => Err("expected true or false".into()),
    }
}

/// Parses the `X-Consul-*` headers.
pub(crate) fn parse_meta(
    index: Option<&str>,
    known_leader: Option<&str>,
    last_contact: Option<&str>,
) -> Result<QueryMeta, String> {
    let index = index
        .map(|v| {
            v.trim()
                .parse::<u64>()
                .map_err(|_| "X-Consul-Index is not a number".to_string())
        })
        .transpose()?;
    let known_leader = known_leader.is_some_and(|v| v.trim() == "true");
    let last_contact = last_contact
        .and_then(|v| v.trim().parse::<u64>().ok())
        .map(Duration::from_millis)
        .unwrap_or_default();
    Ok(QueryMeta {
        index,
        known_leader,
        last_contact,
    })
}

// ---- requests --------------------------------------------------------------

/// A health check of a registered service.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct AgentCheck {
    pub(crate) id: Option<String>,
    pub(crate) name: Option<String>,
    pub(crate) kind: CheckKind,
    pub(crate) interval: Option<Duration>,
    pub(crate) timeout: Option<Duration>,
    pub(crate) deregister_after: Option<Duration>,
    pub(crate) notes: Option<String>,
    pub(crate) status: Option<CheckStatus>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum CheckKind {
    Http(String),
    Tcp(String),
    Ttl(Duration),
}

impl AgentCheck {
    fn new(kind: CheckKind, interval: Option<Duration>) -> Self {
        Self {
            id: None,
            name: None,
            kind,
            interval,
            timeout: None,
            deregister_after: None,
            notes: None,
            status: None,
        }
    }

    /// The agent GETs `url` every `interval`; 2xx is passing, 429 warning,
    /// anything else critical.
    pub fn http(url: impl Into<String>, interval: Duration) -> Self {
        Self::new(CheckKind::Http(url.into()), Some(interval))
    }

    /// The agent connects to `host:port` every `interval`.
    pub fn tcp(address: impl Into<String>, interval: Duration) -> Self {
        Self::new(CheckKind::Tcp(address.into()), Some(interval))
    }

    /// The service reports its own status (see
    /// [`crate::consul::ConsulClient::update_ttl_check`]) at least every
    /// `ttl`, or the check turns critical.
    pub fn ttl(ttl: Duration) -> Self {
        Self::new(CheckKind::Ttl(ttl), None)
    }

    /// The check id (default `service:<service id>` for the first check).
    pub fn id(mut self, id: impl Into<String>) -> Self {
        self.id = Some(id.into());
        self
    }

    /// The check name.
    pub fn name(mut self, name: impl Into<String>) -> Self {
        self.name = Some(name.into());
        self
    }

    /// The probe timeout (HTTP and TCP checks).
    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = Some(timeout);
        self
    }

    /// Deregister the service after it was critical this long.
    pub fn deregister_critical_after(mut self, after: Duration) -> Self {
        self.deregister_after = Some(after);
        self
    }

    /// Notes for operators.
    pub fn notes(mut self, notes: impl Into<String>) -> Self {
        self.notes = Some(notes.into());
        self
    }

    /// The initial status (default critical).
    pub fn initial_status(mut self, status: CheckStatus) -> Self {
        self.status = Some(status);
        self
    }

    pub(crate) fn to_json(&self) -> Result<serde_json::Value, String> {
        let mut map = serde_json::Map::new();
        if let Some(id) = &self.id {
            check_text("check id", id)?;
            map.insert("CheckID".into(), id.clone().into());
        }
        if let Some(name) = &self.name {
            check_text("check name", name)?;
            map.insert("Name".into(), name.clone().into());
        }
        match &self.kind {
            CheckKind::Http(url) => {
                let parsed = reqwest::Url::parse(url).map_err(|e| format!("the check URL: {e}"))?;
                if !matches!(parsed.scheme(), "http" | "https") {
                    return Err("the check URL must be http or https".into());
                }
                map.insert("HTTP".into(), url.clone().into());
            }
            CheckKind::Tcp(address) => {
                check_text("check address", address)?;
                map.insert("TCP".into(), address.clone().into());
            }
            CheckKind::Ttl(ttl) => {
                map.insert("TTL".into(), go_duration(*ttl)?.into());
            }
        }
        if let Some(interval) = self.interval {
            map.insert("Interval".into(), go_duration(interval)?.into());
        }
        if let Some(timeout) = self.timeout {
            map.insert("Timeout".into(), go_duration(timeout)?.into());
        }
        if let Some(after) = self.deregister_after {
            map.insert(
                "DeregisterCriticalServiceAfter".into(),
                go_duration(after)?.into(),
            );
        }
        if let Some(notes) = &self.notes {
            if notes.len() > 4096 {
                return Err("check notes are too long".into());
            }
            map.insert("Notes".into(), notes.clone().into());
        }
        if let Some(status) = &self.status {
            map.insert("Status".into(), status.as_str().into());
        }
        Ok(serde_json::Value::Object(map))
    }
}

/// A Go duration string (`1500ms`, `10s`); zero is refused.
pub(crate) fn go_duration(duration: Duration) -> Result<String, String> {
    if duration.is_zero() {
        return Err("a duration must be positive".into());
    }
    let millis = duration.as_millis();
    if millis == 0 {
        return Ok(format!("{}us", duration.as_micros().max(1)));
    }
    if millis.is_multiple_of(1000) {
        Ok(format!("{}s", millis / 1000))
    } else {
        Ok(format!("{millis}ms"))
    }
}

/// Names, ids and tags: 1 to [`MAX_NAME_LEN`] characters, no control
/// characters.
pub(crate) fn check_text(what: &str, text: &str) -> Result<(), String> {
    if text.is_empty() || text.len() > MAX_NAME_LEN || text.chars().any(char::is_control) {
        return Err(format!(
            "{what} must have 1 to {MAX_NAME_LEN} characters without control characters"
        ));
    }
    Ok(())
}

/// A service registration (`PUT /v1/agent/service/register`).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ServiceRegistration {
    pub(crate) name: String,
    pub(crate) id: Option<String>,
    pub(crate) tags: Vec<String>,
    pub(crate) address: Option<String>,
    pub(crate) port: Option<u16>,
    pub(crate) meta: BTreeMap<String, String>,
    pub(crate) checks: Vec<AgentCheck>,
}

impl ServiceRegistration {
    /// Register an instance of service `name`.
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            id: None,
            tags: Vec::new(),
            address: None,
            port: None,
            meta: BTreeMap::new(),
            checks: Vec::new(),
        }
    }

    /// The instance id (default: the name; must be unique on the agent).
    pub fn id(mut self, id: impl Into<String>) -> Self {
        self.id = Some(id.into());
        self
    }

    /// Add a tag.
    pub fn tag(mut self, tag: impl Into<String>) -> Self {
        self.tags.push(tag.into());
        self
    }

    /// The address (default: the agent's node address).
    pub fn address(mut self, address: impl Into<String>) -> Self {
        self.address = Some(address.into());
        self
    }

    /// The port.
    pub fn port(mut self, port: u16) -> Self {
        self.port = Some(port);
        self
    }

    /// Add a metadata entry.
    pub fn meta(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.meta.insert(key.into(), value.into());
        self
    }

    /// Add a health check.
    pub fn check(mut self, check: AgentCheck) -> Self {
        self.checks.push(check);
        self
    }

    /// The instance id that will be used.
    pub fn instance_id(&self) -> &str {
        self.id.as_deref().unwrap_or(&self.name)
    }

    pub(crate) fn to_json(&self) -> Result<serde_json::Value, String> {
        check_text("service name", &self.name)?;
        if let Some(id) = &self.id {
            check_text("service id", id)?;
        }
        if self.tags.len() > MAX_TAGS || self.meta.len() > MAX_TAGS {
            return Err(format!("at most {MAX_TAGS} tags and metadata entries"));
        }
        for tag in &self.tags {
            check_text("tag", tag)?;
        }
        for (k, v) in &self.meta {
            if k.is_empty()
                || k.len() > 128
                || !k
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
                || v.len() > 512
            {
                return Err("metadata keys are 1 to 128 letters, digits, '-' or '_', values at most 512 bytes".into());
            }
        }
        let mut map = serde_json::Map::new();
        map.insert("Name".into(), self.name.clone().into());
        if let Some(id) = &self.id {
            map.insert("ID".into(), id.clone().into());
        }
        if !self.tags.is_empty() {
            map.insert("Tags".into(), serde_json::json!(self.tags));
        }
        if let Some(address) = &self.address {
            check_text("address", address)?;
            map.insert("Address".into(), address.clone().into());
        }
        if let Some(port) = self.port {
            map.insert("Port".into(), port.into());
        }
        if !self.meta.is_empty() {
            map.insert("Meta".into(), serde_json::json!(self.meta));
        }
        if !self.checks.is_empty() {
            let checks = self
                .checks
                .iter()
                .map(AgentCheck::to_json)
                .collect::<Result<Vec<_>, _>>()?;
            map.insert("Checks".into(), serde_json::Value::Array(checks));
        }
        Ok(serde_json::Value::Object(map))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    const HEALTH: &str = r#"[
      {"Node":{"ID":"n1","Node":"node-b","Address":"10.0.0.2","Datacenter":"dc1","Meta":{"rack":"r2"},"CreateIndex":5,"ModifyIndex":6},
       "Service":{"ID":"web-2","Service":"web","Tags":["v1"],"Address":"","Meta":null,"Port":8080,"Weights":{"Passing":1,"Warning":1},"EnableTagOverride":false},
       "Checks":[{"Node":"node-b","CheckID":"serfHealth","Name":"Serf Health Status","Status":"passing","Output":"Agent alive","ServiceID":""},
                 {"Node":"node-b","CheckID":"service:web-2","Name":"web","Status":"warning","Output":"slow","ServiceID":"web-2"}]},
      {"Node":{"Node":"node-a","Address":"10.0.0.1","Datacenter":"dc1"},
       "Service":{"ID":"web-1","Service":"web","Tags":null,"Address":"192.168.0.1","Port":80},
       "Checks":null}
    ]"#;

    #[test]
    fn health_answers_parse_and_sort() {
        let entries = parse_health(HEALTH.as_bytes());
        assert!(entries.is_ok(), "{entries:?}");
        let entries = entries.unwrap_or_default();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].node().name(), "node-a");
        assert_eq!(entries[0].address(), "192.168.0.1");
        assert_eq!(entries[1].address(), "10.0.0.2");
        assert_eq!(entries[1].port(), 8080);
        assert_eq!(entries[1].aggregated_status(), CheckStatus::Warning);
        assert_eq!(entries[0].aggregated_status(), CheckStatus::Passing);
        assert_eq!(
            entries[1].node().meta().get("rack").map(String::as_str),
            Some("r2")
        );
        assert!(parse_health(b"{}").is_err());
        assert!(parse_health(br#"[{"Node":{},"Service":{}}]"#).is_err());
    }

    #[test]
    fn kv_and_meta_answers() {
        let kv = parse_kv(br#"[{"LockIndex":0,"Key":"a/b","Flags":7,"Value":"aGVsbG8=","CreateIndex":3,"ModifyIndex":9}]"#);
        assert!(
            matches!(&kv, Ok(v) if v[0].value() == Some(&b"hello"[..]) && v[0].flags() == 7 && v[0].modify_index() == 9)
        );
        assert!(!format!("{kv:?}").contains("hello"));
        assert!(parse_kv(br#"[{"Key":"a","Value":"!!"}]"#).is_err());
        assert!(
            matches!(parse_kv(br#"[{"Key":"a","Value":null}]"#), Ok(v) if v[0].value().is_none())
        );
        assert_eq!(parse_bool(b"true\n"), Ok(true));
        assert_eq!(parse_bool(b"false"), Ok(false));
        assert!(parse_bool(b"yes").is_err());
        let meta = parse_meta(Some("42"), Some("true"), Some("15"));
        assert_eq!(
            meta,
            Ok(QueryMeta {
                index: Some(42),
                known_leader: true,
                last_contact: Duration::from_millis(15)
            })
        );
        assert!(parse_meta(Some("-1"), None, None).is_err());
    }

    #[test]
    fn registrations_are_validated() {
        let ok = ServiceRegistration::new("web")
            .id("web-1")
            .tag("v1")
            .port(80)
            .meta("version", "1")
            .check(
                AgentCheck::http("http://127.0.0.1:80/health", Duration::from_secs(10))
                    .timeout(Duration::from_millis(1500)),
            )
            .check(
                AgentCheck::ttl(Duration::from_secs(30))
                    .deregister_critical_after(Duration::from_secs(600)),
            );
        let json = ok.to_json();
        assert!(json.is_ok(), "{json:?}");
        let json = json.unwrap_or_default();
        assert_eq!(json["Checks"][0]["Timeout"], "1500ms");
        assert_eq!(json["Checks"][1]["TTL"], "30s");
        assert_eq!(json["Checks"][1]["DeregisterCriticalServiceAfter"], "600s");
        assert!(ServiceRegistration::new("").to_json().is_err());
        assert!(
            ServiceRegistration::new("web")
                .meta("bad key", "v")
                .to_json()
                .is_err()
        );
        assert!(
            ServiceRegistration::new("web")
                .check(AgentCheck::http("ftp://x/", Duration::from_secs(1)))
                .to_json()
                .is_err()
        );
        assert!(
            ServiceRegistration::new("web")
                .check(AgentCheck::ttl(Duration::ZERO))
                .to_json()
                .is_err()
        );
    }

    proptest! {
        #[test]
        fn parsers_never_panic(bytes in proptest::collection::vec(any::<u8>(), 0..512)) {
            let _ = parse_health(&bytes);
            let _ = parse_catalog_services(&bytes);
            let _ = parse_catalog_service(&bytes);
            let _ = parse_kv(&bytes);
            let _ = parse_keys(&bytes);
            let _ = parse_bool(&bytes);
            let text = String::from_utf8_lossy(&bytes);
            let _ = parse_meta(Some(&text), Some(&text), Some(&text));
        }

        #[test]
        fn kv_values_round_trip(value in proptest::collection::vec(any::<u8>(), 0..300), flags in any::<u64>()) {
            let body = serde_json::json!([{ "Key": "k", "Value": B64.encode(&value), "Flags": flags, "ModifyIndex": 5 }]).to_string();
            let parsed = parse_kv(body.as_bytes());
            prop_assert!(parsed.is_ok());
            if let Ok(parsed) = parsed {
                prop_assert_eq!(parsed[0].value(), Some(value.as_slice()));
                prop_assert_eq!(parsed[0].flags(), flags);
            }
        }

        #[test]
        fn go_durations_are_exact(ms in 1_u64..10_000_000) {
            let text = go_duration(Duration::from_millis(ms));
            prop_assert!(text.is_ok());
            let text = text.unwrap_or_default();
            let back = if let Some(n) = text.strip_suffix("ms") {
                n.parse::<u64>().ok()
            } else {
                text.strip_suffix('s').and_then(|n| n.parse::<u64>().ok()).map(|s| s * 1000)
            };
            prop_assert_eq!(back, Some(ms));
        }
    }
}

#[cfg(test)]
mod mutation_tests {
    use super::*;
    use proptest::prelude::*;

    fn samples() -> Vec<Vec<u8>> {
        [
            &br#"[{"Node":{"Node":"node-a","Address":"10.0.0.1","Datacenter":"dc1","Meta":{"rack":"r2"}},"Service":{"ID":"web-1","Service":"web","Tags":["v1"],"Address":"192.168.0.1","Port":80,"Meta":{"k":"v"}},"Checks":[{"Node":"node-a","CheckID":"serfHealth","Name":"Serf","Status":"passing","Output":"ok","ServiceID":""}]}]"#[..],
            br#"[{"Node":"node-a","Address":"10.0.0.1","Datacenter":"dc1","ServiceID":"web-1","ServiceName":"web","ServiceTags":["v1"],"ServiceAddress":"","ServicePort":8080,"ServiceMeta":{}}]"#,
            br#"{"consul":[],"web":["v1","v2"]}"#,
            br#"[{"LockIndex":0,"Key":"a/b","Flags":7,"Value":"aGVsbG8=","CreateIndex":3,"ModifyIndex":9,"Session":"s"}]"#,
            br#"["a/","a/b","a/\u00e9"]"#,
            b"true",
        ]
        .iter()
        .map(|s| s.to_vec())
        .collect()
    }

    fn parse(data: &[u8]) {
        let _ = parse_health(data);
        let _ = parse_catalog_services(data);
        let _ = parse_catalog_service(data);
        let _ = parse_kv(data);
        let _ = parse_keys(data);
        let _ = parse_bool(data);
        let text = String::from_utf8_lossy(data);
        let _ = parse_meta(Some(&text), Some(&text), Some(&text));
    }

    /// Every truncation, bit flip and number edit (ports, flags and
    /// indexes at and beyond their limits, base64 lengths) of valid
    /// answers returns.
    #[test]
    fn every_mutation_of_valid_answers_returns() {
        for sample in samples() {
            for cut in crate::fuzz_support::every_truncation(&sample) {
                parse(cut);
            }
            for flipped in crate::fuzz_support::every_bit_flip(&sample) {
                parse(&flipped);
            }
            for edited in crate::fuzz_support::every_field_edit(&sample, true) {
                parse(&edited);
            }
        }
        // The largest possible last-contact value is a duration, not a
        // panic.
        let _ = parse_meta(Some("1"), Some("true"), Some(&u64::MAX.to_string()));
    }

    proptest! {
        #[test]
        fn structurally_mutated_answers_never_panic(
            data in crate::fuzz_support::one_mutated_text(samples()),
        ) {
            parse(&data);
        }
    }
}
