//! Role-Based Access Control (RBAC) for RDF data.
//!
//! This module provides comprehensive access control for RDF knowledge graphs:
//! - Role definition and management
//! - Permission-based access to graphs, resources, and operations
//! - User and group management
//! - Access control policy evaluation
//!
//! A role grants its permissions for every resource. Policies grant more, or
//! with [`RbacManager::add_deny_policy`] take away, for the resources that a
//! pattern matches; see [`RbacManager::check_permission`] for the order.

use crate::Triple;
use crate::rdf_io::standard_iri;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

/// Permission types for RDF operations.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Permission {
    /// Read triples
    Read,
    /// Write/create triples
    Write,
    /// Delete triples
    Delete,
    /// Execute SPARQL queries
    Query,
    /// Update via SPARQL UPDATE
    Update,
    /// Manage graph structure
    ManageGraph,
    /// Administer access control
    Admin,
}

impl Permission {
    /// Returns all available permissions.
    pub fn all() -> Vec<Permission> {
        vec![
            Permission::Read,
            Permission::Write,
            Permission::Delete,
            Permission::Query,
            Permission::Update,
            Permission::ManageGraph,
            Permission::Admin,
        ]
    }
}

/// A role with a set of permissions.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Role {
    /// Role ID
    pub id: String,
    /// Role name
    pub name: String,
    /// Description
    pub description: String,
    /// Permissions granted by this role
    pub permissions: HashSet<Permission>,
    /// Is this a system role (cannot be deleted)
    pub system_role: bool,
}

impl Role {
    /// Creates a new role.
    pub fn new(id: impl Into<String>, name: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            description: String::new(),
            permissions: HashSet::new(),
            system_role: false,
        }
    }

    /// Sets the description.
    pub fn with_description(mut self, description: impl Into<String>) -> Self {
        self.description = description.into();
        self
    }

    /// Adds a permission to the role.
    pub fn with_permission(mut self, permission: Permission) -> Self {
        self.permissions.insert(permission);
        self
    }

    /// Adds multiple permissions.
    pub fn with_permissions(mut self, permissions: Vec<Permission>) -> Self {
        self.permissions.extend(permissions);
        self
    }

    /// Marks as a system role.
    pub fn as_system_role(mut self) -> Self {
        self.system_role = true;
        self
    }

    /// Checks if the role has a specific permission.
    pub fn has_permission(&self, permission: Permission) -> bool {
        self.permissions.contains(&permission)
    }

    /// Creates a read-only role.
    pub fn read_only() -> Self {
        Self::new("reader", "Reader")
            .with_description("Read-only access to RDF data")
            .with_permissions(vec![Permission::Read, Permission::Query])
            .as_system_role()
    }

    /// Creates an editor role.
    pub fn editor() -> Self {
        Self::new("editor", "Editor")
            .with_description("Can read and modify RDF data")
            .with_permissions(vec![
                Permission::Read,
                Permission::Write,
                Permission::Query,
                Permission::Update,
            ])
            .as_system_role()
    }

    /// Creates an admin role.
    pub fn admin() -> Self {
        Self::new("admin", "Administrator")
            .with_description("Full access to RDF data and system")
            .with_permissions(Permission::all())
            .as_system_role()
    }
}

/// A user in the system.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct User {
    /// User ID
    pub id: String,
    /// Username
    pub username: String,
    /// Email
    pub email: String,
    /// Roles assigned to the user
    pub roles: HashSet<String>,
    /// Groups the user belongs to
    pub groups: HashSet<String>,
    /// User is active
    pub active: bool,
    /// Creation timestamp
    pub created_at: DateTime<Utc>,
}

impl User {
    /// Creates a new user.
    pub fn new(
        id: impl Into<String>,
        username: impl Into<String>,
        email: impl Into<String>,
    ) -> Self {
        Self {
            id: id.into(),
            username: username.into(),
            email: email.into(),
            roles: HashSet::new(),
            groups: HashSet::new(),
            active: true,
            created_at: Utc::now(),
        }
    }

    /// Adds a role to the user.
    pub fn add_role(&mut self, role_id: impl Into<String>) {
        self.roles.insert(role_id.into());
    }

    /// Removes a role from the user.
    pub fn remove_role(&mut self, role_id: &str) {
        self.roles.remove(role_id);
    }

    /// Adds the user to a group.
    pub fn add_to_group(&mut self, group_id: impl Into<String>) {
        self.groups.insert(group_id.into());
    }
}

/// A group of users.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Group {
    /// Group ID
    pub id: String,
    /// Group name
    pub name: String,
    /// Description
    pub description: String,
    /// Roles assigned to the group
    pub roles: HashSet<String>,
}

