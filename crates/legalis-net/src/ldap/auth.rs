//! Directory authentication: find the user's entry with a service account,
//! bind as that entry with the user's password, collect group membership.

use std::fmt;

use crate::error::NetError;

use super::client::{LdapClient, LdapConnection};
use super::error::{LdapError, LdapOperation, ResultCode};
use super::escape::escape_filter_value;
use super::filter::Filter;
use super::types::{LdapCredentials, SearchEntry, SearchRequest, SearchScope};

/// Placeholder for the user name in [`LdapAuthenticatorBuilder::user_filter`].
pub const USER_PLACEHOLDER: &str = "{user}";
/// Placeholder for the user's DN in [`GroupSearch::new`].
pub const DN_PLACEHOLDER: &str = "{dn}";

/// Where and how to look up the groups of an authenticated user.
///
/// ```
/// use legalis_net::ldap::GroupSearch;
///
/// let groups = GroupSearch::new("ou=groups,dc=example,dc=org", "(member={dn})")
///     .name_attribute("cn");
/// # drop(groups);
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupSearch {
    base: String,
    filter_template: String,
    scope: SearchScope,
    name_attribute: String,
}

impl GroupSearch {
    /// Search under `base` with `filter_template`, in which every `{dn}`
    /// is replaced by the user's DN, filter-escaped.
    pub fn new(base: impl Into<String>, filter_template: impl Into<String>) -> Self {
        Self {
            base: base.into(),
            filter_template: filter_template.into(),
            scope: SearchScope::Subtree,
            name_attribute: "cn".to_string(),
        }
    }

    /// The scope of the group search (default subtree).
    pub fn scope(mut self, scope: SearchScope) -> Self {
        self.scope = scope;
        self
    }

    /// The attribute that names a group (default `cn`). Groups without it
    /// are reported by DN.
    pub fn name_attribute(mut self, attribute: impl Into<String>) -> Self {
        self.name_attribute = attribute.into();
        self
    }
}

/// Builder for [`LdapAuthenticator`].
#[derive(Debug, Clone)]
pub struct LdapAuthenticatorBuilder {
    client: LdapClient,
    base_dn: String,
    service: Option<LdapCredentials>,
    user_filter: String,
    scope: SearchScope,
    attributes: Vec<String>,
    groups: Option<GroupSearch>,
}

impl LdapAuthenticatorBuilder {
    /// Bind as this service account before searching (recommended; without
    /// it the user search runs anonymously).
    pub fn service_account(mut self, credentials: LdapCredentials) -> Self {
        self.service = Some(credentials);
        self
    }

    /// The filter that finds a user, with [`USER_PLACEHOLDER`] where the
    /// (escaped) user name goes. Default `(uid={user})`; Active Directory
    /// uses `(sAMAccountName={user})`.
    pub fn user_filter(mut self, template: impl Into<String>) -> Self {
        self.user_filter = template.into();
        self
    }

    /// The scope of the user search (default subtree).
    pub fn scope(mut self, scope: SearchScope) -> Self {
        self.scope = scope;
        self
    }

    /// The attributes returned for the user (default: all user
    /// attributes).
    pub fn attributes<S: Into<String>>(mut self, attributes: impl IntoIterator<Item = S>) -> Self {
        self.attributes = attributes.into_iter().map(Into::into).collect();
        self
    }

    /// Also look up the user's groups.
    pub fn group_search(mut self, groups: GroupSearch) -> Self {
        self.groups = Some(groups);
        self
    }

    /// Build the authenticator.
    ///
    /// # Errors
    ///
    /// [`NetError::NotConfigured`] for an empty base DN;
    /// [`LdapError::InvalidFilter`] when a template lacks its placeholder
    /// or does not parse.
    pub fn build(self) -> Result<LdapAuthenticator, NetError> {
        if self.base_dn.trim().is_empty() {
            return Err(NetError::not_configured("LDAP user search base DN"));
        }
        check_template(&self.user_filter, USER_PLACEHOLDER)?;
        if let Some(groups) = &self.groups {
            if groups.base.trim().is_empty() {
                return Err(NetError::not_configured("LDAP group search base DN"));
            }
            check_template(&groups.filter_template, DN_PLACEHOLDER)?;
        }
        Ok(LdapAuthenticator {
            client: self.client,
            base_dn: self.base_dn,
            service: self.service,
            user_filter: self.user_filter,
            scope: self.scope,
            attributes: self.attributes,
            groups: self.groups,
        })
    }
}

