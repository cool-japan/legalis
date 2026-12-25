//! Enterprise security: directory authentication (LDAP / Active Directory),
//! single sign-on (OpenID Connect, SAML 2.0), key management behind an
//! HSM-style client, a tamper-evident audit log and field-level encryption.
//!
//! Every operation here does the real work or returns an error:
//!
//! - [`LdapClient`] speaks LDAPv3 (RFC 4511) through `legalis_net::ldap`:
//!   StartTLS or LDAPS with certificate verification, simple binds, searches
//!   with RFC 4515-escaped user input. A wrong password is an error from the
//!   directory, never a local decision.
//! - [`SsoManager`] runs the OpenID Connect authorization-code flow with PKCE
//!   (`legalis_net::oidc`) and, with the cargo feature `saml`, SAML 2.0 Web
//!   Browser SSO (`legalis_net::saml`). A login is two steps,
//!   [`SsoManager::begin_login`] and [`SsoManager::complete_login`], and the
//!   value that binds them ([`LoginRequest::session_binding`]) must be kept in
//!   the user's own session. Plain OAuth 2.0 authorizes, it does not
//!   authenticate a user, so it is refused as unsupported.
//! - [`HsmClient`] performs its operations with a
//!   `legalis_crypto::keystore::KeyBackend`: an in-memory or passphrase-wrapped
//!   software store, AWS KMS (feature `kms-aws`) or Azure Key Vault (feature
//!   `kms-azure`). PKCS#11 modules and AWS CloudHSM need native drivers and
//!   are refused as unsupported in this Pure Rust crate; a driver can be
//!   plugged in through [`HsmClient::with_backend`].
//! - [`TamperProofLogEntry::sign`] makes an HMAC-SHA256 tag (legalis-crypto)
//!   that never contains the key, and [`TamperProofLog::verify_chain`]
//!   rejects stripped signatures and a chain that does not start at genesis;
//!   signed checkpoints ([`TamperProofLog::checkpoint`]) show that entries
//!   were removed from its end.
//! - [`FieldEncryptionManager`] seals values with AEAD envelopes bound to the
//!   field name and key id, with keys from a legalis-crypto key ring or from
//!   an [`HsmClient`] data key.
//!
//! Errors of the new entry points are [`crate::ServiceError`]; the 0.1.6
//! entry points keep their `Result<_, String>` signatures and return the
//! error's text (an absent capability keeps the `not configured: ` /
//! `unsupported: ` prefix).

use super::*;

use crate::sync_util::lock;

mod field_crypto;
mod hsm_impl;
mod ldap_impl;
mod log_checkpoint;
mod log_mac;
mod sso_impl;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_crypto;
#[cfg(test)]
mod tests_hsm;
#[cfg(test)]
mod tests_ldap;
#[cfg(test)]
mod tests_sso;

pub use hsm_impl::HsmConnectOptions;
pub use log_checkpoint::{AUDIT_LOG_CHECKPOINT_VERSION, AuditLogCheckpoint};
pub use log_mac::ENTRY_MAC_PREFIX;
pub use sso_impl::{LoginRequest, MAX_PENDING_LOGINS, SsoProviderOptions};

/// LDAP/Active Directory configuration.
///
/// `Debug` hides the bind password.
#[derive(Clone, Serialize, Deserialize)]
pub struct LdapConfig {
    /// LDAP server URL: `ldap://host[:port]` (StartTLS) or
    /// `ldaps://host[:port]` (TLS from the first byte).
    pub server_url: String,
    /// Base DN for user and group searches (e.g., "dc=example,dc=com")
    pub base_dn: String,
    /// DN of the service account that searches the directory. Without it
    /// the searches are anonymous (the directory decides whether that is
    /// allowed).
    pub bind_dn: Option<String>,
    /// Password of the service account.
    pub bind_password: Option<String>,
    /// User search filter with `{username}` (or `{user}`) where the
    /// RFC 4515-escaped user name goes, e.g. `(uid={username})`.
    pub user_search_filter: String,
    /// Group search filter with `{user_dn}` (or `{dn}`) where the escaped
    /// user DN goes, e.g. `(member={user_dn})`. Without it the groups are
    /// read from the user's `memberOf` attribute.
    pub group_search_filter: Option<String>,
    /// Limit in seconds for connecting, the TLS handshake and each
    /// operation.
    pub timeout_seconds: u64,
    /// Protect the connection with TLS (StartTLS for `ldap://`, implicit
    /// for `ldaps://`). Without TLS a password is sent only when the client
    /// was built with [`LdapClient::allow_cleartext_bind`].
    pub use_tls: bool,
}

