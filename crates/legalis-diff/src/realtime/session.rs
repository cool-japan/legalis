//! Sessions in which several people edit one statute.

use super::{
    ConflictInfo, ConflictResolution, ConflictType, DiffUpdate, ServerSentEvents, UpdateType,
    update,
};
use crate::merge::{self, MergeStrategy, three_way_merge};
use crate::patch::{PatchError, apply_change};
use crate::{Change, ChangeTarget, ChangeType, DiffError, DiffResult, StatuteDiff, diff};
use legalis_core::Statute;
use legalis_core::clock::{Clock, SystemClock};
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use uuid::Uuid;

/// The earlier states of a statute that a session keeps. A change made from an
/// older one is refused.
const MAX_REVISIONS: usize = 64;

/// A change that was not carried out because of another one.
#[derive(Debug, Clone)]
struct OpenConflict {
    /// What the submitted change was made from.
    base: Statute,
    /// The state of the session when the conflict was found.
    found_in: Statute,
    /// The accepted change.
    first: Option<Change>,
    second: Change,
    /// The base with the submitted change.
    proposed: Statute,
}

/// A collaborative editing session.
#[derive(Debug, Clone)]
struct Session {
    statute_id: String,
    /// The statute as it is now; none in a session that was made without one.
    current: Option<Statute>,
    /// Its earlier states, the latest one last.
    earlier: VecDeque<Statute>,
    active_users: Vec<String>,
    history: Vec<DiffUpdate>,
    conflicts: HashMap<String, OpenConflict>,
}

/// A change after it was looked at.
enum Submitted {
    Accepted(Box<Statute>),
    Conflict(Box<OpenConflict>),
}

struct State {
    sessions: HashMap<String, Session>,
    clock: Arc<dyn Clock>,
    events: Option<ServerSentEvents>,
}

/// The sessions in which people edit statutes together. Clones share them.
///
/// # Examples
///
/// ```
/// use legalis_core::{Effect, EffectType, Statute};
/// use legalis_diff::realtime::RealtimeDiffServer;
///
/// let server = RealtimeDiffServer::new();
/// let statute = Statute::new("statute-123", "Law", Effect::new(EffectType::Grant, "Benefit"));
/// let session = server.create_session_with(statute);
/// assert_eq!(server.current_statute(&session)?.title, "Law");
/// # Ok::<(), legalis_diff::DiffError>(())
/// ```
#[derive(Clone)]
pub struct RealtimeDiffServer {
    state: Arc<Mutex<State>>,
}

impl Default for RealtimeDiffServer {
    fn default() -> Self {
        Self::new()
    }
}

impl RealtimeDiffServer {
    /// Creates a server without sessions.
    ///
    /// # Examples
    ///
    /// ```
    /// use legalis_diff::realtime::RealtimeDiffServer;
    ///
    /// let server = RealtimeDiffServer::new();
    /// ```
    pub fn new() -> Self {
        Self {
            state: Arc::new(Mutex::new(State {
                sessions: HashMap::new(),
                clock: Arc::new(SystemClock),
                events: None,
            })),
        }
    }

    /// Takes the time of updates from `clock`, for this server and its clones.
    #[must_use]
    pub fn with_clock(self, clock: Arc<dyn Clock>) -> Self {
        self.lock().clock = clock;
        self
    }