impl Group {
    /// Creates a new group.
    pub fn new(id: impl Into<String>, name: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            description: String::new(),
            roles: HashSet::new(),
        }
    }

    /// Adds a role to the group.
    pub fn add_role(&mut self, role_id: impl Into<String>) {
        self.roles.insert(role_id.into());
    }
}

/// Resource-level access control policy.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AccessPolicy {
    /// Policy ID
    pub id: String,
    /// Resource URI pattern, see [`AccessPolicy::matches_resource`]
    pub resource_pattern: String,
    /// Graph URI (optional, applies to specific graph)
    pub graph_uri: Option<String>,
    /// Permissions granted (or denied, see [`RbacManager::add_deny_policy`])
    pub permissions: HashSet<Permission>,
    /// Roles this policy applies to
    pub roles: HashSet<String>,
    /// Users this policy applies to, whatever their roles
    pub users: HashSet<String>,
    /// Priority (higher priority policies take precedence)
    pub priority: i32,
}

impl AccessPolicy {
    /// Creates a new access policy.
    pub fn new(id: impl Into<String>, resource_pattern: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            resource_pattern: resource_pattern.into(),
            graph_uri: None,
            permissions: HashSet::new(),
            roles: HashSet::new(),
            users: HashSet::new(),
            priority: 0,
        }
    }

    /// Sets the graph URI.
    pub fn for_graph(mut self, graph_uri: impl Into<String>) -> Self {
        self.graph_uri = Some(graph_uri.into());
        self
    }

    /// Adds a permission.
    pub fn with_permission(mut self, permission: Permission) -> Self {
        self.permissions.insert(permission);
        self
    }

    /// Adds a role.
    pub fn for_role(mut self, role_id: impl Into<String>) -> Self {
        self.roles.insert(role_id.into());
        self
    }

    /// Adds a user.
    pub fn for_user(mut self, user_id: impl Into<String>) -> Self {
        self.users.insert(user_id.into());
        self
    }

    /// Sets priority.
    pub fn with_priority(mut self, priority: i32) -> Self {
        self.priority = priority;
        self
    }

    /// Checks if a resource matches this policy's pattern.
    ///
    /// The pattern describes the whole URI, character by character; only `*`
    /// is special and stands for any text, `/` included. In front of the
    /// path a `*` stays inside of the host: `https://*.example/*` does not
    /// match `https://evil.test/x.example/`. A URI with the path segments `.`
    /// or `..` has to match as it is and after these are resolved, so
    /// `/public/../private` is not found under `/public/*`.
    pub fn matches_resource(&self, resource_uri: &str) -> bool {
        covers(&self.resource_pattern, resource_uri)
    }

    /// Whether a policy that denies has to be applied to a resource: unlike
    /// [`Self::matches_resource`], one of the [`spellings`] is enough.
    fn concerns_resource(&self, resource_uri: &str) -> bool {
        concerns(&self.resource_pattern, resource_uri)
    }

    /// Whether a policy that denies has to be applied to a request for a
    /// graph; one of the [`spellings`] is enough here as well.
    fn concerns_graph(&self, requested: Option<&str>) -> bool {
        let (Some(own), Some(requested)) = (&self.graph_uri, requested) else {
            return true;
        };
        let own = spellings(own);
        spellings(requested).iter().any(|name| own.contains(name))
    }
}

/// Whether a pattern covers a URI, see [`AccessPolicy::matches_resource`].
pub(crate) fn covers(pattern: &str, uri: &str) -> bool {
    glob(pattern, uri) && without_dot_segments(uri).is_none_or(|uri| glob(pattern, &uri))
}

/// Whether a pattern covers any of the [`spellings`] of a URI.
pub(crate) fn concerns(pattern: &str, uri: &str) -> bool {
    let patterns = spellings(pattern);
    spellings(uri)
        .iter()
        .any(|uri| patterns.iter().any(|pattern| glob(pattern, uri)))
}

/// The forms of a URI that lead to the same place: as it is, with a standard
/// prefix (`legalis:x`) written out, without dot segments, and as
/// [`normalised`].
fn spellings(uri: &str) -> Vec<String> {
    let mut all = vec![uri.to_string()];
    all.extend(standard_iri(uri));
    for at in 0..all.len() {
        all.extend(without_dot_segments(&all[at]));
        all.extend(normalised(&all[at]));
    }
    all
}