impl std::fmt::Debug for LdapConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LdapConfig")
            .field("server_url", &self.server_url)
            .field("base_dn", &self.base_dn)
            .field("bind_dn", &self.bind_dn)
            .field(
                "bind_password",
                &self
                    .bind_password
                    .as_ref()
                    .map(|_| legalis_net::redact::REDACTED),
            )
            .field("user_search_filter", &self.user_search_filter)
            .field("group_search_filter", &self.group_search_filter)
            .field("timeout_seconds", &self.timeout_seconds)
            .field("use_tls", &self.use_tls)
            .finish()
    }
}

impl LdapConfig {
    /// Create a new LDAP configuration.
    pub fn new(server_url: String, base_dn: String) -> Self {
        Self {
            server_url,
            base_dn,
            bind_dn: None,
            bind_password: None,
            user_search_filter: "(uid={username})".to_string(),
            group_search_filter: Some("(member={user_dn})".to_string()),
            timeout_seconds: 30,
            use_tls: true,
        }
    }

    /// Set bind credentials.
    pub fn with_bind_credentials(mut self, dn: String, password: String) -> Self {
        self.bind_dn = Some(dn);
        self.bind_password = Some(password);
        self
    }

    /// Set user search filter.
    pub fn with_user_filter(mut self, filter: String) -> Self {
        self.user_search_filter = filter;
        self
    }

    /// Set connection timeout.
    pub fn with_timeout(mut self, seconds: u64) -> Self {
        self.timeout_seconds = seconds;
        self
    }

    /// Disable TLS.
    pub fn without_tls(mut self) -> Self {
        self.use_tls = false;
        self
    }
}

/// LDAP user information.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LdapUser {
    /// User distinguished name
    pub dn: String,
    /// Username
    pub username: String,
    /// Email address
    pub email: Option<String>,
    /// Display name
    pub display_name: Option<String>,
    /// Group memberships
    pub groups: Vec<String>,
    /// Additional attributes
    pub attributes: HashMap<String, String>,
}

impl LdapUser {
    /// Create a new LDAP user.
    pub fn new(dn: String, username: String) -> Self {
        Self {
            dn,
            username,
            email: None,
            display_name: None,
            groups: Vec::new(),
            attributes: HashMap::new(),
        }
    }

    /// Check if user is member of a group.
    pub fn is_member_of(&self, group: &str) -> bool {
        self.groups.iter().any(|g| g == group)
    }

    /// Add a group membership.
    pub fn add_group(&mut self, group: String) {
        if !self.groups.contains(&group) {
            self.groups.push(group);
        }
    }
}

/// LDAP directory service client (RFC 4511, through `legalis_net::ldap`).
///
/// Each call opens a connection, protects it as configured, runs its
/// operations and unbinds. The synchronous methods run the network I/O on a
/// dedicated thread ([`crate::runtime::block_on_dedicated`]); the `_async`
/// methods are for async callers.
pub struct LdapClient {
    config: LdapConfig,
    settings: Mutex<ldap_impl::LdapSettings>,
}

impl LdapClient {
    /// Create a new LDAP client. The server certificate is verified against
    /// the Mozilla roots unless [`LdapClient::with_tls_options`] says
    /// otherwise.
    pub fn new(config: LdapConfig) -> Self {
        Self {
            config,
            settings: Mutex::new(ldap_impl::LdapSettings::default()),
        }
    }