    /// Hands every update to the subscribers of its statute, for this server
    /// and its clones.
    #[must_use]
    pub fn with_events(self, events: ServerSentEvents) -> Self {
        self.lock().events = Some(events);
        self
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Creates a session without the statute. People can join it, but a change
    /// can only be submitted after [`Self::load_statute`].
    ///
    /// # Examples
    ///
    /// ```
    /// use legalis_diff::realtime::RealtimeDiffServer;
    ///
    /// let server = RealtimeDiffServer::new();
    /// let session_id = server.create_session("statute-123");
    /// assert!(server.current_statute(&session_id).is_err());
    /// ```
    pub fn create_session(&self, statute_id: &str) -> String {
        self.insert(statute_id.to_string(), None)
    }

    /// Creates a session in which this statute is edited.
    pub fn create_session_with(&self, statute: Statute) -> String {
        self.insert(statute.id.clone(), Some(statute))
    }

    fn insert(&self, statute_id: String, current: Option<Statute>) -> String {
        let session_id = Uuid::new_v4().to_string();
        let session = Session {
            statute_id,
            current,
            earlier: VecDeque::new(),
            active_users: Vec::new(),
            history: Vec::new(),
            conflicts: HashMap::new(),
        };
        self.lock().sessions.insert(session_id.clone(), session);
        session_id
    }

    /// Gives a session that was made without a statute its statute.
    ///
    /// # Errors
    ///
    /// [`DiffError::IdMismatch`] for a statute with another id than the
    /// session was made for, [`DiffError::InvalidComparison`] when there is no
    /// such session or it has a statute.
    pub fn load_statute(&self, session_id: &str, statute: Statute) -> DiffResult<()> {
        let mut state = self.lock();
        let session = state.session(session_id)?;
        if session.statute_id != statute.id {
            return Err(DiffError::IdMismatch(
                session.statute_id.clone(),
                statute.id,
            ));
        }
        if session.current.is_some() {
            return Err(DiffError::InvalidComparison(format!(
                "session {session_id} already has its statute"
            )));
        }
        session.current = Some(statute);
        Ok(())
    }

    /// The statute with all accepted changes.
    ///
    /// # Errors
    ///
    /// [`DiffError::InvalidComparison`] when there is no such session or it
    /// has no statute.
    pub fn current_statute(&self, session_id: &str) -> DiffResult<Statute> {
        self.lock().session(session_id)?.current().cloned()
    }

    /// Joins a user to a session.
    ///
    /// # Examples
    ///
    /// ```
    /// use legalis_diff::realtime::RealtimeDiffServer;
    ///
    /// let server = RealtimeDiffServer::new();
    /// let session_id = server.create_session("statute-123");
    /// let result = server.join_session(&session_id, "user-1");
    /// assert!(result.is_ok());
    /// ```
    pub fn join_session(&self, session_id: &str, user_id: &str) -> DiffResult<()> {
        let mut state = self.lock();
        let users = &mut state.session(session_id)?.active_users;
        if !users.iter().any(|user| user == user_id) {
            users.push(user_id.to_string());
        }
        Ok(())
    }

    /// Leaves a session.
    ///
    /// # Examples
    ///
    /// ```
    /// use legalis_diff::realtime::RealtimeDiffServer;
    ///
    /// let server = RealtimeDiffServer::new();
    /// let session_id = server.create_session("statute-123");
    /// server.join_session(&session_id, "user-1").unwrap();
    /// let result = server.leave_session(&session_id, "user-1");
    /// assert!(result.is_ok());
    /// ```
    pub fn leave_session(&self, session_id: &str, user_id: &str) -> DiffResult<()> {
        let mut state = self.lock();
        let users = &mut state.session(session_id)?.active_users;
        users.retain(|user| user != user_id);
        Ok(())
    }

    /// Submits a change, in the notation of [`diff`].
    ///
    /// The change says from which value it starts. If the statute has that
    /// value, the change is carried out, and the update has the diff between
    /// the statute before and after it. If the statute had it earlier in this
    /// session, the change is merged with what was accepted since. When both
    /// changed the same thing, the statute stays as it is and the update is a
    /// [`UpdateType::Conflict`], to be settled with
    /// [`Self::resolve_conflict`].
    ///
    /// # Errors
    ///
    /// [`DiffError::InvalidComparison`] when there is no such session, it has
    /// no statute, the change cannot be read, or it starts from a value that
    /// the statute never had among the last 64 states of the session.
    ///
    /// # Examples
    ///
    /// ```
    /// use legalis_core::{Effect, EffectType, Statute};
    /// use legalis_diff::realtime::RealtimeDiffServer;
    /// use legalis_diff::{Change, ChangeTarget, ChangeType};
    ///
    /// let server = RealtimeDiffServer::new();
    /// let statute = Statute::new("statute-123", "Old", Effect::new(EffectType::Grant, "Benefit"));
    /// let session_id = server.create_session_with(statute);
    /// server.join_session(&session_id, "user-1").unwrap();
    ///
    /// let change = Change {
    ///     change_type: ChangeType::Modified,
    ///     target: ChangeTarget::Title,
    ///     description: "Updated title".to_string(),
    ///     old_value: Some("Old".to_string()),
    ///     new_value: Some("New".to_string()),
    /// };
    ///
    /// let update = server.submit_change(&session_id, "user-1", change).unwrap();
    /// assert_eq!(update.diff.unwrap().changes.len(), 1);
    /// ```
    pub fn submit_change(
        &self,
        session_id: &str,
        user_id: &str,
        change: Change,
    ) -> DiffResult<DiffUpdate> {
        let mut state = self.lock();
        let clock = Arc::clone(&state.clock);
        let session = state.session(session_id)?;
        let before = session.current()?.clone();
        let mut update = update(session_id, UpdateType::Incremental, clock.as_ref());
        update.user_id = Some(user_id.to_string());
        match session.submitted(&change)? {
            Submitted::Accepted(after) => {
                update.diff = Some(diff(&before, &after)?);
                session.advance(*after, update.diff.as_ref());
            }
            Submitted::Conflict(conflict) => {
                update.update_type = UpdateType::Conflict;
                update.diff = Some(diff(&conflict.base, &conflict.proposed)?);
                update.conflict = Some(conflict.info());
                session
                    .conflicts
                    .insert(update.update_id.clone(), *conflict);
            }
        }
        update.change = Some(change);
        state.publish(session_id, &update);
        Ok(update)
    }

    /// Settles a conflict and carries out the outcome.
    ///
    /// The update has the diff between the statute before and after it, and as
    /// its change the accepted, the submitted or the custom one; for a merge
    /// the change of the field in question. An error leaves the conflict open
    /// and the statute as it is.
    ///
    /// # Errors
    ///
    /// - [`DiffError::MergeConflict`] for [`ConflictResolution::Merge`] when
    ///   the changes exclude each other, as two titles do. Lists of conditions
    ///   and the like can be combined.
    /// - [`DiffError::InvalidComparison`] when there is no such session or open
    ///   conflict, when the field has changed again since the conflict was
    ///   found (only [`ConflictResolution::UseFirst`] is possible then), or
    ///   when a custom change is of another field or cannot be carried out.
    ///
    /// # Examples
    ///
    /// ```
    /// use legalis_core::{Effect, EffectType, Statute};
    /// use legalis_diff::realtime::{ConflictResolution, RealtimeDiffServer};
    /// use legalis_diff::{Change, ChangeTarget, ChangeType};
    ///
    /// let server = RealtimeDiffServer::new();
    /// let statute = Statute::new("statute-123", "Old", Effect::new(EffectType::Grant, "Benefit"));
    /// let session_id = server.create_session_with(statute);
    /// let retitled = |title: &str| Change {
    ///     change_type: ChangeType::Modified,
    ///     target: ChangeTarget::Title,
    ///     description: "Title was modified".to_string(),
    ///     old_value: Some("Old".to_string()),
    ///     new_value: Some(title.to_string()),
    /// };
    ///
    /// server.submit_change(&session_id, "user-1", retitled("New1")).unwrap();
    /// let update = server.submit_change(&session_id, "user-2", retitled("New2")).unwrap();
    /// assert!(update.conflict.is_some());
    /// assert_eq!(server.current_statute(&session_id).unwrap().title, "New1");
    ///
    /// // Two titles cannot be combined.
    /// let merge = ConflictResolution::Merge;
    /// assert!(server.resolve_conflict(&session_id, &update.update_id, merge).is_err());
    ///
    /// let second = ConflictResolution::UseSecond;
    /// server.resolve_conflict(&session_id, &update.update_id, second).unwrap();
    /// assert_eq!(server.current_statute(&session_id).unwrap().title, "New2");
    /// ```
    pub fn resolve_conflict(
        &self,
        session_id: &str,
        update_id: &str,
        resolution: ConflictResolution,
    ) -> DiffResult<DiffUpdate> {
        let mut state = self.lock();
        let clock = Arc::clone(&state.clock);
        let session = state.session(session_id)?;
        let before = session.current()?.clone();
        let conflict = session.conflicts.get(update_id).ok_or_else(|| {
            DiffError::InvalidComparison(format!("Update {update_id} is not an open conflict"))
        })?;
        let (after, change) = conflict.resolved(&before, resolution)?;
        let mut update = update(session_id, UpdateType::ConflictResolved, clock.as_ref());
        update.diff = Some(diff(&before, &after)?);
        update.change = change;
        session.conflicts.remove(update_id);
        session.advance(after, update.diff.as_ref());
        state.publish(session_id, &update);
        Ok(update)
    }

    /// Gets the update history for a session.
    ///
    /// # Examples
    ///
    /// ```
    /// use legalis_diff::realtime::RealtimeDiffServer;
    ///
    /// let server = RealtimeDiffServer::new();
    /// let session_id = server.create_session("statute-123");
    /// let history = server.get_history(&session_id).unwrap();
    /// ```
    pub fn get_history(&self, session_id: &str) -> DiffResult<Vec<DiffUpdate>> {
        Ok(self.lock().session(session_id)?.history.clone())
    }

    /// Gets active users in a session.
    ///
    /// # Examples
    ///
    /// ```
    /// use legalis_diff::realtime::RealtimeDiffServer;
    ///
    /// let server = RealtimeDiffServer::new();
    /// let session_id = server.create_session("statute-123");
    /// server.join_session(&session_id, "user-1").unwrap();
    /// let users = server.get_active_users(&session_id).unwrap();
    /// assert_eq!(users.len(), 1);
    /// ```
    pub fn get_active_users(&self, session_id: &str) -> DiffResult<Vec<String>> {
        Ok(self.lock().session(session_id)?.active_users.clone())
    }

    /// Ends a session. Its statute and its history are gone afterwards.
    ///
    /// # Examples
    ///
    /// ```
    /// use legalis_diff::realtime::RealtimeDiffServer;
    ///
    /// let server = RealtimeDiffServer::new();
    /// let session_id = server.create_session("statute-123");
    /// let result = server.end_session(&session_id);
    /// assert!(result.is_ok());
    /// ```
    pub fn end_session(&self, session_id: &str) -> DiffResult<DiffUpdate> {
        let mut state = self.lock();
        state.session(session_id)?;
        let update = update(session_id, UpdateType::SessionEnded, state.clock.as_ref());
        state.publish(session_id, &update);
        state.sessions.remove(session_id);
        Ok(update)
    }
}

impl State {
    fn session(&mut self, session_id: &str) -> DiffResult<&mut Session> {
        self.sessions
            .get_mut(session_id)
            .ok_or_else(|| DiffError::InvalidComparison(format!("Session not found: {session_id}")))
    }

