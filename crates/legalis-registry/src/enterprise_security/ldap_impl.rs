//! [`LdapClient`] on `legalis_net::ldap` (RFC 4511 / 4513 / 4515).

use std::time::Duration;

use legalis_net::TlsOptions;
use legalis_net::ldap::{
    self as net_ldap, DN_PLACEHOLDER, Filter, GroupSearch, LdapAuthenticator, LdapConnection,
    LdapCredentials, LdapError, LdapTimeouts, LdapTlsMode, SearchEntry, SearchRequest, SearchScope,
    USER_PLACEHOLDER, escape_filter_value,
};

use super::*;
use crate::error::{ServiceError, ServiceResult};
use crate::runtime::block_on_dedicated;

/// Settings of an [`LdapClient`] beyond its [`LdapConfig`].
#[derive(Debug, Clone, Default)]
pub(super) struct LdapSettings {
    tls: Option<TlsOptions>,
    allow_cleartext_bind: bool,
}

/// The `{username}` / `{user_dn}` placeholders of [`LdapConfig`], as
/// legalis-net names them.
fn user_template(config: &LdapConfig) -> String {
    config
        .user_search_filter
        .replace("{username}", USER_PLACEHOLDER)
}

fn group_template(template: &str) -> String {
    template.replace("{user_dn}", DN_PLACEHOLDER)
}

/// The connection, credentials and templates of one call.
#[derive(Clone)]
struct Plan {
    client: net_ldap::LdapClient,
    base_dn: String,
    service: Option<LdapCredentials>,
    user_template: String,
    group_template: Option<String>,
}

impl Plan {
    fn new(config: &LdapConfig, settings: &LdapSettings) -> ServiceResult<Self> {
        if config.server_url.trim().is_empty() {
            return Err(ServiceError::not_configured("LDAP server URL"));
        }
        if config.base_dn.trim().is_empty() {
            return Err(ServiceError::not_configured("LDAP base DN"));
        }
        let mut builder = net_ldap::LdapClient::from_url(config.server_url.trim())?;
        if !config.use_tls {
            if config.server_url.trim_start().starts_with("ldaps:") {
                return Err(ServiceError::invalid(
                    "an ldaps:// URL with use_tls = false: choose one",
                ));
            }
            builder = builder
                .tls_mode(LdapTlsMode::Plaintext)
                .allow_cleartext_bind(settings.allow_cleartext_bind);
        }
        if let Some(tls) = &settings.tls {
            builder = builder.tls_options(tls.clone());
        }
        let limit = Duration::from_secs(config.timeout_seconds.max(1));
        builder = builder.timeouts(LdapTimeouts::uniform(limit));
        let service = match (&config.bind_dn, &config.bind_password) {
            (Some(dn), Some(password)) => Some(LdapCredentials::simple(dn, password)?),
            (Some(_), None) => {
                return Err(ServiceError::not_configured(
                    "password of the LDAP service account",
                ));
            }
            (None, _) => None,
        };
        let user_template = user_template(config);
        if !user_template.contains(USER_PLACEHOLDER) {
            return Err(ServiceError::invalid(
                "the user search filter needs a {username} placeholder",
            ));
        }
        let group_template = config.group_search_filter.as_deref().map(group_template);
        if let Some(template) = &group_template
            && !template.contains(DN_PLACEHOLDER)
        {
            return Err(ServiceError::invalid(
                "the group search filter needs a {user_dn} placeholder",
            ));
        }
        Ok(Self {
            client: builder.build()?,
            base_dn: config.base_dn.clone(),
            service,
            user_template,
            group_template,
        })
    }

    fn user_filter(&self, username: &str) -> ServiceResult<Filter> {
        Ok(Filter::parse(&self.user_template.replace(
            USER_PLACEHOLDER,
            &escape_filter_value(username),
        ))?)
    }

    async fn connect(&self) -> ServiceResult<LdapConnection> {
        let mut connection = self.client.connect().await?;
        if let Some(service) = &self.service {
            connection.bind(service).await?;
        }
        Ok(connection)
    }

