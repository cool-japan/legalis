//! Editing a statute together, and telling others about it.
//!
//! - [`RealtimeDiffServer`] keeps the statute of each session, carries out the
//!   changes that are submitted, and finds and resolves conflicts between
//!   changes that were made at the same time.
//! - [`ServerSentEvents`] hands every update of a statute to its subscribers in
//!   this process.
//! - `EventServer` (feature `event-server`) sends them on over HTTPS, as
//!   server-sent events and over WebSocket.
//!
//! The sessions live in memory. Who submits a change is what the caller says:
//! authenticate users before you call.
//!
//! # Examples
//!
//! ```
//! use legalis_core::{Effect, EffectType, Statute};
//! use legalis_diff::diff;
//! use legalis_diff::realtime::{RealtimeDiffServer, ServerSentEvents, UpdateType};
//!
//! let events = ServerSentEvents::new();
//! let subscriber = events.subscribe("law");
//! let server = RealtimeDiffServer::new().with_events(events.clone());
//!
//! let law = Statute::new("law", "Old", Effect::new(EffectType::Grant, "Benefit"));
//! let session = server.create_session_with(law.clone());
//!
//! let mut edited = law.clone();
//! edited.title = "New".to_string();
//! let change = diff(&law, &edited)?.changes.remove(0);
//!
//! let update = server.submit_change(&session, "user-1", change)?;
//! assert_eq!(update.update_type, UpdateType::Incremental);
//! assert_eq!(server.current_statute(&session)?.title, "New");
//! assert_eq!(events.take(&subscriber)?.updates.len(), 1);
//! # Ok::<(), legalis_diff::DiffError>(())
//! ```

use crate::{Change, DiffResult, StatuteDiff};
use legalis_core::Statute;
use legalis_core::clock::{Clock, SystemClock};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

mod events;
#[cfg(feature = "event-server")]
mod server;
mod session;

pub use events::{Delivery, Event, Resumed, ServerSentEvents};
#[cfg(feature = "event-server")]
pub use server::{BearerToken, EventAccess, EventServer, EventServerOptions};
pub use session::RealtimeDiffServer;

/// Types of diff updates in real-time streaming.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum UpdateType {
    /// Initial diff computed. This crate does not send it; it is for callers
    /// that send updates of their own.
    Initial,
    /// Incremental change applied
    Incremental,
    /// Conflict detected
    Conflict,
    /// Conflict resolved
    ConflictResolved,
    /// Session ended
    SessionEnded,
}

/// A real-time diff update event.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiffUpdate {
    /// Unique update ID
    pub update_id: String,
    /// Session ID this update belongs to
    pub session_id: String,
    /// Type of update
    pub update_type: UpdateType,
    /// Timestamp of the update (milliseconds since epoch)
    pub timestamp: u64,
    /// What the update changed in the statute. For a conflict: what the
    /// submitted change would have changed, had it been accepted.
    pub diff: Option<StatuteDiff>,
    /// Individual change (for incremental updates)
    pub change: Option<Change>,
    /// Conflict information (if any)
    pub conflict: Option<ConflictInfo>,
    /// User who made the change, as named by the caller
    pub user_id: Option<String>,
}

/// Information about a detected conflict.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConflictInfo {
    /// Type of conflict
    pub conflict_type: ConflictType,
    /// Description of the conflict
    pub description: String,
    /// The accepted change, if one can be named, and then the submitted one
    pub conflicting_changes: Vec<Change>,
    /// Suggested resolution
    pub suggested_resolution: Option<ConflictResolution>,
}

/// Types of conflicts that can occur.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ConflictType {
    /// Concurrent modifications to the same field
    ConcurrentModification,
    /// Incompatible changes
    IncompatibleChanges,
    /// Version mismatch
    VersionMismatch,
    /// Semantic conflict (changes that work individually but conflict logically)
    SemanticConflict,
}

/// Resolution strategy for conflicts.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum ConflictResolution {
    /// Keep the accepted change
    UseFirst,
    /// Replace it by the submitted change
    UseSecond,
    /// Combine both changes; an error where they exclude each other
    Merge,
    /// Another change of the same field, made from the current statute or from
    /// the one the submitted change was made from
    Custom { merged_change: Change },
}