    /// Records an update and hands it to the subscribers, under the lock of
    /// the sessions, so that they get the updates in order.
    fn publish(&mut self, session_id: &str, update: &DiffUpdate) {
        if let Some(session) = self.sessions.get_mut(session_id) {
            session.history.push(update.clone());
            if let Some(events) = &self.events {
                events.notify(&session.statute_id, update);
            }
        }
    }
}

impl Session {
    fn current(&self) -> DiffResult<&Statute> {
        self.current.as_ref().ok_or_else(|| {
            DiffError::InvalidComparison(format!(
                "the session has no text of statute '{}'; use create_session_with or load_statute",
                self.statute_id
            ))
        })
    }

    fn submitted(&self, change: &Change) -> DiffResult<Submitted> {
        let current = self.current()?;
        match apply_change(current, change) {
            Ok(after) => return Ok(Submitted::Accepted(Box::new(after))),
            Err(PatchError::Invalid(reason)) => return Err(DiffError::InvalidComparison(reason)),
            Err(PatchError::Stale) => {}
        }
        let made_from = self
            .earlier
            .iter()
            .rev()
            .find_map(|base| Some((base, apply_change(base, change).ok()?)));
        let Some((base, proposed)) = made_from else {
            return Err(DiffError::InvalidComparison(format!(
                "the change of {} was made from a version that this session does not have",
                change.target
            )));
        };
        let merged = three_way_merge(base, current, &proposed, MergeStrategy::Ours)?;
        if merged.clean {
            return Ok(Submitted::Accepted(Box::new(merged.statute)));
        }
        let since = diff(base, current)?.changes;
        let first = since
            .iter()
            .find(|first| first.target == change.target)
            .or_else(|| since.iter().find(|c| same_field(&c.target, &change.target)))
            .cloned();
        Ok(Submitted::Conflict(Box::new(OpenConflict {
            base: base.clone(),
            found_in: current.clone(),
            first,
            second: change.clone(),
            proposed,
        })))
    }