/// The usual form of a web address (RFC 3986, section 6.2): scheme and host
/// in lower case, without the default port, a user name or a dot at the end
/// of the host; unreserved characters without percent-encoding; a path
/// without dot segments and empty ones, at least `/`. `None` for a URI without a host.
fn normalised(uri: &str) -> Option<String> {
    let (front, rest) = split_authority(uri);
    let (scheme, authority) = front.split_once("://")?;
    let scheme = scheme.to_ascii_lowercase();
    let host = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host);
    let host = decode_unreserved(host).to_lowercase();
    let default_port = match scheme.as_str() {
        "http" => ":80",
        "https" => ":443",
        _ => ":",
    };
    let host = host.strip_suffix(default_port).unwrap_or(&host);
    let host = host.strip_suffix(':').unwrap_or(host);
    let host = host.strip_suffix('.').unwrap_or(host);
    let rest = decode_unreserved(rest);
    let (path, end) = rest.split_at(rest.find(['?', '#']).unwrap_or(rest.len()));
    let mut plain = String::with_capacity(path.len() + 1);
    if path.is_empty() {
        plain.push('/');
    }
    for c in path.chars() {
        if c != '/' || !plain.ends_with('/') {
            plain.push(c);
        }
    }
    let address = format!("{scheme}://{host}{plain}{end}");
    Some(without_dot_segments(&address).unwrap_or(address))
}

/// Writes percent-encoded letters, digits and `-._~` as they are, and the
/// other escapes in upper case.
fn decode_unreserved(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('%') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let digits = rest
            .get(1..3)
            .filter(|d| d.bytes().all(|b| b.is_ascii_hexdigit()));
        let Some(byte) = digits.and_then(|d| u8::from_str_radix(d, 16).ok()) else {
            out.push('%');
            rest = &rest[1..];
            continue;
        };
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            out.push(char::from(byte));
        } else {
            out.push_str(&rest[..3].to_ascii_uppercase());
        }
        rest = &rest[3..];
    }
    out.push_str(rest);
    out
}

/// Splits a URI in front of its path, query or fragment. A text without
/// `://` has no part in front.
fn split_authority(uri: &str) -> (&str, &str) {
    let Some(start) = uri.find("://").map(|at| at + 3) else {
        return ("", uri);
    };
    // The first of these characters is where the scheme ends, or the text
    // `://` is inside of a path or query.
    if uri.find(['/', '?', '#']) != Some(start - 2) {
        return ("", uri);
    }
    let end = uri[start..].find(['/', '?', '#']);
    uri.split_at(end.map_or(uri.len(), |end| start + end))
}

fn glob(pattern: &str, uri: &str) -> bool {
    let (pattern_front, pattern_path) = split_authority(pattern);
    if pattern_front.is_empty() {
        return wildcard(pattern, uri);
    }
    let (front, path) = split_authority(uri);
    // A user name could look like the host that the pattern begins with.
    (!front.contains('@') || pattern_front.contains('@'))
        && wildcard(pattern_front, front)
        && wildcard(pattern_path, path)
}

/// Compares a whole text with a pattern in which `*` stands for any text.
fn wildcard(pattern: &str, text: &str) -> bool {
    let Some((first, rest)) = pattern.split_once('*') else {
        return pattern == text;
    };
    let Some(mut text) = text.strip_prefix(first) else {
        return false;
    };
    let (middle, last) = rest.rsplit_once('*').unwrap_or(("", rest));
    // The first place of each part leaves the most text for the next ones.
    for part in middle.split('*') {
        match text.find(part) {
            Some(at) => text = &text[at + part.len()..],
            None => return false,
        }
    }
    text.ends_with(last)
}

/// A URI after the removal of dot segments from its path (RFC 3986, section
/// 5.2.4), which may be written with `%2E`; `None` when it has none.
fn without_dot_segments(uri: &str) -> Option<String> {
    let (mut front, mut rest) = split_authority(uri);
    if front.is_empty()
        && let Some(at) = uri.find([':', '/', '?', '#'])
        && uri[at..].starts_with(':')
    {
        (front, rest) = uri.split_at(at + 1);
    }
    let (path, end) = rest.split_at(rest.find(['?', '#']).unwrap_or(rest.len()));
    let dots = |segment: &str| {
        let segment = segment.to_ascii_lowercase().replace("%2e", ".");
        matches!(segment.as_str(), "." | "..").then_some(segment.len())
    };
    if !path.split('/').any(|segment| dots(segment).is_some()) {
        return None;
    }
    let mut kept: Vec<&str> = Vec::new();
    let mut directory = false;
    for segment in path.split('/') {
        let count = dots(segment);
        directory = count.is_some();
        match count {
            None => kept.push(segment),
            // The empty segment in front of the first slash stays.
            Some(2) if kept != [""] && kept.pop().is_some() && kept.is_empty() => kept.push(""),
            Some(_) => {}
        }
    }
    if directory {
        kept.push("");
    }
    Some(format!("{front}{}{end}", kept.join("/")))
}

struct Policy {
    denies: bool,
    policy: AccessPolicy,
}

/// RBAC manager for the knowledge graph.
pub struct RbacManager {
    /// All roles
    roles: HashMap<String, Role>,
    /// All users
    users: HashMap<String, User>,
    /// All groups
    groups: HashMap<String, Group>,
    /// Access policies in the order they are asked
    policies: Vec<Policy>,
}