fn check_template(template: &str, placeholder: &str) -> Result<(), NetError> {
    if !template.contains(placeholder) {
        return Err(LdapError::InvalidFilter {
            position: 0,
            reason: format!("the filter template must contain {placeholder}"),
        }
        .into());
    }
    Filter::parse(&template.replace(placeholder, "x")).map(|_| ())
}

/// The result of a successful [`LdapAuthenticator::authenticate`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthenticatedUser {
    entry: SearchEntry,
    groups: Vec<String>,
}

impl AuthenticatedUser {
    /// The user's DN (the identity the password was verified for).
    pub fn dn(&self) -> &str {
        self.entry.dn()
    }

    /// The user's entry, with the configured attributes (for example
    /// `mail`, `displayName`, `memberOf`).
    pub fn entry(&self) -> &SearchEntry {
        &self.entry
    }

    /// The names of the groups found by the [`GroupSearch`] (empty when
    /// none is configured).
    pub fn groups(&self) -> &[String] {
        &self.groups
    }
}

/// Authenticates users against a directory, the way most applications do:
///
/// 1. bind as the service account (if configured);
/// 2. search for exactly one entry matching the user filter, with the user
///    name escaped (RFC 4515), so `*` or `)` in a name match literally;
/// 3. bind as that entry's DN with the user's password (an empty password
///    is refused before anything is sent);
/// 4. look up the groups (optional), as the service account if one is
///    configured, otherwise as the user.
///
/// Every failure is a typed error: [`LdapError::UserNotFound`],
/// [`LdapError::AmbiguousUser`], an [`LdapError::Operation`] with
/// [`ResultCode::InvalidCredentials`] for a wrong password,
/// [`LdapError::ServiceBindFailed`] for a broken service account.
///
/// ```
/// # #[tokio::main(flavor = "current_thread")]
/// # async fn main() -> Result<(), Box<dyn std::error::Error>> {
/// use legalis_net::ldap::{GroupSearch, LdapAuthenticator, LdapClient, LdapCredentials};
/// use legalis_net::test_util::ldap::{DirectoryEntry, MockLdapServer};
///
/// let server = MockLdapServer::builder()
///     .entry(DirectoryEntry::new("cn=svc,dc=example,dc=org").password("svc-secret"))
///     .entry(DirectoryEntry::new("uid=bob,ou=people,dc=example,dc=org")
///         .attribute("uid", ["bob"])
///         .attribute("mail", ["bob@example.org"])
///         .password("hunter2"))
///     .entry(DirectoryEntry::new("cn=editors,ou=groups,dc=example,dc=org")
///         .attribute("cn", ["editors"])
///         .attribute("member", ["uid=bob,ou=people,dc=example,dc=org"]))
///     .start()?;
/// let client = LdapClient::builder("localhost")
///     .port(server.port())
///     .tls_options(server.tls_options())
///     .build()?;
/// let authenticator = LdapAuthenticator::builder(client, "ou=people,dc=example,dc=org")
///     .service_account(LdapCredentials::simple("cn=svc,dc=example,dc=org", "svc-secret")?)
///     .group_search(GroupSearch::new("ou=groups,dc=example,dc=org", "(member={dn})"))
///     .build()?;
///
/// let user = authenticator.authenticate("bob", "hunter2").await?;
/// assert_eq!(user.dn(), "uid=bob,ou=people,dc=example,dc=org");
/// assert_eq!(user.entry().first_str("mail"), Some("bob@example.org"));
/// assert_eq!(user.groups(), ["editors"]);
///
/// let wrong = authenticator.authenticate("bob", "guess").await.err().ok_or("rejected")?;
/// assert!(wrong.as_ldap().is_some_and(|e| e.is_invalid_credentials()));
/// # Ok(())
/// # }
/// ```
#[derive(Clone)]
pub struct LdapAuthenticator {
    client: LdapClient,
    base_dn: String,
    service: Option<LdapCredentials>,
    user_filter: String,
    scope: SearchScope,
    attributes: Vec<String>,
    groups: Option<GroupSearch>,
}

impl fmt::Debug for LdapAuthenticator {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LdapAuthenticator")
            .field("client", &self.client)
            .field("base_dn", &self.base_dn)
            .field("service", &self.service)
            .field("user_filter", &self.user_filter)
            .field("groups", &self.groups)
            .finish_non_exhaustive()
    }
}