    /// Goes on to the next state, if `changes` says that there is one.
    fn advance(&mut self, after: Statute, changes: Option<&StatuteDiff>) {
        if changes.is_none_or(|diff| diff.changes.is_empty()) {
            return;
        }
        if let Some(before) = self.current.replace(after) {
            self.earlier.push_back(before);
        }
        if self.earlier.len() > MAX_REVISIONS {
            self.earlier.pop_front();
        }
    }
}

impl OpenConflict {
    fn info(&self) -> ConflictInfo {
        let target = &self.second.target;
        let modified = |change: &Change| change.change_type == ChangeType::Modified;
        let both_modified = modified(&self.second) && self.first.as_ref().is_some_and(modified);
        let (conflict_type, kind) = if both_modified {
            (ConflictType::ConcurrentModification, "Concurrent")
        } else {
            (ConflictType::IncompatibleChanges, "Incompatible")
        };
        ConflictInfo {
            conflict_type,
            description: format!("{kind} changes of {target}"),
            conflicting_changes: self.first.iter().chain([&self.second]).cloned().collect(),
            suggested_resolution: self
                .combined(&self.found_in)
                .is_ok()
                .then_some(ConflictResolution::Merge),
        }
    }

    /// The statute after the resolution, and the change that led to it.
    fn resolved(
        &self,
        current: &Statute,
        resolution: ConflictResolution,
    ) -> DiffResult<(Statute, Option<Change>)> {
        if matches!(resolution, ConflictResolution::UseFirst) {
            return Ok((current.clone(), self.first.clone()));
        }
        let target = &self.second.target;
        let of_field = |old: &Statute, new: &Statute| -> DiffResult<Option<Change>> {
            let changes = diff(old, new)?.changes;
            Ok(changes.into_iter().find(|c| same_field(&c.target, target)))
        };
        if of_field(&self.found_in, current)?.is_some() {
            return Err(DiffError::InvalidComparison(format!(
                "{target} has changed again since the conflict was found; \
                 keep the first change and submit a new one"
            )));
        }
        match resolution {
            ConflictResolution::UseFirst => Ok((current.clone(), self.first.clone())),
            ConflictResolution::UseSecond => Ok((
                self.onto(current, &self.proposed)?,
                Some(self.second.clone()),
            )),
            ConflictResolution::Merge => {
                let merged = self.combined(current)?;
                let change = of_field(current, &merged)?;
                Ok((merged, change))
            }
            ConflictResolution::Custom { merged_change } => {
                if !same_field(&merged_change.target, target) {
                    return Err(DiffError::InvalidComparison(format!(
                        "the conflict is about {target}, not about {}",
                        merged_change.target
                    )));
                }
                let after = match apply_change(current, &merged_change) {
                    Err(PatchError::Stale) => apply_change(&self.base, &merged_change)
                        .map(|proposed| self.onto(current, &proposed)),
                    applied => applied.map(Ok),
                };
                let after = after.map_err(|err| {
                    DiffError::InvalidComparison(match err {
                        PatchError::Invalid(reason) => reason,
                        PatchError::Stale => "the merged change starts neither from the current \
                                              value nor from the one before both changes"
                            .to_string(),
                    })
                })??;
                Ok((after, Some(merged_change)))
            }
        }
    }