    /// Authenticate a user: search for exactly one entry matching the user
    /// filter (as the service account, if configured), bind as that entry
    /// with `password`, and read its groups.
    ///
    /// Returns the text of the [`crate::ServiceError`] of
    /// [`LdapClient::try_authenticate`] on failure.
    pub fn authenticate(&self, username: &str, password: &str) -> Result<LdapUser, String> {
        self.try_authenticate(username, password)
            .map_err(|err| err.to_string())
    }

    /// Search for a user. `Ok(None)` when the directory has no entry for
    /// `username`.
    ///
    /// Returns the text of the [`crate::ServiceError`] of
    /// [`LdapClient::try_search_user`] on failure.
    pub fn search_user(&self, username: &str) -> Result<Option<LdapUser>, String> {
        self.try_search_user(username)
            .map_err(|err| err.to_string())
    }

    /// The groups of the entry `user_dn`: the entries matching the group
    /// search filter (their `cn`, or their DN without one), or, without a
    /// group filter, the values of the entry's `memberOf` attribute.
    ///
    /// Returns the text of the [`crate::ServiceError`] of
    /// [`LdapClient::try_get_user_groups`] on failure.
    pub fn get_user_groups(&self, user_dn: &str) -> Result<Vec<String>, String> {
        self.try_get_user_groups(user_dn)
            .map_err(|err| err.to_string())
    }
}

/// Single Sign-On (SSO) provider type.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
pub enum SsoProvider {
    /// SAML 2.0 (cargo feature `saml`)
    SAML,
    /// OpenID Connect
    OIDC,
    /// OAuth 2.0 (authorization only: refused for sign-on, see
    /// [`SsoManager::begin_login`])
    OAuth2,
}

/// SSO configuration.
///
/// `Debug` hides the client secret.
#[derive(Clone, Serialize, Deserialize)]
pub struct SsoConfig {
    /// SSO provider type
    pub provider: SsoProvider,
    /// Identity provider URL. For OpenID Connect this is the issuer,
    /// compared byte for byte with the discovery document.
    pub idp_url: String,
    /// Service provider (this app) URL; the SAML entity id.
    pub sp_url: String,
    /// Client ID
    pub client_id: String,
    /// Client secret (empty: a public client protected by PKCE only)
    pub client_secret: String,
    /// SSO metadata URL (for SAML). Informational: the identity provider's
    /// signing certificates are pinned by registering its metadata
    /// explicitly (`SsoManager::register_saml_identity_provider`, feature
    /// `saml`), never taken from whatever this URL serves.
    pub metadata_url: Option<String>,
    /// Redirect URL after authentication (the SAML assertion consumer
    /// service)
    pub redirect_url: String,
    /// Requested scopes (for OIDC/OAuth2)
    pub scopes: Vec<String>,
}

impl std::fmt::Debug for SsoConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SsoConfig")
            .field("provider", &self.provider)
            .field("idp_url", &self.idp_url)
            .field("sp_url", &self.sp_url)
            .field("client_id", &self.client_id)
            .field("client_secret", &legalis_net::redact::REDACTED)
            .field("metadata_url", &self.metadata_url)
            .field("redirect_url", &self.redirect_url)
            .field("scopes", &self.scopes)
            .finish()
    }
}

impl SsoConfig {
    /// Create a new SAML configuration.
    pub fn saml(idp_url: String, sp_url: String, metadata_url: String) -> Self {
        let redirect_url = format!("{}/callback", sp_url);
        Self {
            provider: SsoProvider::SAML,
            idp_url,
            sp_url,
            client_id: String::new(),
            client_secret: String::new(),
            metadata_url: Some(metadata_url),
            redirect_url,
            scopes: Vec::new(),
        }
    }

    /// Create a new OIDC configuration.
    pub fn oidc(
        idp_url: String,
        client_id: String,
        client_secret: String,
        redirect_url: String,
    ) -> Self {
        Self {
            provider: SsoProvider::OIDC,
            idp_url,
            sp_url: redirect_url.clone(),
            client_id,
            client_secret,
            metadata_url: None,
            redirect_url,
            scopes: vec![
                "openid".to_string(),
                "profile".to_string(),
                "email".to_string(),
            ],
        }
    }

