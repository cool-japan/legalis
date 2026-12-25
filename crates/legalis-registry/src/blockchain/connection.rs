//! The connection of the blockchain managers to an Ethereum node.

use std::fmt;
use std::sync::{Arc, Mutex};

use legalis_core::clock::{Clock, SystemClock};
use legalis_net::ethereum::{EthereumClient, WaitOptions};
use legalis_net::http::HttpClient;

use crate::error::{ServiceError, ServiceResult};
use crate::sync_util;

/// An Ethereum JSON-RPC node, as the managers of this module use it: the
/// typed client of `legalis_net::ethereum` with the confirmations and the
/// waiting time they ask for. Redirects are never followed.
#[derive(Debug, Clone)]
pub struct EthereumConnection {
    eth: EthereumClient,
    min_confirmations: u64,
    wait: WaitOptions,
}

impl EthereumConnection {
    /// A connection to the node at `url` through `http`, requiring one
    /// confirmation and waiting for receipts with the default
    /// [`WaitOptions`].
    ///
    /// # Errors
    ///
    /// [`ServiceError::NotConfigured`] for an empty URL; the URL errors of
    /// legalis-net.
    pub fn new(http: HttpClient, url: &str) -> ServiceResult<Self> {
        if url.trim().is_empty() {
            return Err(ServiceError::not_configured("Ethereum node URL"));
        }
        let eth = EthereumClient::new(http, url)?;
        Ok(Self {
            eth,
            min_confirmations: 1,
            wait: WaitOptions::new(),
        })
    }

    /// Send `name: value` with every request (an API key header). The value
    /// never appears in errors or logs.
    ///
    /// # Errors
    ///
    /// [`ServiceError::Network`] for an invalid header.
    pub fn header(mut self, name: &str, value: &str) -> ServiceResult<Self> {
        self.eth = self.eth.header(name, value)?;
        Ok(self)
    }

    /// Confirmations an anchor or transfer needs to count as verified
    /// (`0` counts as `1`).
    pub fn min_confirmations(mut self, confirmations: u64) -> Self {
        self.min_confirmations = confirmations.max(1);
        self
    }

    /// How long to wait for a receipt after sending an anchor.
    pub fn wait_options(mut self, wait: WaitOptions) -> Self {
        self.wait = wait;
        self
    }

    /// The typed Ethereum client.
    pub fn client(&self) -> &EthereumClient {
        &self.eth
    }

    /// The required confirmations.
    pub fn min_confirmations_value(&self) -> u64 {
        self.min_confirmations
    }

    pub(super) fn wait(&self) -> &WaitOptions {
        &self.wait
    }
}

/// The node connection and clock of a manager. Behind a mutex so that the
/// managers keep the auto traits they had in 0.1.6; never serialized.
pub(super) struct ChainSlot(Mutex<SlotState>);

struct SlotState {
    connection: Option<EthereumConnection>,
    clock: Arc<dyn Clock>,
}

impl Default for ChainSlot {
    fn default() -> Self {
        Self(Mutex::new(SlotState {
            connection: None,
            clock: Arc::new(SystemClock),
        }))
    }
}

impl Clone for ChainSlot {
    fn clone(&self) -> Self {
        let state = sync_util::lock(&self.0);
        Self(Mutex::new(SlotState {
            connection: state.connection.clone(),
            clock: Arc::clone(&state.clock),
        }))
    }
}

impl fmt::Debug for ChainSlot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let state = sync_util::lock(&self.0);
        f.debug_struct("ChainSlot")
            .field("connection", &state.connection)
            .field("clock", &state.clock)
            .finish()
    }
}

impl ChainSlot {
    pub(super) fn set_connection(&self, connection: EthereumConnection) {
        sync_util::lock(&self.0).connection = Some(connection);
    }

    pub(super) fn set_clock(&self, clock: Arc<dyn Clock>) {
        sync_util::lock(&self.0).clock = clock;
    }

    pub(super) fn connection(&self) -> Option<EthereumConnection> {
        sync_util::lock(&self.0).connection.clone()
    }

    pub(super) fn require(&self, what: &str) -> ServiceResult<EthereumConnection> {
        self.connection()
            .ok_or_else(|| ServiceError::not_configured(format!("Ethereum node for {what}")))
    }

    pub(super) fn now(&self) -> chrono::DateTime<chrono::Utc> {
        sync_util::lock(&self.0).clock.now()
    }
}

/// Decodes a recorded digest: `sha256:<hex>`, `0x<hex>` or bare hex.
pub(super) fn parse_digest_text(text: &str) -> ServiceResult<Vec<u8>> {
    let digits = text
        .strip_prefix("sha256:")
        .or_else(|| text.strip_prefix("0x"))
        .unwrap_or(text);
    legalis_crypto::encoding::hex_decode(digits)
        .map_err(|err| ServiceError::invalid(format!("digest {text:?} is not hex: {err}")))
}