    /// What changed from the base to `proposed`, carried over to the current
    /// statute, where it wins.
    fn onto(&self, current: &Statute, proposed: &Statute) -> DiffResult<Statute> {
        let merged = three_way_merge(&self.base, current, proposed, MergeStrategy::Theirs)?;
        Ok(merged.statute)
    }

    /// Both changes, if every conflict between them can be settled by keeping
    /// both sides.
    fn combined(&self, current: &Statute) -> DiffResult<Statute> {
        let merged = three_way_merge(&self.base, current, &self.proposed, MergeStrategy::Union)?;
        let exclusive = merged.conflicts.iter().find(|conflict| {
            !matches!(
                conflict.resolution,
                Some(merge::ConflictResolution::Combined)
            )
        });
        match exclusive {
            None => Ok(merged.statute),
            Some(conflict) => Err(DiffError::MergeConflict {
                location: self.second.target.to_string(),
                description: conflict.description.clone(),
            }),
        }
    }
}

/// Whether both are parts of the same field: the preconditions and the
/// exceptions are one field each, because their positions move.
fn same_field(a: &ChangeTarget, b: &ChangeTarget) -> bool {
    use ChangeTarget::{Metadata, Precondition};
    match (a, b) {
        (Precondition { .. }, Precondition { .. }) => true,
        (Metadata { key: a }, Metadata { key: b }) => {
            let exceptions = |key: &str| key.starts_with(crate::fields::EXCEPTION_PREFIX);
            a == b || (exceptions(a) && exceptions(b))
        }
        (a, b) => a == b,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use legalis_core::clock::FixedClock;
    use legalis_core::{Condition, Effect, EffectType};

    fn law() -> Statute {
        Statute::new("law", "Old", Effect::new(EffectType::Grant, "Benefit"))
            .with_precondition(condition("a"))
            .with_precondition(condition("b"))
    }

    fn condition(key: &str) -> Condition {
        Condition::HasAttribute { key: key.into() }
    }

    fn change(edit: impl FnOnce(&mut Statute)) -> Change {
        let mut edited = law();
        edit(&mut edited);
        diff(&law(), &edited).expect("diff").changes.remove(0)
    }

    fn title(title: &str) -> Change {
        change(|law| law.title = title.to_string())
    }

    fn server() -> (RealtimeDiffServer, String) {
        let clock = FixedClock::from_unix_seconds(1_000).expect("time");
        let server = RealtimeDiffServer::new().with_clock(Arc::new(clock));
        let session = server.create_session_with(law());
        (server, session)
    }

    /// A session with an open conflict between two changes.
    fn conflict(first: Change, second: Change) -> (RealtimeDiffServer, String, DiffUpdate) {
        let (server, session) = server();
        server.submit_change(&session, "a", first).expect("first");
        let update = server.submit_change(&session, "b", second).expect("second");
        assert_eq!(update.update_type, UpdateType::Conflict);
        (server, session, update)
    }

    #[test]
    fn users_join_and_leave() {
        let (server, session) = server();
        server.join_session(&session, "user").expect("joined");
        server.join_session(&session, "user").expect("joined");
        assert_eq!(server.get_active_users(&session).expect("users"), ["user"]);
        server.leave_session(&session, "user").expect("left");
        assert!(server.get_active_users(&session).expect("users").is_empty());
        assert!(server.join_session("other", "user").is_err());
    }

    #[test]
    fn a_change_is_carried_out() {
        let (server, session) = server();
        let update = server
            .submit_change(&session, "user", title("New"))
            .expect("accepted");
        assert_eq!(update.update_type, UpdateType::Incremental);
        assert_eq!(update.timestamp, 1_000_000);
        let changes = update.diff.expect("diff").changes;
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].new_value.as_deref(), Some("New"));
        assert_eq!(
            server.current_statute(&session).expect("statute").title,
            "New"
        );
        // Made from the first version, and still good: something else changed.
        let logic = change(|law| law.discretion_logic = Some("logic".into()));
        server
            .submit_change(&session, "other", logic)
            .expect("accepted");
        let now = server.current_statute(&session).expect("statute");
        assert_eq!(
            (now.title.as_str(), now.discretion_logic.as_deref()),
            ("New", Some("logic"))
        );
        assert_eq!(server.get_history(&session).expect("history").len(), 2);
        // The same change by somebody else is no conflict.
        let again = server
            .submit_change(&session, "other", title("New"))
            .expect("same");
        assert_eq!(again.update_type, UpdateType::Incremental);
        assert!(again.diff.expect("diff").changes.is_empty());
    }