    /// Add a scope.
    pub fn with_scope(mut self, scope: String) -> Self {
        if !self.scopes.contains(&scope) {
            self.scopes.push(scope);
        }
        self
    }
}

/// SSO user information.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SsoUser {
    /// Unique user ID from provider (OpenID Connect `sub`, SAML `NameID`):
    /// the identity.
    pub user_id: String,
    /// Email address as asserted by the provider (empty when it sent none).
    /// Not an identity: check the `email_verified` claim before relying on
    /// it.
    pub email: String,
    /// Display name
    pub name: Option<String>,
    /// Provider name
    pub provider: SsoProvider,
    /// Additional claims/attributes
    pub claims: HashMap<String, String>,
}

impl SsoUser {
    /// Create a new SSO user.
    pub fn new(user_id: String, email: String, provider: SsoProvider) -> Self {
        Self {
            user_id,
            email,
            name: None,
            provider,
            claims: HashMap::new(),
        }
    }

    /// Add a claim.
    pub fn with_claim(mut self, key: String, value: String) -> Self {
        self.claims.insert(key, value);
        self
    }
}

/// SSO authentication manager.
pub struct SsoManager {
    configs: Arc<Mutex<HashMap<SsoProvider, SsoConfig>>>,
    sessions: Arc<Mutex<HashMap<String, SsoUser>>>,
    runtime: Arc<Mutex<sso_impl::SsoRuntime>>,
}

impl SsoManager {
    /// Create a new SSO manager.
    pub fn new() -> Self {
        Self {
            configs: Arc::new(Mutex::new(HashMap::new())),
            sessions: Arc::new(Mutex::new(HashMap::new())),
            runtime: Arc::new(Mutex::new(sso_impl::SsoRuntime::default())),
        }
    }

    /// Register an SSO configuration (replacing an earlier one for the same
    /// provider, and dropping its discovered state).
    pub fn register_provider(&self, config: SsoConfig) {
        self.register_provider_with(config, SsoProviderOptions::default());
    }

    /// Initiate SSO login.
    ///
    /// The URL alone cannot complete a login: the value that binds the
    /// answer to the user's session would be lost. This entry point
    /// therefore starts nothing: it reports why no login is possible (an
    /// unregistered or unsupported provider) or tells the caller to use
    /// [`SsoManager::begin_login`].
    #[deprecated(
        since = "0.1.7",
        note = "use begin_login, keep LoginRequest::session_binding in the user's session, then complete_login"
    )]
    pub fn initiate_login(&self, provider: SsoProvider) -> Result<String, String> {
        match self.preflight(provider) {
            Ok(()) => Err(sso_impl::INITIATE_LOGIN_REFUSED.to_string()),
            Err(err) => Err(err.to_string()),
        }
    }

    /// Handle SSO callback.
    ///
    /// A bare authorization code cannot be checked: there is no `state`, no
    /// issuer and no PKCE verifier to compare it with, so accepting it would
    /// let anybody's code log in to this session. Always an error; use
    /// [`SsoManager::complete_login`].
    #[deprecated(
        since = "0.1.7",
        note = "use complete_login(provider, callback_url, session_binding)"
    )]
    pub fn handle_callback(&self, provider: SsoProvider, code: String) -> Result<SsoUser, String> {
        let _ = (provider, code);
        Err(sso_impl::HANDLE_CALLBACK_REFUSED.to_string())
    }

    /// Get active sessions count (completed logins).
    pub fn active_sessions(&self) -> usize {
        lock(&self.sessions).len()
    }
}

impl Default for SsoManager {
    fn default() -> Self {
        Self::new()
    }
}

/// Hardware Security Module (HSM) key type.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum HsmKeyType {
    /// RSA key (2048, 3072 or 4096 bits): RSA-PSS-SHA256 signatures and
    /// RSA-OAEP-SHA256 encryption. Classical, for interoperability.
    RSA,
    /// Elliptic Curve key (NIST P-256, P-384 or P-521): ECDSA signatures.
    /// Classical, for interoperability.
    EC,
    /// AES symmetric key (256 bits): AES-256-GCM sealing.
    AES,
}