impl LdapAuthenticator {
    /// Start configuring an authenticator that searches for users under
    /// `base_dn`.
    pub fn builder(client: LdapClient, base_dn: impl Into<String>) -> LdapAuthenticatorBuilder {
        LdapAuthenticatorBuilder {
            client,
            base_dn: base_dn.into(),
            service: None,
            user_filter: "(uid={user})".to_string(),
            scope: SearchScope::Subtree,
            attributes: Vec::new(),
            groups: None,
        }
    }

    /// The filter used to find `username` (the name escaped and
    /// substituted into the template).
    ///
    /// # Errors
    ///
    /// [`LdapError::InvalidFilter`] if the substituted template does not
    /// parse (it was checked when the authenticator was built).
    pub fn user_filter_for(&self, username: &str) -> Result<Filter, NetError> {
        Filter::parse(
            &self
                .user_filter
                .replace(USER_PLACEHOLDER, &escape_filter_value(username)),
        )
    }

    /// Verify `password` for `username` and return the user's entry and
    /// groups.
    ///
    /// # Errors
    ///
    /// [`NetError::InvalidRequest`] for an empty user name and
    /// [`LdapError::EmptyPassword`] for an empty password (nothing sent);
    /// [`LdapError::UserNotFound`], [`LdapError::AmbiguousUser`];
    /// [`LdapError::Operation`] with [`ResultCode::InvalidCredentials`]
    /// for a wrong password; [`LdapError::ServiceBindFailed`]; the errors of
    /// [`LdapClient::connect`], [`LdapConnection::bind`] and
    /// [`LdapConnection::search`].
    pub async fn authenticate(
        &self,
        username: &str,
        password: &str,
    ) -> Result<AuthenticatedUser, NetError> {
        if username.is_empty() {
            return Err(NetError::invalid_request("the user name is empty"));
        }
        if password.is_empty() {
            return Err(LdapError::EmptyPassword.into());
        }
        let filter = self.user_filter_for(username)?;
        let mut connection = self.client.connect().await?;
        self.service_bind(&mut connection).await?;

        let request = SearchRequest::new(&self.base_dn, filter)
            .scope(self.scope)
            .attributes(self.attributes.iter().cloned())
            .size_limit(2);
        let entries = match connection.search(&request).await {
            Ok(result) => result.into_entries(),
            Err(e)
                if e.as_ldap().and_then(LdapError::result_code)
                    == Some(ResultCode::SizeLimitExceeded) =>
            {
                return Err(LdapError::AmbiguousUser.into());
            }
            Err(e) => return Err(e),
        };
        let entry = match <[SearchEntry; 1]>::try_from(entries) {
            Ok([entry]) => entry,
            Err(entries) if entries.is_empty() => return Err(LdapError::UserNotFound.into()),
            Err(_) => return Err(LdapError::AmbiguousUser.into()),
        };

        let user = LdapCredentials::simple(entry.dn(), password)?;
        connection.bind(&user).await?;
        tracing::info!(dn = entry.dn(), "LDAP user authenticated");

        let groups = match &self.groups {
            Some(groups) => {
                self.service_bind(&mut connection).await?;
                let filter = Filter::parse(
                    &groups
                        .filter_template
                        .replace(DN_PLACEHOLDER, &escape_filter_value(entry.dn())),
                )?;
                let request = SearchRequest::new(&groups.base, filter)
                    .scope(groups.scope)
                    .attributes([groups.name_attribute.as_str()]);
                connection
                    .search(&request)
                    .await?
                    .entries()
                    .iter()
                    .map(|group| {
                        group
                            .first_str(&groups.name_attribute)
                            .unwrap_or(group.dn())
                            .to_string()
                    })
                    .collect()
            }
            None => Vec::new(),
        };
        connection.unbind().await?;
        Ok(AuthenticatedUser { entry, groups })
    }

    async fn service_bind(&self, connection: &mut LdapConnection) -> Result<(), NetError> {
        let Some(service) = &self.service else {
            return Ok(());
        };
        match connection.bind(service).await {
            Ok(()) => Ok(()),
            Err(NetError::Ldap(error)) => match *error {
                LdapError::Operation {
                    operation: LdapOperation::Bind,
                    code,
                    message,
                    ..
                } => Err(LdapError::ServiceBindFailed { code, message }.into()),
                other => Err(other.into()),
            },
            Err(e) => Err(e),
        }
    }
}