impl RbacManager {
    /// Creates a new RBAC manager with default roles.
    pub fn new() -> Self {
        let mut roles = HashMap::new();

        let reader = Role::read_only();
        let editor = Role::editor();
        let admin = Role::admin();

        roles.insert(reader.id.clone(), reader);
        roles.insert(editor.id.clone(), editor);
        roles.insert(admin.id.clone(), admin);

        Self {
            roles,
            users: HashMap::new(),
            groups: HashMap::new(),
            policies: Vec::new(),
        }
    }

    /// Adds a role.
    pub fn add_role(&mut self, role: Role) -> Result<(), String> {
        if self.roles.contains_key(&role.id) {
            return Err(format!("Role {} already exists", role.id));
        }
        self.roles.insert(role.id.clone(), role);
        Ok(())
    }

    /// Removes a role, also from the users and groups that hold it, so that a
    /// role added later under the same ID has no holders from before.
    ///
    /// # Errors
    ///
    /// For a system role; and when a policy denies something to this role and
    /// someone holds it, since the holders would no longer be denied it. Take
    /// the role from them first ([`User::remove_role`],
    /// [`Self::get_group_mut`]).
    pub fn remove_role(&mut self, role_id: &str) -> Result<(), String> {
        if let Some(role) = self.roles.get(role_id)
            && role.system_role
        {
            return Err("Cannot remove system role".to_string());
        }
        let held = self.users.values().any(|user| user.roles.contains(role_id))
            || self
                .groups
                .values()
                .any(|group| group.roles.contains(role_id));
        if let Some(denying) = self
            .policies
            .iter()
            .find(|p| p.denies && p.policy.roles.contains(role_id))
            && held
        {
            return Err(format!(
                "Role {role_id} is held, and policy {} denies something to its holders",
                denying.policy.id
            ));
        }

        self.roles.remove(role_id);
        for user in self.users.values_mut() {
            user.roles.remove(role_id);
        }
        for group in self.groups.values_mut() {
            group.roles.remove(role_id);
        }
        Ok(())
    }

    /// Adds a user.
    pub fn add_user(&mut self, user: User) -> Result<(), String> {
        if self.users.contains_key(&user.id) {
            return Err(format!("User {} already exists", user.id));
        }
        self.users.insert(user.id.clone(), user);
        Ok(())
    }

    /// Gets a user.
    pub fn get_user(&self, user_id: &str) -> Option<&User> {
        self.users.get(user_id)
    }

    /// Gets a mutable user.
    pub fn get_user_mut(&mut self, user_id: &str) -> Option<&mut User> {
        self.users.get_mut(user_id)
    }

    /// Adds a group.
    pub fn add_group(&mut self, group: Group) -> Result<(), String> {
        if self.groups.contains_key(&group.id) {
            return Err(format!("Group {} already exists", group.id));
        }
        self.groups.insert(group.id.clone(), group);
        Ok(())
    }

    /// Gets a mutable group.
    pub fn get_group_mut(&mut self, group_id: &str) -> Option<&mut Group> {
        self.groups.get_mut(group_id)
    }

    /// Adds a policy that grants its permissions. A role in it has to be known
    /// to this manager to be granted anything.
    pub fn add_policy(&mut self, policy: AccessPolicy) {
        self.insert_policy(policy, false);
    }

    /// Adds a policy that takes its permissions away from its users and
    /// roles, for the resources it matches. For the resource and the graph, a
    /// name with a standard prefix and its full IRI are the same here, and so
    /// are the spellings of one web address: another case of the host, the
    /// default port, characters that need no percent-encoding, repeated
    /// slashes. A policy for one graph also applies when a request names no
    /// graph.
    ///
    /// ```
    /// use legalis_lod::rbac::{AccessPolicy, Permission, RbacManager, User};
    ///
    /// let mut manager = RbacManager::new();
    /// let mut user = User::new("u", "name", "u@example.org");
    /// user.add_role("reader");
    /// manager.add_user(user)?;
    /// manager.add_deny_policy(
    ///     AccessPolicy::new("sealed", "https://example.org/sealed/*")
    ///         .with_permission(Permission::Read)
    ///         .for_role("reader"),
    /// );
    /// let may_read = |uri| manager.check_permission("u", uri, Permission::Read, None);
    /// assert!(may_read("https://example.org/open/1"));
    /// assert!(!may_read("https://example.org/sealed/1"));
    /// # Ok::<(), String>(())
    /// ```
    pub fn add_deny_policy(&mut self, policy: AccessPolicy) {
        self.insert_policy(policy, true);
    }