    /// The groups of `entry` (by group search or its `memberOf` values).
    async fn groups(
        &self,
        connection: &mut LdapConnection,
        entry: &SearchEntry,
    ) -> ServiceResult<Vec<String>> {
        match &self.group_template {
            Some(template) => {
                let filter = Filter::parse(
                    &template.replace(DN_PLACEHOLDER, &escape_filter_value(entry.dn())),
                )?;
                let request = SearchRequest::new(&self.base_dn, filter)
                    .scope(SearchScope::Subtree)
                    .attributes(["cn"]);
                Ok(connection
                    .search(&request)
                    .await?
                    .entries()
                    .iter()
                    .map(|group| group.first_str("cn").unwrap_or(group.dn()).to_string())
                    .collect())
            }
            None => Ok(entry
                .values_str("memberOf")
                .into_iter()
                .map(str::to_string)
                .collect()),
        }
    }

    async fn authenticate(self, username: String, password: String) -> ServiceResult<LdapUser> {
        let mut builder = LdapAuthenticator::builder(self.client.clone(), &self.base_dn)
            .user_filter(&self.user_template);
        if let Some(service) = &self.service {
            builder = builder.service_account(service.clone());
        }
        if let Some(template) = &self.group_template {
            builder = builder.group_search(GroupSearch::new(&self.base_dn, template));
        }
        let user = builder.build()?.authenticate(&username, &password).await?;
        let mut result = to_user(user.entry(), &username);
        if self.group_template.is_some() {
            result.groups = user.groups().to_vec();
        }
        Ok(result)
    }

    async fn search_user(self, username: String) -> ServiceResult<Option<LdapUser>> {
        let filter = self.user_filter(&username)?;
        let mut connection = self.connect().await?;
        let request = SearchRequest::new(&self.base_dn, filter)
            .scope(SearchScope::Subtree)
            .size_limit(2);
        let entries = match connection.search(&request).await {
            Ok(result) => result.into_entries(),
            Err(err)
                if err.as_ldap().and_then(LdapError::result_code)
                    == Some(net_ldap::ResultCode::SizeLimitExceeded) =>
            {
                return Err(LdapError::AmbiguousUser.into_service());
            }
            Err(err) => return Err(err.into()),
        };
        let entry = match <[SearchEntry; 1]>::try_from(entries) {
            Ok([entry]) => entry,
            Err(entries) if entries.is_empty() => {
                connection.unbind().await?;
                return Ok(None);
            }
            Err(_) => return Err(LdapError::AmbiguousUser.into_service()),
        };
        let mut user = to_user(&entry, &username);
        user.groups = self.groups(&mut connection, &entry).await?;
        connection.unbind().await?;
        Ok(Some(user))
    }

    async fn user_groups(self, user_dn: String) -> ServiceResult<Vec<String>> {
        let mut connection = self.connect().await?;
        let groups = match &self.group_template {
            Some(_) => {
                let entry = SearchEntry::new(&user_dn, Vec::new());
                self.groups(&mut connection, &entry).await?
            }
            None => {
                let request = SearchRequest::new(&user_dn, Filter::present("objectClass"))
                    .scope(SearchScope::Base)
                    .attributes(["memberOf"]);
                let result = connection.search(&request).await?;
                let Some(entry) = result.entries().first() else {
                    return Err(LdapError::UserNotFound.into_service());
                };
                self.groups(&mut connection, entry).await?
            }
        };
        connection.unbind().await?;
        Ok(groups)
    }
}

trait IntoService {
    fn into_service(self) -> ServiceError;
}

impl IntoService for LdapError {
    fn into_service(self) -> ServiceError {
        legalis_net::NetError::from(self).into()
    }
}

/// An [`LdapUser`] from a directory entry: `mail`, `displayName`, and the
/// first UTF-8 value of every attribute.
fn to_user(entry: &SearchEntry, username: &str) -> LdapUser {
    let mut user = LdapUser::new(entry.dn().to_string(), username.to_string());
    user.email = entry.first_str("mail").map(str::to_string);
    user.display_name = entry.first_str("displayName").map(str::to_string);
    for attribute in entry.attributes() {
        if let Some(value) = attribute.str_values().next() {
            user.attributes
                .insert(attribute.name().to_string(), value.to_string());
        }
    }
    user.groups = entry
        .values_str("memberOf")
        .into_iter()
        .map(str::to_string)
        .collect();
    user
}