    #[test]
    fn a_change_of_a_moved_condition_finds_it() {
        let (server, session) = server();
        let removed = change(|law| drop(law.preconditions.remove(0)));
        let edited = change(|law| law.preconditions[1] = condition("c"));
        server
            .submit_change(&session, "a", removed)
            .expect("accepted");
        server
            .submit_change(&session, "b", edited)
            .expect("accepted");
        assert_eq!(
            server
                .current_statute(&session)
                .expect("statute")
                .preconditions,
            [condition("c")]
        );
    }

    #[test]
    fn a_change_from_nowhere_is_refused() {
        let (server, session) = server();
        let mut unknown = title("New");
        unknown.old_value = Some("Never".to_string());
        assert!(server.submit_change(&session, "user", unknown).is_err());
        let mut unreadable = change(|law| law.version = 2);
        unreadable.new_value = Some("two".to_string());
        assert!(server.submit_change(&session, "user", unreadable).is_err());
        let now = server.current_statute(&session).expect("statute");
        assert!(diff(&law(), &now).expect("diff").changes.is_empty());
        assert!(server.get_history(&session).expect("history").is_empty());
    }

    #[test]
    fn a_session_gets_its_statute_once() {
        let server = RealtimeDiffServer::new();
        let session = server.create_session("law");
        assert!(
            server
                .submit_change(&session, "user", title("New"))
                .is_err()
        );
        let mut other = law();
        other.id = "other".to_string();
        assert!(matches!(
            server.load_statute(&session, other),
            Err(DiffError::IdMismatch(..))
        ));
        server.load_statute(&session, law()).expect("loaded");
        assert!(server.load_statute(&session, law()).is_err());
        server
            .submit_change(&session, "user", title("New"))
            .expect("accepted");
    }