/// HSM key metadata.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HsmKey {
    /// Unique key ID (the legalis-crypto key id: 64 lowercase hex digits)
    pub key_id: String,
    /// Key type
    pub key_type: HsmKeyType,
    /// Key label/name
    pub label: String,
    /// Creation timestamp
    pub created_at: DateTime<Utc>,
    /// Key size in bits
    pub key_size: u32,
    /// Whether key can be exported (keys of [`HsmClient`] never can)
    pub exportable: bool,
}

impl HsmKey {
    /// Create a new HSM key metadata.
    pub fn new(key_id: String, key_type: HsmKeyType, label: String, key_size: u32) -> Self {
        Self {
            key_id,
            key_type,
            label,
            created_at: Utc::now(),
            key_size,
            exportable: false,
        }
    }
}

/// HSM configuration.
///
/// `provider` selects the key back end of [`HsmClient`] (case does not
/// matter):
///
/// | provider | back end | `endpoint` | `credentials` |
/// |---|---|---|---|
/// | `memory` | in-memory store (keys are lost with the client) | unused | none |
/// | `software` | passphrase-wrapped key files (Argon2id + XChaCha20-Poly1305) | key directory | `passphrase` |
/// | `aws-kms` / `AWS KMS` (feature `kms-aws`) | AWS KMS | optional endpoint URL | `region`, `access_key_id`, `secret_access_key`, optional `session_token` |
/// | `azure-key-vault` / `Azure Key Vault` (feature `kms-azure`) | Azure Key Vault | vault URL | `tenant_id`, `client_id`, `client_secret`, optional `authority_host` |
/// | `PKCS#11`, `AWS CloudHSM` | unsupported (native drivers); use [`HsmClient::with_backend`] | | |
///
/// `Debug` hides the credential values.
#[derive(Clone, Serialize, Deserialize)]
pub struct HsmConfig {
    /// HSM provider (see the table above)
    pub provider: String,
    /// Connection endpoint
    pub endpoint: String,
    /// Authentication credentials
    pub credentials: HashMap<String, String>,
    /// Default key type
    pub default_key_type: HsmKeyType,
}

impl std::fmt::Debug for HsmConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut names: Vec<&String> = self.credentials.keys().collect();
        names.sort();
        f.debug_struct("HsmConfig")
            .field("provider", &self.provider)
            .field("endpoint", &self.endpoint)
            .field("credentials", &names)
            .field("default_key_type", &self.default_key_type)
            .finish()
    }
}

impl HsmConfig {
    /// Create a new HSM configuration.
    pub fn new(provider: String, endpoint: String) -> Self {
        Self {
            provider,
            endpoint,
            credentials: HashMap::new(),
            default_key_type: HsmKeyType::AES,
        }
    }

    /// Add a credential.
    pub fn with_credential(mut self, key: String, value: String) -> Self {
        self.credentials.insert(key, value);
        self
    }
}

/// HSM client for cryptographic operations, on a
/// `legalis_crypto::keystore::KeyBackend` chosen by [`HsmConfig::provider`].
///
/// Private keys never leave the back end. A provider that is unknown,
/// unsupported or missing its credentials makes every operation fail with
/// that reason; there is no fall-back to a local key.
pub struct HsmClient {
    config: HsmConfig,
    keys: Arc<Mutex<HashMap<String, HsmKey>>>,
    backend: Mutex<hsm_impl::BackendSlot>,
}

impl HsmClient {
    /// Create a new HSM client for `config`. Opening the back end happens
    /// here; when it fails, every operation returns that error (use
    /// [`HsmClient::connect`] to see it at once).
    pub fn new(config: HsmConfig) -> Self {
        let slot = hsm_impl::BackendSlot::open(&config, &HsmConnectOptions::default());
        Self::from_slot(config, slot)
    }

