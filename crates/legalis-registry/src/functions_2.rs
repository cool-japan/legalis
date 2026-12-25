use super::types_6::StatuteEntry;
use super::types_8::ValidationError;

/// Result type for validation operations.
pub type ValidationResult<T> = Result<T, ValidationError>;
/// A validation rule for statute entries.
pub trait ValidationRule: Send + Sync {
    /// Validates a statute entry.
    fn validate(&self, entry: &StatuteEntry) -> ValidationResult<()>;
    /// Returns a description of this validation rule.
    fn description(&self) -> String;
}