/// Splits a diff into updates of one change each.
///
/// # Examples
///
/// ```
/// use legalis_diff::realtime::IncrementalStreamer;
/// use legalis_core::{Statute, Effect, EffectType};
///
/// let statute = Statute::new("statute-123", "Test", Effect::new(EffectType::Grant, "Benefit"));
/// let streamer = IncrementalStreamer::new(statute.clone());
/// ```
pub struct IncrementalStreamer {
    /// Current statute state
    current: Statute,
    /// The most updates in one chunk
    chunk_size: usize,
}

impl IncrementalStreamer {
    /// Creates a new incremental streamer.
    ///
    /// # Examples
    ///
    /// ```
    /// use legalis_diff::realtime::IncrementalStreamer;
    /// use legalis_core::{Statute, Effect, EffectType};
    ///
    /// let statute = Statute::new("law", "Title", Effect::new(EffectType::Grant, "Benefit"));
    /// let streamer = IncrementalStreamer::new(statute);
    /// ```
    pub fn new(statute: Statute) -> Self {
        Self {
            current: statute,
            chunk_size: 100,
        }
    }

    /// Sets the most updates in one chunk of [`Self::stream_chunks`], at
    /// least 1.
    ///
    /// # Examples
    ///
    /// ```
    /// use legalis_diff::realtime::IncrementalStreamer;
    /// use legalis_core::{Statute, Effect, EffectType};
    ///
    /// let statute = Statute::new("law", "Title", Effect::new(EffectType::Grant, "Benefit"));
    /// let streamer = IncrementalStreamer::new(statute).with_chunk_size(50);
    /// ```
    pub fn with_chunk_size(mut self, size: usize) -> Self {
        self.chunk_size = size.max(1);
        self
    }

    /// The diff as a list of updates, one for each change.
    ///
    /// # Examples
    ///
    /// ```
    /// use legalis_diff::realtime::IncrementalStreamer;
    /// use legalis_core::{Statute, Effect, EffectType, Condition, ComparisonOp};
    ///
    /// let old = Statute::new("law", "Old", Effect::new(EffectType::Grant, "Benefit"));
    /// let new = Statute::new("law", "New", Effect::new(EffectType::Grant, "Benefit"))
    ///     .with_precondition(Condition::Age {
    ///         operator: ComparisonOp::GreaterOrEqual,
    ///         value: 18,
    ///     });
    ///
    /// let streamer = IncrementalStreamer::new(old);
    /// let chunks = streamer.stream_diff(&new).unwrap();
    /// ```
    pub fn stream_diff(&self, new_statute: &Statute) -> DiffResult<Vec<DiffUpdate>> {
        let diff = crate::diff(&self.current, new_statute)?;
        let updates = diff.changes.into_iter().map(|change| DiffUpdate {
            change: Some(change),
            ..update("stream", UpdateType::Incremental, &SystemClock)
        });
        Ok(updates.collect())
    }

    /// The updates of [`Self::stream_diff`] in chunks, to be sent one by one.
    ///
    /// # Errors
    ///
    /// As [`Self::stream_diff`].
    pub fn stream_chunks(&self, new_statute: &Statute) -> DiffResult<Vec<Vec<DiffUpdate>>> {
        let updates = self.stream_diff(new_statute)?;
        Ok(updates
            .chunks(self.chunk_size)
            .map(<[DiffUpdate]>::to_vec)
            .collect())
    }
}

/// An update without content.
fn update(session_id: &str, update_type: UpdateType, clock: &dyn Clock) -> DiffUpdate {
    DiffUpdate {
        update_id: Uuid::new_v4().to_string(),
        session_id: session_id.to_string(),
        update_type,
        // A clock before 1970 is shown as 1970.
        timestamp: u64::try_from(clock.now().timestamp_millis()).unwrap_or(0),
        diff: None,
        change: None,
        conflict: None,
        user_id: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use legalis_core::{ComparisonOp, Condition, Effect, EffectType};

    #[test]
    fn test_incremental_streamer() {
        let old = Statute::new("law", "Old", Effect::new(EffectType::Grant, "Benefit"));
        let mut new = old.clone().with_precondition(Condition::Age {
            operator: ComparisonOp::GreaterOrEqual,
            value: 18,
        });
        new.title = "New".to_string();
        new.discretion_logic = Some("logic".to_string());

        let streamer = IncrementalStreamer::new(old).with_chunk_size(2);
        assert_eq!(streamer.stream_diff(&new).expect("diff").len(), 3);
        let chunks = streamer.stream_chunks(&new).expect("diff");
        assert_eq!(chunks.iter().map(Vec::len).collect::<Vec<_>>(), [2, 1]);
    }
}