    #[test]
    fn a_conflict_changes_nothing_until_it_is_resolved() {
        let (server, session, update) = conflict(title("New1"), title("New2"));
        let info = update.conflict.expect("conflict");
        assert_eq!(info.conflict_type, ConflictType::ConcurrentModification);
        assert!(info.suggested_resolution.is_none());
        let ends: Vec<_> = info
            .conflicting_changes
            .iter()
            .filter_map(|change| change.new_value.as_deref())
            .collect();
        assert_eq!(ends, ["New1", "New2"]);
        assert_eq!(
            server.current_statute(&session).expect("statute").title,
            "New1"
        );

        // Two titles cannot be merged, and the conflict stays open.
        let id = &update.update_id;
        assert!(matches!(
            server.resolve_conflict(&session, id, ConflictResolution::Merge),
            Err(DiffError::MergeConflict { .. })
        ));
        assert_eq!(
            server.current_statute(&session).expect("statute").title,
            "New1"
        );
        let resolved = server
            .resolve_conflict(&session, id, ConflictResolution::UseSecond)
            .expect("resolved");
        assert_eq!(resolved.update_type, UpdateType::ConflictResolved);
        assert_eq!(resolved.diff.expect("diff").changes.len(), 1);
        assert_eq!(
            server.current_statute(&session).expect("statute").title,
            "New2"
        );
        // Once only.
        assert!(
            server
                .resolve_conflict(&session, id, ConflictResolution::UseFirst)
                .is_err()
        );
    }

