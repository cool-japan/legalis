//! A watch over the healthy instances of a service, built on blocking
//! queries.

use std::time::Duration;

use super::client::ConsulClient;
use super::error::ConsulError;
use super::types::{QueryOptions, ServiceEntry};
use crate::error::NetError;

/// The default blocking wait of a watch.
pub const DEFAULT_WATCH_WAIT: Duration = Duration::from_secs(300);
/// The shortest time between two queries whose index did not move.
const MIN_INTERVAL: Duration = Duration::from_millis(250);
/// The longest pause after failures.
const MAX_BACKOFF: Duration = Duration::from_secs(60);

/// Yields the instances of a service each time they change.
///
/// The first [`Self::next`] returns the current instances; later calls
/// block (with Consul blocking queries) until the set differs from the one
/// last returned. Index handling follows the Consul documentation: an
/// index that goes backwards resets the watch to index 0, an index below 1
/// is raised to 1, and a query that returns at once with an unchanged index
/// is not repeated before a short pause. After an error the next call waits
/// with exponential backoff (up to one minute) before querying again.
#[derive(Debug)]
pub struct HealthWatch {
    client: ConsulClient,
    service: String,
    passing_only: bool,
    tags: Vec<String>,
    base: QueryOptions,
    wait: Duration,
    index: u64,
    last: Option<Vec<ServiceEntry>>,
    failures: u32,
}

impl HealthWatch {
    /// The service watched.
    pub fn service(&self) -> &str {
        &self.service
    }

    /// The index of the last answer.
    pub fn index(&self) -> u64 {
        self.index
    }

    /// The instances last returned.
    pub fn current(&self) -> Option<&[ServiceEntry]> {
        self.last.as_deref()
    }

    /// The next change of the instance set.
    ///
    /// # Errors
    ///
    /// The errors of [`ConsulClient::health_service`], and
    /// [`ConsulError::MalformedResponse`] if the agent sends no
    /// `X-Consul-Index`. The watch stays usable: call again to retry.
    pub async fn next(&mut self) -> Result<Vec<ServiceEntry>, NetError> {
        let clock = self.client.http().clock().clone();
        if self.failures > 0 {
            let exponent = self.failures.saturating_sub(1).min(16);
            let pause =
                Duration::from_millis(500u64.saturating_mul(1 << exponent)).min(MAX_BACKOFF);
            clock.sleep(pause).await;
        }
        loop {
            let started = clock.now();
            let options = self.base.clone().blocking(self.index, self.wait);
            let tags: Vec<&str> = self.tags.iter().map(String::as_str).collect();
            let result = match self
                .client
                .health_service(&self.service, self.passing_only, &tags, &options)
                .await
            {
                Ok(result) => result,
                Err(error) => {
                    self.failures = self.failures.saturating_add(1);
                    return Err(error);
                }
            };
            let Some(index) = result.meta().index() else {
                self.failures = self.failures.saturating_add(1);
                return Err(ConsulError::malformed(
                    "no X-Consul-Index on a blocking endpoint",
                ));
            };
            self.failures = 0;
            let previous = self.index;
            self.index = if index < previous { 0 } else { index.max(1) };
            let entries = result.into_value();
            if self.last.as_ref() != Some(&entries) {
                self.last = Some(entries.clone());
                return Ok(entries);
            }
            // Unchanged: block again, but never spin on an index that does
            // not move.
            let elapsed = clock.now().saturating_duration_since(started);
            if index == previous && elapsed < MIN_INTERVAL {
                clock.sleep(MIN_INTERVAL - elapsed).await;
            }
        }
    }
}

impl ConsulClient {
    /// A watch over the instances of `service` (see [`HealthWatch`]),
    /// blocking up to [`DEFAULT_WATCH_WAIT`] per query.
    ///
    /// # Errors
    ///
    /// [`ConsulError::InvalidRequest`] for a bad service name or tag.
    pub fn watch_health(
        &self,
        service: &str,
        passing_only: bool,
        tags: &[&str],
    ) -> Result<HealthWatch, NetError> {
        self.watch_health_with(
            service,
            passing_only,
            tags,
            QueryOptions::new(),
            DEFAULT_WATCH_WAIT,
        )
    }

    /// As [`Self::watch_health`] with read options (datacenter,
    /// consistency) and a blocking wait.
    ///
    /// # Errors
    ///
    /// As for [`Self::watch_health`].
    pub fn watch_health_with(
        &self,
        service: &str,
        passing_only: bool,
        tags: &[&str],
        options: QueryOptions,
        wait: Duration,
    ) -> Result<HealthWatch, NetError> {
        super::types::check_text("service name", service).map_err(ConsulError::invalid)?;
        for tag in tags {
            super::types::check_text("tag", tag).map_err(ConsulError::invalid)?;
        }
        Ok(HealthWatch {
            client: self.clone(),
            service: service.to_string(),
            passing_only,
            tags: tags.iter().map(|t| (*t).to_string()).collect(),
            base: options,
            wait: wait.clamp(Duration::from_millis(1), super::types::MAX_WAIT),
            index: 0,
            last: None,
            failures: 0,
        })
    }
}