    /// Generate a new key in the HSM: RSA 2048 / 3072 / 4096, EC 256
    /// (P-256) / 384 (P-384) / 521 (P-521) or AES 256.
    ///
    /// Returns the text of the [`crate::ServiceError`] of
    /// [`HsmClient::try_generate_key`] on failure.
    pub fn generate_key(
        &self,
        label: String,
        key_type: HsmKeyType,
        key_size: u32,
    ) -> Result<HsmKey, String> {
        self.try_generate_key(label, key_type, key_size)
            .map_err(|err| err.to_string())
    }

    /// Sign data with an RSA (RSA-PSS-SHA256) or EC (ECDSA, fixed `r || s`)
    /// key. AES keys cannot sign.
    pub fn sign(&self, key_id: &str, data: &[u8]) -> Result<Vec<u8>, String> {
        self.try_sign(key_id, data).map_err(|err| err.to_string())
    }

    /// Verify a signature made by [`HsmClient::sign`]: `Ok(false)` when it
    /// does not verify, `Err` for an unknown key or a key that cannot
    /// verify.
    pub fn verify(&self, key_id: &str, data: &[u8], signature: &[u8]) -> Result<bool, String> {
        self.try_verify(key_id, data, signature)
            .map_err(|err| err.to_string())
    }

    /// Encrypt data: AES-256-GCM envelope for AES keys, RSA-OAEP-SHA256 for
    /// RSA keys (short messages only); EC keys cannot encrypt.
    pub fn encrypt(&self, key_id: &str, data: &[u8]) -> Result<Vec<u8>, String> {
        self.try_encrypt(key_id, data)
            .map_err(|err| err.to_string())
    }

    /// Decrypt what [`HsmClient::encrypt`] produced; altered data is an
    /// error.
    pub fn decrypt(&self, key_id: &str, encrypted_data: &[u8]) -> Result<Vec<u8>, String> {
        self.try_decrypt(key_id, encrypted_data)
            .map_err(|err| err.to_string())
    }

    /// List the keys generated through this client.
    pub fn list_keys(&self) -> Vec<HsmKey> {
        lock(&self.keys).values().cloned().collect()
    }

    /// Delete a key: it is retired in the back end (permanently: it no
    /// longer signs or encrypts, but still verifies and decrypts what it
    /// protected) and removed from this client's list.
    pub fn delete_key(&self, key_id: &str) -> Result<(), String> {
        self.try_delete_key(key_id).map_err(|err| err.to_string())
    }
}

/// Audit log entry with tamper detection.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TamperProofLogEntry {
    /// Entry ID
    pub entry_id: Uuid,
    /// Timestamp
    pub timestamp: DateTime<Utc>,
    /// Log entry data
    pub data: String,
    /// Hash of previous entry (for chain)
    pub previous_hash: String,
    /// Hash of this entry
    pub entry_hash: String,
    /// Authentication tag: `hmac-sha256:v1:<hex>` (see
    /// [`TamperProofLogEntry::sign`])
    pub signature: Option<String>,
}

impl TamperProofLogEntry {
    /// Create a new log entry.
    pub fn new(data: String, previous_hash: String) -> Self {
        let entry_id = Uuid::new_v4();
        let timestamp = Utc::now();

        // Calculate entry hash
        let hash_input = format!("{}{}{}{}", entry_id, timestamp, data, previous_hash);
        let entry_hash = Self::calculate_hash(&hash_input);

        Self {
            entry_id,
            timestamp,
            data,
            previous_hash,
            entry_hash,
            signature: None,
        }
    }

    /// Calculate SHA-256 hash of the given data string.
    fn calculate_hash(data: &str) -> String {
        legalis_crypto::hash::sha256(data.as_bytes()).to_hex()
    }

    /// Verify the entry hash.
    pub fn verify_hash(&self) -> bool {
        let hash_input = format!(
            "{}{}{}{}",
            self.entry_id, self.timestamp, self.data, self.previous_hash
        );
        let calculated_hash = Self::calculate_hash(&hash_input);
        calculated_hash == self.entry_hash
    }