    fn insert_policy(&mut self, policy: AccessPolicy, denies: bool) {
        self.policies.push(Policy { denies, policy });
        self.policies
            .sort_by_key(|p| (std::cmp::Reverse(p.policy.priority), !p.denies));
    }

    /// Checks if a user has a specific permission for a resource.
    ///
    /// Of the policies about this user (or a role of theirs), resource, graph
    /// and permission, the one with the highest priority decides; of equal
    /// ones, a policy that denies. Without such a policy the roles decide.
    ///
    /// Without a `graph_uri`, policies that grant something in one graph only
    /// do not apply, but those that deny something there do.
    pub fn check_permission(
        &self,
        user_id: &str,
        resource_uri: &str,
        permission: Permission,
        graph_uri: Option<&str>,
    ) -> bool {
        let user = match self.users.get(user_id) {
            Some(u) if u.active => u,
            _ => return false,
        };

        // Collect all roles for the user (direct + from groups)
        let mut all_roles = user.roles.clone();
        for group_id in &user.groups {
            if let Some(group) = self.groups.get(group_id) {
                all_roles.extend(group.roles.clone());
            }
        }

        // Check policies (higher priority first)
        for Policy { denies, policy } in &self.policies {
            // Check if policy applies to this graph and resource
            let matches = if *denies {
                policy.concerns_graph(graph_uri) && policy.concerns_resource(resource_uri)
            } else {
                policy
                    .graph_uri
                    .as_deref()
                    .is_none_or(|own| graph_uri == Some(own))
                    && policy.matches_resource(resource_uri)
            };
            if !matches {
                continue;
            }

            // Check if user or role matches
            let applies_to_user = policy.users.contains(user_id);
            let applies_to_role = policy
                .roles
                .iter()
                .any(|r| all_roles.contains(r) && (*denies || self.roles.contains_key(r)));

            if (applies_to_user || applies_to_role) && policy.permissions.contains(&permission) {
                return !denies;
            }
        }

        // Check role permissions (fallback)
        for role_id in &all_roles {
            if let Some(role) = self.roles.get(role_id)
                && role.has_permission(permission)
            {
                return true;
            }
        }

        false
    }

    /// Checks if a user can read a triple.
    pub fn can_read_triple(&self, user_id: &str, triple: &Triple, graph_uri: Option<&str>) -> bool {
        self.check_permission(user_id, &triple.subject, Permission::Read, graph_uri)
    }

    /// Filters triples based on read permissions.
    pub fn filter_readable_triples(
        &self,
        user_id: &str,
        triples: &[Triple],
        graph_uri: Option<&str>,
    ) -> Vec<Triple> {
        triples
            .iter()
            .filter(|t| self.can_read_triple(user_id, t, graph_uri))
            .cloned()
            .collect()
    }
}

impl Default for RbacManager {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::RdfValue;

    #[test]
    fn test_role_creation() {
        let role = Role::new("custom", "Custom Role")
            .with_description("A custom role")
            .with_permission(Permission::Read)
            .with_permission(Permission::Query);

        assert_eq!(role.id, "custom");
        assert_eq!(role.permissions.len(), 2);
        assert!(role.has_permission(Permission::Read));
        assert!(!role.has_permission(Permission::Write));
    }

    #[test]
    fn test_system_roles() {
        let reader = Role::read_only();
        assert!(reader.system_role);
        assert!(reader.has_permission(Permission::Read));
        assert!(!reader.has_permission(Permission::Write));

        let editor = Role::editor();
        assert!(editor.has_permission(Permission::Write));

        let admin = Role::admin();
        assert_eq!(admin.permissions.len(), Permission::all().len());
    }

    #[test]
    fn test_user_creation() {
        let mut user = User::new("user1", "testuser", "test@example.com");
        assert_eq!(user.id, "user1");
        assert!(user.active);

        user.add_role("reader");
        assert!(user.roles.contains("reader"));

        user.remove_role("reader");
        assert!(!user.roles.contains("reader"));
    }

    #[test]
    fn test_group_creation() {
        let mut group = Group::new("group1", "Test Group");
        group.add_role("editor");

        assert_eq!(group.id, "group1");
        assert!(group.roles.contains("editor"));
    }

    #[test]
    fn test_access_policy() {
        let policy = AccessPolicy::new("policy1", "http://example.org/*")
            .with_permission(Permission::Read)
            .for_role("reader")
            .with_priority(10);

        assert_eq!(policy.priority, 10);
        assert!(policy.matches_resource("http://example.org/resource1"));
        assert!(!policy.matches_resource("http://other.org/resource1"));
    }

    #[test]
    fn test_rbac_manager() {
        let mut manager = RbacManager::new();

        // Add user
        let mut user = User::new("user1", "testuser", "test@example.com");
        user.add_role("reader");
        manager.add_user(user).unwrap();

        assert!(manager.get_user("user1").is_some());

        // Try to add duplicate
        let user2 = User::new("user1", "duplicate", "dup@example.com");
        assert!(manager.add_user(user2).is_err());
    }