    #[test]
    fn what_is_no_conflict_cannot_be_resolved() {
        let (server, session) = server();
        let update = server
            .submit_change(&session, "user", title("New"))
            .expect("accepted");
        for id in [update.update_id.as_str(), "unknown"] {
            assert!(
                server
                    .resolve_conflict(&session, id, ConflictResolution::UseFirst)
                    .is_err()
            );
        }
    }

    #[test]
    fn a_merge_keeps_both_changes() {
        let names = |name: &str| change(|law| law.applies_to = vec![name.to_string()]);
        let (server, session, update) = conflict(names("person"), names("company"));
        let info = update.conflict.expect("conflict");
        assert!(matches!(
            info.suggested_resolution,
            Some(ConflictResolution::Merge)
        ));
        let resolved = server
            .resolve_conflict(&session, &update.update_id, ConflictResolution::Merge)
            .expect("merged");
        assert!(resolved.change.is_some());
        let mut both = server
            .current_statute(&session)
            .expect("statute")
            .applies_to;
        both.sort();
        assert_eq!(both, ["company", "person"]);
    }

    #[test]
    fn a_custom_change_settles_the_conflict() {
        for from in ["Old", "New1"] {
            let (server, session, update) = conflict(title("New1"), title("New2"));
            let resolve = |merged_change| {
                let custom = ConflictResolution::Custom { merged_change };
                server.resolve_conflict(&session, &update.update_id, custom)
            };
            assert!(resolve(change(|law| law.version = 2)).is_err());
            let mut both = title("Both");
            both.old_value = Some("Never".to_string());
            assert!(resolve(both.clone()).is_err());
            both.old_value = Some(from.to_string());
            resolve(both).expect("resolved");
            assert_eq!(
                server.current_statute(&session).expect("statute").title,
                "Both"
            );
        }
    }

    #[test]
    fn a_conflict_that_was_overtaken_only_ends() {
        let (server, session, update) = conflict(title("New1"), title("New2"));
        let mut third = title("New3");
        third.old_value = Some("New1".to_string());
        server
            .submit_change(&session, "c", third)
            .expect("accepted");
        let resolve = |resolution| server.resolve_conflict(&session, &update.update_id, resolution);
        assert!(resolve(ConflictResolution::UseSecond).is_err());
        let kept = resolve(ConflictResolution::UseFirst).expect("ended");
        assert!(kept.diff.expect("diff").changes.is_empty());
        assert_eq!(
            server.current_statute(&session).expect("statute").title,
            "New3"
        );
    }

    #[test]
    fn subscribers_get_every_update() {
        let events = ServerSentEvents::new();
        let subscriber = events.subscribe("law");
        let server = RealtimeDiffServer::new().with_events(events.clone());
        let session = server.create_session_with(law());
        server
            .submit_change(&session, "a", title("New1"))
            .expect("first");
        let second = server
            .submit_change(&session, "b", title("New2"))
            .expect("second");
        server
            .resolve_conflict(&session, &second.update_id, ConflictResolution::UseFirst)
            .expect("resolved");
        server.end_session(&session).expect("ended");
        assert!(server.end_session(&session).is_err());
        let kinds: Vec<_> = events
            .take(&subscriber)
            .expect("subscribed")
            .updates
            .iter()
            .map(|event| event.update.update_type)
            .collect();
        assert_eq!(
            kinds,
            [
                UpdateType::Incremental,
                UpdateType::Conflict,
                UpdateType::ConflictResolved,
                UpdateType::SessionEnded
            ]
        );
    }
}
