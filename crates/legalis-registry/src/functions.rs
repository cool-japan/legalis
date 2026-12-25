use std::sync::Arc;

use super::types::RegistryError;
use super::types_3::RegistryEvent;

/// Result type for registry operations.
pub type RegistryResult<T> = Result<T, RegistryError>;
/// Webhook callback function type.
pub type WebhookCallback = Arc<dyn Fn(&RegistryEvent) + Send + Sync>;