    #[test]
    fn test_permission_check() {
        let mut manager = RbacManager::new();

        let mut user = User::new("user1", "testuser", "test@example.com");
        user.add_role("reader");
        manager.add_user(user).unwrap();

        // Reader role has read permission
        assert!(manager.check_permission(
            "user1",
            "http://example.org/resource",
            Permission::Read,
            None
        ));

        // Reader role doesn't have write permission
        assert!(!manager.check_permission(
            "user1",
            "http://example.org/resource",
            Permission::Write,
            None
        ));
    }

    #[test]
    fn test_policy_based_access() {
        let mut manager = RbacManager::new();

        let mut user = User::new("user1", "testuser", "test@example.com");
        user.add_role("reader");
        manager.add_user(user).unwrap();

        // Add policy that grants write access to specific resource
        let policy = AccessPolicy::new("policy1", "http://example.org/special")
            .with_permission(Permission::Write)
            .for_user("user1");

        manager.add_policy(policy);

        // User should have write access to the special resource
        assert!(manager.check_permission(
            "user1",
            "http://example.org/special",
            Permission::Write,
            None
        ));

        // But not to other resources
        assert!(!manager.check_permission(
            "user1",
            "http://example.org/other",
            Permission::Write,
            None
        ));
    }

    #[test]
    fn test_group_permissions() {
        let mut manager = RbacManager::new();

        // Create group with editor role
        let mut group = Group::new("editors", "Editors Group");
        group.add_role("editor");
        manager.add_group(group).unwrap();

        // Create user and add to group
        let mut user = User::new("user1", "testuser", "test@example.com");
        user.add_to_group("editors");
        manager.add_user(user).unwrap();

        // User should have editor permissions through group
        assert!(manager.check_permission(
            "user1",
            "http://example.org/resource",
            Permission::Write,
            None
        ));
    }

    #[test]
    fn test_filter_readable_triples() {
        let mut manager = RbacManager::new();

        let mut user = User::new("user1", "testuser", "test@example.com");
        user.add_role("reader");
        manager.add_user(user).unwrap();

        let triples = vec![
            Triple {
                subject: "http://example.org/public".to_string(),
                predicate: "rdf:type".to_string(),
                object: RdfValue::Uri("owl:Class".to_string()),
            },
            Triple {
                subject: "http://example.org/private".to_string(),
                predicate: "rdf:type".to_string(),
                object: RdfValue::Uri("owl:Class".to_string()),
            },
        ];

        // All triples should be readable by default with reader role
        let readable = manager.filter_readable_triples("user1", &triples, None);
        assert_eq!(readable.len(), 2);
    }

    #[test]
    fn test_system_role_protection() {
        let mut manager = RbacManager::new();

        // Try to remove system role
        assert!(manager.remove_role("admin").is_err());
        assert!(manager.remove_role("reader").is_err());
    }

    #[test]
    fn test_inactive_user() {
        let mut manager = RbacManager::new();

        let mut user = User::new("user1", "testuser", "test@example.com");
        user.add_role("admin");
        user.active = false;
        manager.add_user(user).unwrap();

        // Inactive user should not have any permissions
        assert!(!manager.check_permission(
            "user1",
            "http://example.org/resource",
            Permission::Read,
            None
        ));
    }

    #[test]
    fn a_pattern_describes_the_whole_uri() {
        for (pattern, uri, expected) in [
            ("*", "urn:x", true),
            ("*", "https://a.example/b?c", true),
            ("https://a.example/*", "https://a.example/", true),
            ("https://a.example/*", "https://a.example", false),
            ("https://a.example/*", "http://a.example/b", false),
            (
                "https://a.example/*",
                "https://a.example.evil.test/b",
                false,
            ),
            ("https://a.example/*", "https://u@a.example/b", false),
            ("https://a.example*", "https://a.example.evil.test", true),
            ("https://a.example*", "https://a.example/b", false),
            ("https://*.example/*", "https://a.b.example/c", true),
            (
                "https://*.example/*",
                "https://evil.test/x.example/c",
                false,
            ),
            (
                "https://*.example/*",
                "https://evil.test?x.example/c",
                false,
            ),
            (
                "https://*.example/*",
                "https://evil.test#x.example/c",
                false,
            ),
            (
                "https://*.example/*",
                "https://evil.test@x.example/c",
                false,
            ),
            ("https://a.example/*.ttl", "https://a.example/b/c.ttl", true),
            (
                "https://a.example/*.ttl",
                "https://a.example/b.ttl.exe",
                false,
            ),
            ("https://a.example/x*x", "https://a.example/x", false),
            ("https://a.example/x*x", "https://a.example/xx", true),
            ("https://a.example/*a*a/", "https://a.example/ba/", false),
            ("https://a.example/*a*a/", "https://a.example/baca/", true),
            (
                "https://a.example/a?b[1].",
                "https://a.example/a?b[1].",
                true,
            ),
            ("https://a.example/a?b", "https://a.example/axb", false),
            ("legalis:*", "legalis:statute/民法", true),
            ("statute:1", "statute:10", false),
            ("", "urn:x", false),
        ] {
            let policy = AccessPolicy::new("p", pattern);
            assert_eq!(policy.matches_resource(uri), expected, "{pattern} {uri}");
        }
    }