    /// Authenticate the entry with an HMAC-SHA256 tag keyed by `key` over
    /// every field (see [`ENTRY_MAC_PREFIX`] for the format). The key never
    /// appears in the tag. An empty key leaves the entry unsigned
    /// (`signature = None`); [`TamperProofLogEntry::try_sign`] reports it.
    pub fn sign(&mut self, key: &str) {
        if self.try_sign(key).is_err() {
            self.signature = None;
        }
    }

    /// Verify the tag with `key` (constant-time comparison). `false` for a
    /// missing tag, a 0.1.6 `sig_…` value, another key or any changed
    /// field.
    ///
    /// A 0.1.6 `sig_<key>_<hash>` value contains the signing key in clear:
    /// every key that signed such entries is disclosed and must be replaced.
    pub fn verify_signature(&self, key: &str) -> bool {
        log_mac::verify(self, key)
    }
}

/// Tamper-proof audit log.
///
/// With a signing key, every entry carries a keyed tag over all its fields,
/// so an entry cannot be altered, re-chained or forged without the key.
/// Without one, the hash chain detects edits and reordering, but anybody
/// can rebuild it. That entries were removed from the *end* the log alone
/// cannot show; a signed [`AuditLogCheckpoint`] can: make one regularly with
/// [`TamperProofLog::checkpoint`], keep it elsewhere, and check with
/// [`TamperProofLog::verify_with_checkpoint`].
pub struct TamperProofLog {
    entries: Arc<Mutex<Vec<TamperProofLogEntry>>>,
    signing_key: Option<String>,
}

impl TamperProofLog {
    /// Create a new tamper-proof log.
    pub fn new() -> Self {
        Self {
            entries: Arc::new(Mutex::new(Vec::new())),
            signing_key: None,
        }
    }

    /// Enable signing with a key (a secret: never stored in the entries).
    pub fn with_signing_key(mut self, key: String) -> Self {
        self.signing_key = Some(key);
        self
    }

    /// Append a log entry.
    pub fn append(&self, data: String) -> Uuid {
        let mut entries = lock(&self.entries);

        let previous_hash = entries
            .last()
            .map(|e| e.entry_hash.clone())
            .unwrap_or_else(|| log_mac::GENESIS.to_string());

        let mut entry = TamperProofLogEntry::new(data, previous_hash);

        // Sign if key is configured
        if let Some(key) = &self.signing_key {
            entry.sign(key);
        }

        let entry_id = entry.entry_id;
        entries.push(entry);

        entry_id
    }

    /// Verify the entire log chain: every entry hash, every link, the first
    /// entry linking to genesis, and - when a signing key is configured -
    /// a valid tag on every entry (a missing tag is an error). Returns the
    /// ids of the entries that fail.
    pub fn verify_chain(&self) -> Result<(), Vec<Uuid>> {
        let entries = lock(&self.entries);
        log_mac::verify_entries(&entries, self.signing_key.as_deref())
    }

    /// Get entry by ID.
    pub fn get_entry(&self, entry_id: Uuid) -> Option<TamperProofLogEntry> {
        lock(&self.entries)
            .iter()
            .find(|e| e.entry_id == entry_id)
            .cloned()
    }

    /// Get all entries.
    pub fn get_all_entries(&self) -> Vec<TamperProofLogEntry> {
        lock(&self.entries).clone()
    }

    /// Get entry count.
    pub fn entry_count(&self) -> usize {
        lock(&self.entries).len()
    }
}

impl Default for TamperProofLog {
    fn default() -> Self {
        Self::new()
    }
}

/// Field-level encryption configuration.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FieldEncryptionConfig {
    /// Encryption algorithm: `AES-256-GCM` or `XChaCha20-Poly1305`
    pub algorithm: String,
    /// Key ID for encryption: the [`HsmClient`] key used with
    /// [`FieldEncryptionManager::with_hsm`]. With a key ring
    /// ([`FieldEncryptionManager::with_key_ring`]) the ring's primary key
    /// is used instead.
    pub key_id: String,
    /// Fields to encrypt (field paths)
    pub encrypted_fields: Vec<String>,
    /// Key rotation schedule (in days); see
    /// [`FieldEncryptionManager::is_due_for_rotation_at`].
    pub key_rotation_days: u32,
}