impl LdapClient {
    /// Verify the server certificate with `options` (trust anchors, client
    /// certificate) instead of the Mozilla roots.
    pub fn with_tls_options(self, options: TlsOptions) -> Self {
        lock(&self.settings).tls = Some(options);
        self
    }

    /// Allow sending passwords over a connection without TLS
    /// ([`LdapConfig::without_tls`]). Off by default: without it such a bind
    /// is refused before anything is sent.
    pub fn allow_cleartext_bind(self, allow: bool) -> Self {
        lock(&self.settings).allow_cleartext_bind = allow;
        self
    }

    fn plan(&self) -> ServiceResult<Plan> {
        let settings = lock(&self.settings).clone();
        Plan::new(&self.config, &settings)
    }

    /// Authenticate `username` with `password` (see
    /// [`LdapClient::authenticate`]).
    ///
    /// # Errors
    ///
    /// [`ServiceError::Network`] carrying the directory's answer: an
    /// `LdapError` with `invalidCredentials` for a wrong password, user not
    /// found, ambiguous user, empty password (refused before anything is
    /// sent), a refused clear-text bind, a failed service bind;
    /// [`ServiceError::NotConfigured`] for a missing URL, base DN or service
    /// password; [`ServiceError::InvalidInput`] for a filter without its
    /// placeholder.
    pub fn try_authenticate(&self, username: &str, password: &str) -> ServiceResult<LdapUser> {
        let plan = self.plan()?;
        let (username, password) = (username.to_string(), password.to_string());
        block_on_dedicated(plan.authenticate(username, password))?
    }

    /// [`LdapClient::try_authenticate`] for async callers.
    ///
    /// # Errors
    ///
    /// As for [`LdapClient::try_authenticate`].
    pub async fn authenticate_async(
        &self,
        username: &str,
        password: &str,
    ) -> ServiceResult<LdapUser> {
        self.plan()?
            .authenticate(username.to_string(), password.to_string())
            .await
    }

    /// Search for `username` (escaped, so `*` or `)` match literally),
    /// with the user's groups.
    ///
    /// # Errors
    ///
    /// [`ServiceError::InvalidInput`] for an empty name; an `LdapError`
    /// `AmbiguousUser` when more than one entry matches; network and
    /// directory errors as for [`LdapClient::try_authenticate`].
    pub fn try_search_user(&self, username: &str) -> ServiceResult<Option<LdapUser>> {
        if username.is_empty() {
            return Err(ServiceError::invalid("Username cannot be empty"));
        }
        let plan = self.plan()?;
        block_on_dedicated(plan.search_user(username.to_string()))?
    }

    /// [`LdapClient::try_search_user`] for async callers.
    ///
    /// # Errors
    ///
    /// As for [`LdapClient::try_search_user`].
    pub async fn search_user_async(&self, username: &str) -> ServiceResult<Option<LdapUser>> {
        if username.is_empty() {
            return Err(ServiceError::invalid("Username cannot be empty"));
        }
        self.plan()?.search_user(username.to_string()).await
    }

    /// The groups of `user_dn` (see [`LdapClient::get_user_groups`]).
    ///
    /// # Errors
    ///
    /// [`ServiceError::InvalidInput`] for an empty DN; an `LdapError`
    /// `UserNotFound` when, without a group filter, the entry does not
    /// exist; network and directory errors.
    pub fn try_get_user_groups(&self, user_dn: &str) -> ServiceResult<Vec<String>> {
        if user_dn.is_empty() {
            return Err(ServiceError::invalid("User DN cannot be empty"));
        }
        let plan = self.plan()?;
        block_on_dedicated(plan.user_groups(user_dn.to_string()))?
    }

    /// [`LdapClient::try_get_user_groups`] for async callers.
    ///
    /// # Errors
    ///
    /// As for [`LdapClient::try_get_user_groups`].
    pub async fn get_user_groups_async(&self, user_dn: &str) -> ServiceResult<Vec<String>> {
        if user_dn.is_empty() {
            return Err(ServiceError::invalid("User DN cannot be empty"));
        }
        self.plan()?.user_groups(user_dn.to_string()).await
    }
}