    #[test]
    fn dot_segments_are_resolved_as_the_rfc_says() {
        // The first two are the examples of RFC 3986, section 5.2.4.
        for (uri, expected) in [
            ("/a/b/c/./../../g", Some("/a/g")),
            (
                "https://x/a/b/c/./../../g?q=/../#/./f",
                Some("https://x/a/g?q=/../#/./f"),
            ),
            ("https://x/a/..", Some("https://x/")),
            ("https://x/a/.", Some("https://x/a/")),
            ("https://x/../../a", Some("https://x/a")),
            ("https://x/a/%2e%2E/b", Some("https://x/b")),
            ("https://x/a/.%2e/b", Some("https://x/b")),
            ("legalis:public/../private/x", Some("legalis:/private/x")),
            ("legalis:/public/../private", Some("legalis:/private")),
            ("a/..", Some("/")),
            ("../a", Some("a")),
            ("https://x/a//../b", Some("https://x/a/b")),
            ("https://x/a/...", None),
            ("https://x/a?b=/../c", None),
            ("https://x", None),
        ] {
            assert_eq!(without_dot_segments(uri).as_deref(), expected, "{uri}");
        }
    }

    #[test]
    fn the_first_policy_that_applies_decides() {
        let policy = |id: &str, pattern: &str, priority: i32| {
            AccessPolicy::new(id, pattern)
                .with_permission(Permission::Read)
                .for_user("u")
                .with_priority(priority)
        };
        let manager = |role: Option<&str>| {
            let mut manager = RbacManager::new();
            let mut user = User::new("u", "name", "u@example.org");
            role.into_iter().for_each(|role| user.add_role(role));
            manager.add_user(user).unwrap();
            manager
        };
        let reads = |manager: &RbacManager, uri: &str| {
            manager.check_permission("u", uri, Permission::Read, None)
        };
        let (all, sealed, open) = ("https://x/*", "https://x/sealed/*", "https://x/sealed/1");

        // Denying outweighs the role, and the grant of the same priority.
        let mut m = manager(Some("admin"));
        m.add_policy(policy("grant", all, 0));
        m.add_deny_policy(policy("deny", sealed, 0));
        m.add_policy(policy("grant too", all, 0));
        assert!(reads(&m, "https://x/a") && !reads(&m, open));
        assert!(!reads(&m, "https://x/a/../sealed/1"));
        assert!(!reads(&m, "https://x/sealed/../a"));
        // Other permissions are not concerned.
        assert!(m.check_permission("u", open, Permission::Write, None));
        // An exception from it has a higher priority.
        m.add_policy(policy("exception", open, 1));
        assert!(reads(&m, open) && !reads(&m, "https://x/sealed/2"));

        // Without a role only the policies grant.
        let mut m = manager(None);
        m.add_deny_policy(policy("deny", sealed, -1));
        m.add_policy(policy("grant", all, 0));
        assert!(reads(&m, open) && !reads(&m, "https://y/a"));
    }

    /// A reader for whom one policy denies.
    fn reader_without(policy: AccessPolicy) -> RbacManager {
        let mut manager = RbacManager::new();
        let mut user = User::new("u", "name", "u@example.org");
        user.add_role("reader");
        manager.add_user(user).unwrap();
        manager.add_deny_policy(policy.with_permission(Permission::Read).for_role("reader"));
        manager
    }

    #[test]
    fn a_denied_name_is_denied_in_both_spellings() {
        let full = "https://legalis.dev/ontology#";
        for pattern in ["legalis:sealed/*".to_string(), format!("{full}sealed/*")] {
            let manager = reader_without(AccessPolicy::new("deny", pattern.clone()));
            let reads = |uri: &str| manager.check_permission("u", uri, Permission::Read, None);
            assert!(!reads("legalis:sealed/1"), "{pattern}");
            assert!(!reads(&format!("{full}sealed/1")), "{pattern}");
            assert!(reads("legalis:open/1") && reads(&format!("{full}open/1")));
        }
    }