impl FieldEncryptionConfig {
    /// Create a new field encryption configuration.
    pub fn new(algorithm: String, key_id: String) -> Self {
        Self {
            algorithm,
            key_id,
            encrypted_fields: Vec::new(),
            key_rotation_days: 90,
        }
    }

    /// Add a field to encrypt.
    pub fn add_field(mut self, field_path: String) -> Self {
        if !self.encrypted_fields.contains(&field_path) {
            self.encrypted_fields.push(field_path);
        }
        self
    }

    /// Set key rotation period.
    pub fn with_rotation_period(mut self, days: u32) -> Self {
        self.key_rotation_days = days;
        self
    }
}

/// Encrypted field value.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EncryptedField {
    /// Encryption algorithm used
    pub algorithm: String,
    /// Key ID used for encryption
    pub key_id: String,
    /// The sealed value, base64: a legalis-crypto AEAD envelope (`LGAE`,
    /// which carries its own nonce) or, for a cloud key service, the
    /// service's ciphertext
    pub ciphertext: String,
    /// The nonce of the envelope, base64 (a copy for inspection; empty when
    /// the back end's ciphertext has no visible nonce)
    pub iv: String,
    /// Encryption timestamp
    pub encrypted_at: DateTime<Utc>,
}

impl EncryptedField {
    /// Create a new encrypted field.
    pub fn new(algorithm: String, key_id: String, ciphertext: String, iv: String) -> Self {
        Self {
            algorithm,
            key_id,
            ciphertext,
            iv,
            encrypted_at: Utc::now(),
        }
    }
}

/// Field-level encryption manager.
///
/// Needs a key: [`FieldEncryptionManager::with_key_ring`] or
/// [`FieldEncryptionManager::with_hsm`]; without one, encryption is a
/// `not configured` error.
pub struct FieldEncryptionManager {
    config: FieldEncryptionConfig,
    hsm_client: Option<Arc<HsmClient>>,
    key_ring: Option<Arc<Mutex<legalis_crypto::aead::KeyRing>>>,
    clock: Arc<dyn legalis_core::clock::Clock>,
}

impl FieldEncryptionManager {
    /// Create a new field encryption manager (without a key).
    pub fn new(config: FieldEncryptionConfig) -> Self {
        Self {
            config,
            hsm_client: None,
            key_ring: None,
            clock: Arc::new(legalis_core::clock::SystemClock),
        }
    }

    /// Use the AES key `config.key_id` of `hsm_client` (replacing a key
    /// ring set earlier).
    pub fn with_hsm(mut self, hsm_client: Arc<HsmClient>) -> Self {
        self.hsm_client = Some(hsm_client);
        self.key_ring = None;
        self
    }

    /// Encrypt a field value.
    ///
    /// Returns the text of the [`crate::ServiceError`] of
    /// [`FieldEncryptionManager::try_encrypt_field`] on failure.
    pub fn encrypt_field(&self, field_name: &str, value: &str) -> Result<EncryptedField, String> {
        self.try_encrypt_field(field_name, value)
            .map_err(|err| err.to_string())
    }

    /// Decrypt a field value.
    ///
    /// The ciphertext is bound to its field name, which an
    /// [`EncryptedField`] does not carry, so this cannot check that the
    /// value belongs where it is read. Always an error; use
    /// [`FieldEncryptionManager::decrypt_field_for`].
    #[deprecated(since = "0.1.7", note = "use decrypt_field_for(field_name, encrypted)")]
    pub fn decrypt_field(&self, encrypted: &EncryptedField) -> Result<String, String> {
        let _ = encrypted;
        Err(field_crypto::DECRYPT_FIELD_REFUSED.to_string())
    }

    /// Check if a field should be encrypted.
    pub fn should_encrypt(&self, field_name: &str) -> bool {
        self.config
            .encrypted_fields
            .iter()
            .any(|field| field == field_name)
    }

    /// Get encrypted fields configuration.
    pub fn get_encrypted_fields(&self) -> &[String] {
        &self.config.encrypted_fields
    }
}