    #[test]
    fn a_denied_graph_is_denied_in_both_spellings() {
        let full = "https://legalis.dev/ontology#sealed";
        for own in ["legalis:sealed", full] {
            let manager = reader_without(AccessPolicy::new("deny", "*").for_graph(own));
            let reads = |graph| manager.check_permission("u", "urn:x", Permission::Read, graph);
            assert!(
                !reads(Some("legalis:sealed")) && !reads(Some(full)),
                "{own}"
            );
            assert!(reads(Some("legalis:open")));
        }
        // One that grants stays with the name it was given.
        let mut manager = RbacManager::new();
        manager.add_user(User::new("u", "n", "e")).unwrap();
        manager.add_policy(
            AccessPolicy::new("grant", "*")
                .for_graph("legalis:open")
                .with_permission(Permission::Read)
                .for_user("u"),
        );
        let reads = |graph| manager.check_permission("u", "urn:x", Permission::Read, graph);
        assert!(reads(Some("legalis:open")) && !reads(Some("https://legalis.dev/ontology#open")));
    }

    #[test]
    fn web_addresses_have_one_normal_form() {
        for (uri, expected) in [
            (
                "HTTPS://User@EXAMPLE.org.:443/a//b/%7ec%2f",
                "https://example.org/a/b/~c%2F",
            ),
            ("http://example.org:80", "http://example.org/"),
            ("http://example.org:443/", "http://example.org:443/"),
            ("https://example.org:/%", "https://example.org/%"),
            (
                "https://example.org/a/%2e%2E//b?c//d%41",
                "https://example.org/b?c//dA",
            ),
            ("https://example.org/%é", "https://example.org/%é"),
        ] {
            assert_eq!(normalised(uri).as_deref(), Some(expected), "{uri}");
        }
        assert_eq!(normalised("urn:x"), None);
    }

    #[test]
    fn a_removed_role_leaves_nothing_behind() {
        let mut manager = RbacManager::new();
        manager.add_role(Role::new("clerk", "Clerk")).unwrap();
        let mut group = Group::new("office", "Office");
        group.add_role("clerk");
        manager.add_group(group).unwrap();
        let mut user = User::new("u", "n", "e");
        user.add_to_group("office");
        manager.add_user(user).unwrap();
        let clerk = |id: &str| {
            AccessPolicy::new(id, "*")
                .with_permission(Permission::Write)
                .for_role("clerk")
        };
        manager.add_policy(clerk("grant"));
        let writes = |m: &RbacManager| m.check_permission("u", "urn:x", Permission::Write, None);
        assert!(writes(&manager));
        manager.remove_role("clerk").unwrap();
        assert!(!writes(&manager));
        // Nobody holds a later role of the same name.
        manager.add_role(Role::new("clerk", "Other")).unwrap();
        assert!(!writes(&manager));

        // Its holders must not get rid of a denial with it.
        manager.add_deny_policy(clerk("deny"));
        manager.get_group_mut("office").unwrap().add_role("clerk");
        assert!(manager.remove_role("clerk").is_err());
        assert!(manager.roles.contains_key("clerk"));
        manager.get_group_mut("office").unwrap().roles.clear();
        assert!(manager.remove_role("clerk").is_ok());

        // A role that this manager does not know grants nothing.
        manager.get_user_mut("u").unwrap().add_role("unknown");
        manager.add_policy(
            AccessPolicy::new("p", "*")
                .with_permission(Permission::Write)
                .with_priority(1)
                .for_role("unknown"),
        );
        assert!(!writes(&manager));
    }

    #[test]
    fn leaving_out_the_graph_does_not_avoid_a_denial() {
        let manager = reader_without(AccessPolicy::new("deny", "*").for_graph("urn:g"));
        let reads = |graph| manager.check_permission("u", "urn:x", Permission::Read, graph);
        assert!(!reads(Some("urn:g")) && !reads(None));
        assert!(reads(Some("urn:other")));
    }

    proptest::proptest! {
        #[test]
        fn a_wildcard_is_the_text_between(parts in proptest::collection::vec("[ab/.%2?:é]{0,4}", 1..5), between in "[ab/.%2?:é]{0,6}") {
            let pattern = parts.join("*");
            proptest::prop_assert!(wildcard(&pattern, &parts.join(&between)));
            let regex = parts.iter().map(|part| regex::escape(part)).collect::<Vec<_>>().join("(?s:.*)");
            let regex = regex::Regex::new(&format!("^{regex}$")).unwrap();
            proptest::prop_assert_eq!(wildcard(&pattern, &between), regex.is_match(&between));
            for spelling in spellings(&format!("https://x/{between}")) {
                let normal = normalised(&spelling).unwrap();
                proptest::prop_assert_eq!(normalised(&normal), Some(normal.clone()));
            }
            if let Some(resolved) = without_dot_segments(&between) {
                proptest::prop_assert_eq!(without_dot_segments(&resolved), None);
            }
        }
    }
}
