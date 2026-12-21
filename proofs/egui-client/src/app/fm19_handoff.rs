//! FM-19 app handoff: durable, ordered ends from local playback to the played-offline outbox.
//!
//! The worker surface records one scoped edit and reconciles one scoped partition. It does
//! not decide which end belongs to which play, what happens to an end while its record is in
//! flight, or what a reconnect means for edits captured under another account. This bridge
//! owns those decisions:
//!
//! - A play captures its server, user and profile when it starts. Its end is recorded under
//!   that captured scope. No later session is consulted, so a sign-out, profile switch or
//!   reconnect cannot re-attribute a finished play.
//! - Ends are queued in completion order and are never overwritten. One record is in flight
//!   at a time, and an end leaves the queue only when the worker acknowledges that exact
//!   request id.
//! - A failed record stays queued for a bounded number of retries with backoff and is then
//!   parked with its message, not dropped.
//! - A reconnect reconciles only the connected account's partition. Backlog in other
//!   partitions is reported through the reconcile reply.
//!
//! This module is pure: time and the live identity are arguments, and the returned jobs are
//! submitted by the app through the worker. The played-offline file remains the durable store.

use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use kattri_client_core::played_offline::{OutboxError, OutboxScope};

/// Ends kept in memory before a finished play is refused instead of overwriting an older one.
pub(crate) const MAX_PENDING_ENDS: usize = 64;
/// Plays that may wait for their end event at once. A single player normally has one.
const MAX_ACTIVE_PLAYS: usize = 8;
/// Record attempts before an end is parked for an explicit decision.
const MAX_RECORD_ATTEMPTS: u32 = 5;
/// Reconcile attempts before the pass is parked until the next connection.
const MAX_RECONCILE_ATTEMPTS: u32 = 3;
/// Automatic reconcile passes after one connection before waiting for a new trigger.
const MAX_CONSECUTIVE_RECONCILES: u32 = 8;
const RETRY_BASE: Duration = Duration::from_secs(2);
const RETRY_CAP: Duration = Duration::from_secs(60);
/// A short pause between passes while the outbox still has entries.
const RECONCILE_CONTINUE: Duration = Duration::from_millis(500);
/// The subdirectory of one profile that owns the outbox and its stable identity.
pub(crate) const OUTBOX_DIR: &str = "played-offline";
pub(crate) const OUTBOX_FILE: &str = "outbox.json";
pub(crate) const PROFILE_ID_FILE: &str = "profile-id";
const MAX_PROFILE_ID_BYTES: usize = 128;

/// The outbox file of one profile. It lives inside the profile folder, so a profile rename
/// moves it together with the stable profile id.
pub(crate) fn outbox_path(profile_dir: &Path) -> PathBuf {
    profile_dir.join(OUTBOX_DIR).join(OUTBOX_FILE)
}

/// Why a profile id file could not be read or created.
#[derive(Debug)]
pub(crate) enum ProfileIdError {
    Io(io::Error),
    /// The file exists but its content is not a usable id. It is never overwritten.
    Invalid,
}

impl fmt::Display for ProfileIdError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => write!(formatter, "profile identity: {error}"),
            Self::Invalid => formatter.write_str("profile identity: the saved id is not usable"),
        }
    }
}

impl std::error::Error for ProfileIdError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            Self::Invalid => None,
        }
    }
}

fn valid_profile_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_PROFILE_ID_BYTES
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
}

fn checked_profile_id(value: &str) -> Result<String, ProfileIdError> {
    if valid_profile_id(value) {
        Ok(value.to_owned())
    } else {
        Err(ProfileIdError::Invalid)
    }
}

/// Load the stable identity of one profile, creating it on first use.
///
/// The id lives inside the profile folder, so renaming the profile moves it too and the
/// outbox scope does not change. `generate` is only called when the file is missing; two
/// processes racing on the same folder both end up with the one `create_new` accepted.
pub(crate) fn load_or_create_profile_id(
    dir: &Path,
    generate: impl FnOnce() -> String,
) -> Result<String, ProfileIdError> {
    let path = dir.join(PROFILE_ID_FILE);
    match std::fs::read_to_string(&path) {
        Ok(text) => return checked_profile_id(text.trim()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(ProfileIdError::Io(error)),
    }
    std::fs::create_dir_all(dir).map_err(ProfileIdError::Io)?;
    let generated = generate();
    if !valid_profile_id(&generated) {
        return Err(ProfileIdError::Invalid);
    }
    match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
    {
        Ok(mut file) => {
            use io::Write as _;
            file.write_all(generated.as_bytes())
                .and_then(|()| file.write_all(b"\n"))
                .and_then(|()| file.sync_all())
                .map_err(ProfileIdError::Io)?;
            Ok(generated)
        }
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            let text = std::fs::read_to_string(&path).map_err(ProfileIdError::Io)?;
            checked_profile_id(text.trim())
        }
        Err(error) => Err(ProfileIdError::Io(error)),
    }
}

/// The identity of the signed-in account and running profile, read from the app.
///
/// It is a plain value: comparing it is cheap, and building the outbox scope from it can
/// still be refused (an unusable server address, or a scope part the outbox rejects).
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct LiveIdentity {
    pub(crate) base_url: String,
    pub(crate) server_id: Option<String>,
    pub(crate) user_id: String,
    pub(crate) profile_id: String,
    pub(crate) outbox_path: PathBuf,
}

/// A captured scope. It never changes after the play starts.
#[derive(Clone, Debug, Eq, PartialEq)]
struct LiveBinding {
    scope: OutboxScope,
    outbox_path: PathBuf,
}

impl LiveIdentity {
    fn capture(&self) -> Result<LiveBinding, OutboxError> {
        let server = OutboxScope::server_key(&self.base_url, self.server_id.as_deref())?;
        Ok(LiveBinding {
            scope: OutboxScope::new(server, &self.user_id, &self.profile_id)?,
            outbox_path: self.outbox_path.clone(),
        })
    }
}

/// What happened to one end.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum EndOutcome {
    /// Queued for a durable record.
    Queued,
    /// Kept but never recordable: it has no captured scope. Visible through
    /// [`Handoff::take_unrecordable_end`].
    Parked,
    /// No play with that generation was waiting for an end.
    Unmatched,
    /// The queue is full; the end was refused rather than overwriting an older one.
    QueueFull,
}

/// One record the app must submit through the worker.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct RecordJob {
    pub(crate) request_id: u64,
    pub(crate) outbox_path: PathBuf,
    pub(crate) scope: OutboxScope,
    pub(crate) item_id: String,
    pub(crate) played: bool,
    pub(crate) position_ticks: Option<i64>,
}

/// One reconcile pass the app must submit through the worker.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct ReconcileJob {
    pub(crate) request_id: u64,
    pub(crate) outbox_path: PathBuf,
    pub(crate) scope: OutboxScope,
}

/// How a reply related to the bridge's in-flight work.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ReplyOutcome {
    /// The reply completed (or advanced) the matching request.
    Accepted,
    /// The reply named no current request: a duplicate or one from an older pass.
    Stale,
    /// The reply named another item or watched value than the request carried.
    Mismatch,
}

/// Why an end is parked.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum ParkedReason {
    /// No identity was captured when the play started.
    Unscoped,
    /// Retries were exhausted; the message is the last safe worker text.
    Failed(String),
    /// A reply named a different item or watched value.
    AckMismatch,
}

impl ParkedReason {
    /// Safe text for a notice.
    pub(crate) fn message(&self) -> &str {
        match self {
            Self::Unscoped => "the play had no captured account, so it cannot be recorded",
            Self::Failed(message) => message,
            Self::AckMismatch => "the saved reply did not match the finished play",
        }
    }
}

/// Something the app should show. The bridge carries no UI text of its own beyond worker
/// messages; the app maps each notice to a localized line.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum HandoffNotice {
    /// Entries wait in other profiles or servers.
    OtherPending(usize),
    /// Entries were skipped after an unconfirmed reply.
    Blocked(usize),
    /// A corrupt outbox was preserved at this path.
    MovedAside(String),
    /// A record failed and will be retried.
    RecordRetrying { item_id: String, message: String },
    /// A record will not be retried without a new decision.
    RecordParked {
        item_id: String,
        reason: ParkedReason,
    },
    /// The reconnect pass stopped retrying.
    ReconcileParked(String),
    /// The end queue is full; a finished play was refused.
    QueueFull,
    /// A play was replaced before its end event was known.
    Superseded { item_id: String },
    /// A play without a captured account finished and cannot be recorded.
    Unscoped { item_id: String },
    /// The live account could not be turned into an outbox scope.
    CaptureFailed(String),
    /// The stable profile identity could not be read or created.
    ProfileFailed(String),
    /// A negative position was dropped; the watched flag is still recorded.
    NegativePosition { item_id: String },
}

/// One finished play that cannot be recorded, as the app's public boundary shows it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct LocalEndView {
    pub(crate) item_id: String,
    /// The saved download owner, when the play came from one.
    pub(crate) server_id: Option<String>,
    pub(crate) user_id: Option<String>,
    pub(crate) position_ticks: Option<i64>,
    pub(crate) completed: bool,
}

struct ActivePlay {
    generation: u64,
    item_id: String,
    scope: Option<PlayScope>,
    /// The saved download owner, kept so a parked end still says who it belonged to.
    owner: Option<(String, String)>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct PlayScope {
    scope: OutboxScope,
    outbox_path: PathBuf,
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum EndState {
    Queued { retry_at: Instant },
    InFlight { request_id: u64 },
    Parked { reason: ParkedReason },
}

struct PendingEnd {
    item_id: String,
    played: bool,
    position_ticks: Option<i64>,
    scope: Option<PlayScope>,
    /// The saved download owner, for a parked end's scope report.
    owner: Option<(String, String)>,
    attempts: u32,
    state: EndState,
}

impl PendingEnd {
    fn is_parked(&self) -> bool {
        matches!(&self.state, EndState::Parked { .. })
    }
}

/// The newest Play press, kept so an answer for an older one is refused.
#[derive(Clone, Debug, Eq, PartialEq)]
struct PlayIntent {
    request_id: u64,
    item_id: String,
    outcome: PlayIntentOutcome,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum PlayIntentOutcome {
    /// Waiting for the worker's answer.
    Waiting,
    /// The ready event was accepted; a duplicate or a later failure is ignored.
    Started,
    /// The press failed; a late ready for it must not play.
    Failed,
}

fn backoff(attempts: u32) -> Duration {
    let shift = attempts.saturating_sub(1).min(5);
    (RETRY_BASE * (1_u32 << shift)).min(RETRY_CAP)
}

/// The app handoff state machine. See the module documentation.
#[derive(Default)]
pub(crate) struct Handoff {
    next_request_id: u64,
    active: VecDeque<ActivePlay>,
    ends: VecDeque<PendingEnd>,
    record_in_flight: Option<u64>,
    observed: Option<LiveIdentity>,
    observed_binding: Option<LiveBinding>,
    profile_paths: HashMap<String, PathBuf>,
    profile_ids: HashMap<PathBuf, String>,
    reconcile_in_flight: Option<u64>,
    reconcile_at: Option<Instant>,
    reconcile_attempts: u32,
    reconcile_parked: bool,
    reconcile_passes: u32,
    newest_play_intent: Option<PlayIntent>,
    notices: VecDeque<HandoffNotice>,
}

impl Handoff {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    fn allocate_request_id(&mut self) -> u64 {
        self.next_request_id = self.next_request_id.wrapping_add(1);
        self.next_request_id
    }

    fn push_notice(&mut self, notice: HandoffNotice) {
        // Keep the newest notices; a flood must not grow without bound.
        const MAX_NOTICES: usize = 16;
        if self.notices.len() == MAX_NOTICES {
            let _ = self.notices.pop_front();
        }
        self.notices.push_back(notice);
    }

    /// The next notice to show, once.
    pub(crate) fn take_notice(&mut self) -> Option<HandoffNotice> {
        self.notices.pop_front()
    }

    /// Remember the Play press so an answer for an older one is refused.
    pub(crate) fn play_requested(&mut self, request_id: u64, item_id: &str) {
        self.newest_play_intent = Some(PlayIntent {
            request_id,
            item_id: item_id.to_owned(),
            outcome: PlayIntentOutcome::Waiting,
        });
    }

    /// A reply from a previous connection must never start playback in the new account.
    pub(crate) fn invalidate_play_request(&mut self) {
        self.newest_play_intent = None;
    }

    /// Whether this ready event belongs to the newest Play press.
    ///
    /// The first matching ready consumes the press, so one press starts at most one play.
    pub(crate) fn play_ready(&mut self, request_id: u64, item_id: &str) -> bool {
        let Some(intent) = self.newest_play_intent.as_mut() else {
            return false;
        };
        if intent.request_id != request_id
            || intent.item_id != item_id
            || intent.outcome != PlayIntentOutcome::Waiting
        {
            return false;
        }
        intent.outcome = PlayIntentOutcome::Started;
        true
    }

    /// A refused play. The failed press stays the last word, so an older ready cannot play.
    pub(crate) fn play_failed(&mut self, request_id: u64, item_id: &str) -> bool {
        let Some(intent) = self.newest_play_intent.as_mut() else {
            return false;
        };
        if intent.request_id != request_id
            || intent.item_id != item_id
            || intent.outcome != PlayIntentOutcome::Waiting
        {
            return false;
        }
        intent.outcome = PlayIntentOutcome::Failed;
        true
    }

    /// Capture the identity of one play. Called once, before the player is handed the file.
    ///
    /// `owner` is the saved download owner, if the play came from a download. It is kept
    /// even when no scope can be captured, so a parked end still reports who it belonged to.
    pub(crate) fn play_started(
        &mut self,
        generation: u64,
        item_id: &str,
        identity: Option<&LiveIdentity>,
        owner: Option<(&str, &str)>,
    ) {
        let scope = match identity {
            Some(identity) => match identity.capture() {
                Ok(binding) => Some(PlayScope {
                    scope: binding.scope,
                    outbox_path: binding.outbox_path,
                }),
                Err(error) => {
                    self.push_notice(HandoffNotice::CaptureFailed(error.to_string()));
                    None
                }
            },
            None => None,
        };
        if self.active.len() >= MAX_ACTIVE_PLAYS
            && let Some(superseded) = self.active.pop_front()
        {
            self.push_notice(HandoffNotice::Superseded {
                item_id: superseded.item_id,
            });
        }
        self.active.push_back(ActivePlay {
            generation,
            item_id: item_id.to_owned(),
            scope,
            owner: owner.map(|(server_id, user_id)| (server_id.to_owned(), user_id.to_owned())),
        });
    }

    /// A play was cancelled before its end can arrive (back, refusal, reset).
    pub(crate) fn play_cancelled(&mut self, generation: u64) -> bool {
        let Some(index) = self
            .active
            .iter()
            .position(|play| play.generation == generation)
        else {
            return false;
        };
        self.active.remove(index);
        true
    }

    /// Queue the end of a play. `completed` is a natural end of a loaded file; the outbox
    /// reconciles only the watched flag, so it is the watched decision today.
    pub(crate) fn play_ended(
        &mut self,
        generation: u64,
        position_ticks: Option<i64>,
        completed: bool,
        now: Instant,
    ) -> EndOutcome {
        let Some(index) = self
            .active
            .iter()
            .position(|play| play.generation == generation)
        else {
            return EndOutcome::Unmatched;
        };
        let Some(play) = self.active.remove(index) else {
            return EndOutcome::Unmatched;
        };
        if self.ends.len() >= MAX_PENDING_ENDS {
            // A recordable end replaces a dead entry (one that can never be recorded),
            // never another recordable or retryable one.
            let dead = if play.scope.is_some() {
                self.dead_parked_index()
            } else {
                None
            };
            match dead {
                Some(dead) => {
                    let _ = self.ends.remove(dead);
                }
                None => {
                    self.push_notice(HandoffNotice::QueueFull);
                    return EndOutcome::QueueFull;
                }
            }
        }
        let position_ticks = match position_ticks {
            Some(ticks) if ticks < 0 => {
                self.push_notice(HandoffNotice::NegativePosition {
                    item_id: play.item_id.clone(),
                });
                None
            }
            other => other,
        };
        let parked = play.scope.is_none();
        if parked {
            self.push_notice(HandoffNotice::Unscoped {
                item_id: play.item_id.clone(),
            });
        }
        self.ends.push_back(PendingEnd {
            item_id: play.item_id,
            played: completed,
            position_ticks,
            scope: play.scope,
            owner: play.owner,
            attempts: 0,
            state: if parked {
                EndState::Parked {
                    reason: ParkedReason::Unscoped,
                }
            } else {
                EndState::Queued { retry_at: now }
            },
        });
        if parked {
            EndOutcome::Parked
        } else {
            EndOutcome::Queued
        }
    }

    /// The oldest end that can never be recorded, once. Scoped ends stay for their record.
    pub(crate) fn take_unrecordable_end(&mut self) -> Option<LocalEndView> {
        let index = self.ends.iter().position(PendingEnd::is_parked)?;
        let end = self.ends.remove(index)?;
        let (server_id, user_id) = match end.owner {
            Some((server_id, user_id)) => (Some(server_id), Some(user_id)),
            None => (None, None),
        };
        Some(LocalEndView {
            item_id: end.item_id,
            server_id,
            user_id,
            position_ticks: end.position_ticks,
            completed: end.played,
        })
    }

    /// Report the live identity, or its absence, once per change.
    pub(crate) fn observe(&mut self, identity: Option<LiveIdentity>, now: Instant) {
        if identity == self.observed {
            return;
        }
        match identity {
            Some(identity) => {
                if let Some(previous) = self
                    .profile_paths
                    .insert(identity.profile_id.clone(), identity.outbox_path.clone())
                    && previous != identity.outbox_path
                {
                    self.remap_profile_path(&previous, &identity.outbox_path);
                }
                match identity.capture() {
                    Ok(binding) => self.observed_binding = Some(binding),
                    Err(error) => {
                        self.observed_binding = None;
                        self.push_notice(HandoffNotice::CaptureFailed(error.to_string()));
                    }
                }
                self.observed = Some(identity);
                self.reconcile_attempts = 0;
                self.reconcile_parked = false;
                self.reconcile_passes = 0;
                // A reply from the previous connection is not this connection's result.
                self.reconcile_in_flight = None;
                self.reconcile_at = Some(now);
                self.unpark_matching(now);
            }
            None => {
                self.observed = None;
                self.observed_binding = None;
                self.reconcile_at = None;
            }
        }
    }

    /// Move every captured path from a renamed profile folder to its new one.
    ///
    /// The outbox scope keeps the stable profile id, so only paths change.
    fn remap_profile_path(&mut self, from: &Path, to: &Path) {
        let remap = |path: &mut PathBuf| {
            if let Ok(rest) = path.strip_prefix(from) {
                *path = to.join(rest);
            }
        };
        for end in &mut self.ends {
            if let Some(scope) = end.scope.as_mut() {
                remap(&mut scope.outbox_path);
            }
        }
        for play in &mut self.active {
            if let Some(scope) = play.scope.as_mut() {
                remap(&mut scope.outbox_path);
            }
        }
        if let Some(observed) = self.observed_binding.as_mut() {
            remap(&mut observed.outbox_path);
        }
    }

    fn unpark_matching(&mut self, now: Instant) {
        let Some(scope) = self
            .observed_binding
            .as_ref()
            .map(|binding| binding.scope.clone())
        else {
            return;
        };
        for end in &mut self.ends {
            if let EndState::Parked {
                reason: ParkedReason::Failed(_),
            } = &end.state
                && end
                    .scope
                    .as_ref()
                    .is_some_and(|captured| captured.scope == scope)
            {
                end.attempts = 0;
                end.state = EndState::Queued { retry_at: now };
            }
        }
    }

    /// The next record to submit, if the oldest live end is due.
    ///
    /// Strict order: a later end is never submitted while an older live end waits.
    pub(crate) fn take_record(&mut self, now: Instant) -> Option<RecordJob> {
        if self.record_in_flight.is_some() {
            return None;
        }
        let index = self.ends.iter().position(|end| !end.is_parked())?;
        let due = matches!(
            &self.ends.get(index)?.state,
            EndState::Queued { retry_at } if *retry_at <= now
        );
        if !due {
            return None;
        }
        let (scope, item_id, played, position_ticks) = {
            let end = self.ends.get(index)?;
            (
                end.scope.clone()?,
                end.item_id.clone(),
                end.played,
                end.position_ticks,
            )
        };
        let request_id = self.allocate_request_id();
        if let Some(end) = self.ends.get_mut(index) {
            end.state = EndState::InFlight { request_id };
        }
        self.record_in_flight = Some(request_id);
        Some(RecordJob {
            request_id,
            outbox_path: scope.outbox_path,
            scope: scope.scope,
            item_id,
            played,
            position_ticks,
        })
    }

    /// The next reconcile pass to submit, if one is due for the connected account.
    pub(crate) fn take_reconcile(&mut self, now: Instant) -> Option<ReconcileJob> {
        if self.reconcile_in_flight.is_some() || self.reconcile_parked {
            return None;
        }
        let at = self.reconcile_at?;
        if at > now {
            return None;
        }
        let (outbox_path, scope) = {
            let binding = self.observed_binding.as_ref()?;
            (binding.outbox_path.clone(), binding.scope.clone())
        };
        let request_id = self.allocate_request_id();
        self.reconcile_in_flight = Some(request_id);
        self.reconcile_at = None;
        Some(ReconcileJob {
            request_id,
            outbox_path,
            scope,
        })
    }

    /// The first parked end that no reconnect or retry can revive.
    fn dead_parked_index(&self) -> Option<usize> {
        self.ends.iter().position(|end| {
            matches!(
                &end.state,
                EndState::Parked { reason } if !matches!(reason, ParkedReason::Failed(_))
            )
        })
    }

    fn in_flight_index(&self, request_id: u64) -> Option<usize> {
        self.ends.iter().position(
            |end| matches!(&end.state, EndState::InFlight { request_id: id } if *id == request_id),
        )
    }

    /// A durable record was acknowledged.
    pub(crate) fn recorded(
        &mut self,
        request_id: u64,
        item_id: &str,
        played: bool,
        pending: usize,
        moved_aside: Option<String>,
        now: Instant,
    ) -> ReplyOutcome {
        let Some(index) = self.in_flight_index(request_id) else {
            return ReplyOutcome::Stale;
        };
        self.record_in_flight = None;
        // A new durable edit is worth a fresh pass, even if the last one stopped.
        if pending > 0 && self.observed_binding.is_some() {
            self.reconcile_parked = false;
            self.reconcile_attempts = 0;
            let next = now + RECONCILE_CONTINUE;
            self.reconcile_at = Some(self.reconcile_at.map_or(next, |at| at.min(next)));
        }
        if let Some(path) = moved_aside {
            self.push_notice(HandoffNotice::MovedAside(path));
        }
        let mismatch = self
            .ends
            .get(index)
            .is_none_or(|end| end.item_id != item_id || end.played != played);
        if mismatch {
            let parked_item = self
                .ends
                .get(index)
                .map_or_else(String::new, |end| end.item_id.clone());
            if let Some(end) = self.ends.get_mut(index) {
                end.state = EndState::Parked {
                    reason: ParkedReason::AckMismatch,
                };
            }
            self.push_notice(HandoffNotice::RecordParked {
                item_id: parked_item,
                reason: ParkedReason::AckMismatch,
            });
            return ReplyOutcome::Mismatch;
        }
        self.ends.remove(index);
        ReplyOutcome::Accepted
    }

    /// A record failed, either in the worker or before it was queued.
    pub(crate) fn record_failed(
        &mut self,
        request_id: u64,
        item_id: Option<&str>,
        message: &str,
        now: Instant,
    ) -> ReplyOutcome {
        let Some(index) = self.in_flight_index(request_id) else {
            return ReplyOutcome::Stale;
        };
        let mismatch = item_id.is_some_and(|item_id| {
            self.ends
                .get(index)
                .is_some_and(|end| end.item_id != item_id)
        });
        if mismatch {
            if let Some(end) = self.ends.get_mut(index) {
                end.state = EndState::Parked {
                    reason: ParkedReason::AckMismatch,
                };
            }
            self.record_in_flight = None;
            self.push_notice(HandoffNotice::RecordParked {
                item_id: item_id.unwrap_or_default().to_owned(),
                reason: ParkedReason::AckMismatch,
            });
            return ReplyOutcome::Mismatch;
        }
        self.record_in_flight = None;
        self.retry_or_park(index, message, now);
        ReplyOutcome::Accepted
    }

    fn retry_or_park(&mut self, index: usize, message: &str, now: Instant) {
        let notice = {
            let Some(end) = self.ends.get_mut(index) else {
                return;
            };
            end.attempts = end.attempts.saturating_add(1);
            if end.attempts >= MAX_RECORD_ATTEMPTS {
                end.state = EndState::Parked {
                    reason: ParkedReason::Failed(message.to_owned()),
                };
                Some(HandoffNotice::RecordParked {
                    item_id: end.item_id.clone(),
                    reason: ParkedReason::Failed(message.to_owned()),
                })
            } else {
                end.state = EndState::Queued {
                    retry_at: now + backoff(end.attempts),
                };
                Some(HandoffNotice::RecordRetrying {
                    item_id: end.item_id.clone(),
                    message: message.to_owned(),
                })
            }
        };
        if let Some(notice) = notice {
            self.push_notice(notice);
        }
    }

    /// A submitted record never entered the worker queue.
    pub(crate) fn record_submit_failed(
        &mut self,
        request_id: u64,
        message: &str,
        now: Instant,
    ) -> ReplyOutcome {
        self.record_failed(request_id, None, message, now)
    }

    /// A reply for either outbox command, routed by its request id.
    pub(crate) fn failed(
        &mut self,
        request_id: u64,
        item_id: Option<&str>,
        message: &str,
        now: Instant,
    ) -> ReplyOutcome {
        if self.reconcile_in_flight == Some(request_id) {
            return self.reconcile_failed(request_id, message, now);
        }
        self.record_failed(request_id, item_id, message, now)
    }

    /// A reconcile pass finished.
    pub(crate) fn reconciled(
        &mut self,
        request_id: u64,
        remaining: usize,
        other_pending: usize,
        blocked: usize,
        moved_aside: Option<String>,
        now: Instant,
    ) -> ReplyOutcome {
        if self.reconcile_in_flight != Some(request_id) {
            return ReplyOutcome::Stale;
        }
        self.reconcile_in_flight = None;
        self.reconcile_attempts = 0;
        if other_pending > 0 {
            self.push_notice(HandoffNotice::OtherPending(other_pending));
        }
        if blocked > 0 {
            self.push_notice(HandoffNotice::Blocked(blocked));
        }
        if let Some(path) = moved_aside {
            self.push_notice(HandoffNotice::MovedAside(path));
        }
        if remaining > 0
            && self.observed_binding.is_some()
            && self.reconcile_passes < MAX_CONSECUTIVE_RECONCILES
        {
            self.reconcile_passes = self.reconcile_passes.saturating_add(1);
            self.reconcile_at = Some(now + RECONCILE_CONTINUE);
        } else {
            self.reconcile_passes = 0;
            self.reconcile_at = None;
        }
        ReplyOutcome::Accepted
    }

    fn reconcile_failed(&mut self, request_id: u64, message: &str, now: Instant) -> ReplyOutcome {
        if self.reconcile_in_flight != Some(request_id) {
            return ReplyOutcome::Stale;
        }
        self.reconcile_in_flight = None;
        self.reconcile_attempts = self.reconcile_attempts.saturating_add(1);
        if self.reconcile_attempts >= MAX_RECONCILE_ATTEMPTS {
            self.reconcile_parked = true;
            self.reconcile_at = None;
            self.push_notice(HandoffNotice::ReconcileParked(message.to_owned()));
        } else {
            self.reconcile_at = Some(now + backoff(self.reconcile_attempts));
        }
        ReplyOutcome::Accepted
    }

    /// A submitted reconcile never entered the worker queue.
    pub(crate) fn reconcile_submit_failed(
        &mut self,
        request_id: u64,
        message: &str,
        now: Instant,
    ) -> ReplyOutcome {
        self.reconcile_failed(request_id, message, now)
    }

    /// How long until the bridge has work that time alone can release.
    pub(crate) fn next_wakeup(&self, now: Instant) -> Option<Duration> {
        let record = self
            .ends
            .iter()
            .find(|end| !end.is_parked())
            .and_then(|end| match &end.state {
                EndState::Queued { retry_at } => Some(*retry_at),
                EndState::InFlight { .. } | EndState::Parked { .. } => None,
            });
        let reconcile = if self.reconcile_parked || self.reconcile_in_flight.is_some() {
            None
        } else {
            self.reconcile_at
        };
        let wait = match (record, reconcile) {
            (Some(record), Some(reconcile)) => Some(record.min(reconcile)),
            (record, reconcile) => record.or(reconcile),
        }?;
        let delay = wait.saturating_duration_since(now);
        (!delay.is_zero()).then_some(delay)
    }

    /// A cached stable profile id for a folder, if it was read already.
    pub(crate) fn cached_profile_id(&self, dir: &Path) -> Option<&str> {
        self.profile_ids.get(dir).map(String::as_str)
    }

    pub(crate) fn remember_profile_id(&mut self, dir: &Path, id: &str) {
        self.profile_ids.insert(dir.to_path_buf(), id.to_owned());
    }

    /// Report a profile identity that could not be read or created.
    pub(crate) fn report_profile_error(&mut self, message: &str) {
        self.push_notice(HandoffNotice::ProfileFailed(message.to_owned()));
    }
}

#[cfg(test)]
mod tests {
    use super::{
        EndOutcome, EndState, Handoff, HandoffNotice, LiveIdentity, ParkedReason, ProfileIdError,
        ReplyOutcome, load_or_create_profile_id, outbox_path,
    };
    use std::path::{Path, PathBuf};
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    fn identity(dir: &str, user: &str, profile: &str) -> LiveIdentity {
        LiveIdentity {
            base_url: "http://127.0.0.1:8096".to_owned(),
            server_id: Some("srv-1".to_owned()),
            user_id: user.to_owned(),
            profile_id: profile.to_owned(),
            outbox_path: outbox_path(Path::new(dir)),
        }
    }

    fn play(
        handoff: &mut Handoff,
        generation: u64,
        item_id: &str,
        identity: Option<&LiveIdentity>,
        now: Instant,
    ) -> EndOutcome {
        handoff.play_started(generation, item_id, identity, None);
        handoff.play_ended(generation, Some(120), true, now)
    }

    fn temp_dir(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_nanos());
        let dir = std::env::temp_dir().join(format!(
            "kattri-fm19-handoff-{label}-{}-{nanos:x}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        dir
    }

    fn notices(handoff: &mut Handoff) -> Vec<HandoffNotice> {
        std::iter::from_fn(|| handoff.take_notice()).collect()
    }

    #[test]
    fn a_delayed_reply_only_removes_its_own_end() {
        let now = Instant::now();
        let mut handoff = Handoff::new();
        let account = identity("C:/p", "user-1", "profile-1");
        handoff.observe(Some(account.clone()), now);
        assert_eq!(
            play(&mut handoff, 1, "item-1", Some(&account), now),
            EndOutcome::Queued
        );
        assert_eq!(
            play(&mut handoff, 2, "item-2", Some(&account), now),
            EndOutcome::Queued
        );

        let first = handoff.take_record(now).expect("first record");
        assert_eq!(first.item_id, "item-1");
        assert!(handoff.take_record(now).is_none(), "one record at a time");

        assert_eq!(
            handoff.recorded(first.request_id, "item-1", true, 1, None, now),
            ReplyOutcome::Accepted
        );
        // The same reply arriving twice must not release the next end.
        assert_eq!(
            handoff.recorded(first.request_id, "item-1", true, 1, None, now),
            ReplyOutcome::Stale
        );
        let second = handoff.take_record(now).expect("second record");
        assert_eq!(second.item_id, "item-2");
        assert_ne!(second.request_id, first.request_id);
        assert_eq!(
            handoff.recorded(second.request_id, "item-2", true, 0, None, now),
            ReplyOutcome::Accepted
        );
    }

    #[test]
    fn identical_item_ids_keep_separate_ends() {
        let now = Instant::now();
        let mut handoff = Handoff::new();
        let account = identity("C:/p", "user-1", "profile-1");
        handoff.observe(Some(account.clone()), now);
        assert_eq!(
            play(&mut handoff, 1, "same", Some(&account), now),
            EndOutcome::Queued
        );
        assert_eq!(
            play(&mut handoff, 2, "same", Some(&account), now),
            EndOutcome::Queued
        );

        let first = handoff.take_record(now).expect("first");
        assert_eq!(
            handoff.recorded(first.request_id, "same", true, 1, None, now),
            ReplyOutcome::Accepted
        );
        let second = handoff.take_record(now).expect("second");
        assert_eq!(second.item_id, "same");
        assert_ne!(second.request_id, first.request_id);
        assert_eq!(
            handoff.recorded(second.request_id, "same", true, 0, None, now),
            ReplyOutcome::Accepted
        );
    }

    #[test]
    fn a_switch_keeps_the_scope_captured_at_play_start() {
        let now = Instant::now();
        let mut handoff = Handoff::new();
        let first_account = identity("C:/a", "user-a", "profile-a");
        let second_account = identity("C:/b", "user-b", "profile-b");
        handoff.observe(Some(first_account.clone()), now);
        assert_eq!(
            play(&mut handoff, 1, "item-1", Some(&first_account), now),
            EndOutcome::Queued
        );
        assert_eq!(
            play(&mut handoff, 2, "item-2", Some(&first_account), now),
            EndOutcome::Queued
        );

        let first = handoff.take_record(now).expect("first");
        handoff.observe(Some(second_account), now);
        assert_eq!(
            handoff.recorded(first.request_id, "item-1", true, 1, None, now),
            ReplyOutcome::Accepted
        );

        let second = handoff.take_record(now).expect("second");
        assert_eq!(second.scope.user_id(), "user-a", "never the latest session");
        assert_eq!(second.scope.profile(), "profile-a");
        assert_eq!(second.outbox_path, outbox_path(Path::new("C:/a")));

        let pass = handoff.take_reconcile(now).expect("reconcile");
        assert_eq!(pass.scope.user_id(), "user-b");
        assert_eq!(pass.outbox_path, outbox_path(Path::new("C:/b")));
    }

    #[test]
    fn a_profile_rename_keeps_the_stable_id_and_moves_paths() {
        let now = Instant::now();
        let root = temp_dir("rename");
        let old = root.join("old-name");
        let id = load_or_create_profile_id(&old, || "profile-id-1".to_owned()).expect("id");
        let mut handoff = Handoff::new();
        let before = identity(&old.to_string_lossy(), "user-1", &id);
        handoff.observe(Some(before.clone()), now);
        assert_eq!(
            play(&mut handoff, 1, "item-1", Some(&before), now),
            EndOutcome::Queued
        );

        let new = root.join("new-name");
        std::fs::rename(&old, &new).expect("rename profile folder");
        assert_eq!(
            load_or_create_profile_id(&new, || "another-id".to_owned()).expect("carried id"),
            id,
            "the profile folder carries its id"
        );
        let after = identity(&new.to_string_lossy(), "user-1", &id);
        handoff.observe(Some(after), now);

        let job = handoff.take_record(now).expect("record");
        assert_eq!(job.outbox_path, outbox_path(&new));
        assert_eq!(job.scope.profile(), id);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn teardown_keeps_a_scoped_end_and_never_records_an_unscoped_one() {
        let now = Instant::now();
        let mut handoff = Handoff::new();
        let account = identity("C:/p", "user-1", "profile-1");
        handoff.observe(Some(account.clone()), now);
        assert_eq!(
            play(&mut handoff, 1, "item-1", Some(&account), now),
            EndOutcome::Queued
        );
        handoff.observe(None, now);
        let job = handoff
            .take_record(now)
            .expect("captured scope survives sign-out");
        assert_eq!(job.scope.user_id(), "user-1");
        assert_eq!(
            handoff.recorded(job.request_id, "item-1", true, 0, None, now),
            ReplyOutcome::Accepted
        );

        handoff.play_started(2, "item-2", None, None);
        assert_eq!(
            handoff.play_ended(2, Some(5), true, now),
            EndOutcome::Parked
        );
        assert!(handoff.take_record(now).is_none());
        assert_eq!(
            handoff.take_unrecordable_end().map(|end| end.item_id),
            Some("item-2".to_owned())
        );
    }

    #[test]
    fn a_failed_record_retries_with_backoff_and_then_parks() {
        let now = Instant::now();
        let mut handoff = Handoff::new();
        let account = identity("C:/p", "user-1", "profile-1");
        handoff.observe(Some(account.clone()), now);
        assert_eq!(
            play(&mut handoff, 1, "item-1", Some(&account), now),
            EndOutcome::Queued
        );
        assert_eq!(
            play(&mut handoff, 2, "item-2", Some(&account), now),
            EndOutcome::Queued
        );

        let mut at = now;
        let mut job = handoff.take_record(at).expect("first");
        for _ in 0..4 {
            assert_eq!(
                handoff.record_failed(job.request_id, Some("item-1"), "busy", at),
                ReplyOutcome::Accepted
            );
            assert!(handoff.take_record(at).is_none(), "backoff holds the order");
            at += Duration::from_secs(61);
            job = handoff
                .take_record(at)
                .expect("the retry is released later");
        }
        assert_eq!(
            handoff.record_failed(job.request_id, Some("item-1"), "busy", at),
            ReplyOutcome::Accepted
        );
        assert!(handoff.ends.iter().any(|end| matches!(
            &end.state,
            EndState::Parked {
                reason: ParkedReason::Failed(_)
            }
        )));
        // The parked end is not retried, and it does not block the next one.
        let next = handoff
            .take_record(at + Duration::from_secs(61))
            .expect("the next end proceeds");
        assert_eq!(next.item_id, "item-2");
    }

    #[test]
    fn other_profiles_and_corrupt_files_are_reported() {
        let now = Instant::now();
        let mut handoff = Handoff::new();
        handoff.observe(Some(identity("C:/p", "user-1", "profile-1")), now);
        let pass = handoff.take_reconcile(now).expect("reconcile");
        assert_eq!(
            handoff.reconciled(
                pass.request_id,
                0,
                2,
                1,
                Some("C:/p/played-offline/outbox.json.corrupt".to_owned()),
                now
            ),
            ReplyOutcome::Accepted
        );
        let seen = notices(&mut handoff);
        assert!(seen.contains(&HandoffNotice::OtherPending(2)));
        assert!(seen.contains(&HandoffNotice::Blocked(1)));
        assert!(seen.iter().any(
            |notice| matches!(notice, HandoffNotice::MovedAside(path) if path.ends_with("outbox.json.corrupt"))
        ));
        assert_eq!(
            handoff.reconciled(pass.request_id, 0, 0, 0, None, now),
            ReplyOutcome::Stale
        );
    }

    #[test]
    fn a_reconnect_retries_a_failed_end_but_not_an_unscoped_one() {
        let now = Instant::now();
        let mut handoff = Handoff::new();
        let account = identity("C:/p", "user-1", "profile-1");
        handoff.observe(Some(account.clone()), now);
        assert_eq!(
            play(&mut handoff, 1, "item-1", Some(&account), now),
            EndOutcome::Queued
        );
        let mut job = handoff.take_record(now).expect("record");
        for _ in 0..5 {
            handoff.record_failed(job.request_id, Some("item-1"), "busy", now);
            if let Some(next) = handoff.take_record(now + Duration::from_secs(61)) {
                job = next;
            }
        }
        handoff.play_started(2, "item-2", None, None);
        assert_eq!(handoff.play_ended(2, None, true, now), EndOutcome::Parked);

        handoff.observe(None, now);
        handoff.observe(Some(account), now);
        let retried = handoff.take_record(now).expect("same account retries");
        assert_eq!(retried.item_id, "item-1");
        assert!(handoff.ends.iter().any(|end| matches!(
            &end.state,
            EndState::Parked {
                reason: ParkedReason::Unscoped
            }
        )));
    }

    #[test]
    fn the_end_queue_is_bounded_and_refuses_instead_of_overwriting() {
        let now = Instant::now();
        let mut handoff = Handoff::new();
        let account = identity("C:/p", "user-1", "profile-1");
        handoff.observe(Some(account.clone()), now);
        for generation in 0..super::MAX_PENDING_ENDS as u64 {
            assert_eq!(
                play(&mut handoff, generation, "item", Some(&account), now),
                EndOutcome::Queued
            );
        }
        handoff.play_started(999, "overflow", Some(&account), None);
        assert_eq!(
            handoff.play_ended(999, None, true, now),
            EndOutcome::QueueFull
        );
        assert_eq!(handoff.ends.len(), super::MAX_PENDING_ENDS);
    }

    #[test]
    fn a_restart_reconciles_the_durable_outbox_and_ignores_old_replies() {
        let now = Instant::now();
        // A new process starts with no in-memory queue; the outbox file is the durable store.
        let mut restarted = Handoff::new();
        assert_eq!(
            restarted.recorded(7, "item-1", true, 0, None, now),
            ReplyOutcome::Stale,
            "a request id from an earlier process means nothing"
        );
        restarted.observe(Some(identity("C:/p", "user-1", "profile-1")), now);
        let pass = restarted.take_reconcile(now).expect("a restart reconciles");
        assert_eq!(pass.scope.user_id(), "user-1");
        assert_eq!(pass.outbox_path, outbox_path(Path::new("C:/p")));
    }

    #[test]
    fn a_recordable_end_replaces_a_dead_parked_end_when_full() {
        let now = Instant::now();
        let mut handoff = Handoff::new();
        for generation in 0..super::MAX_PENDING_ENDS as u64 {
            handoff.play_started(generation, "unscoped", None, None);
            assert_eq!(
                handoff.play_ended(generation, None, true, now),
                EndOutcome::Parked
            );
        }
        let account = identity("C:/p", "user-1", "profile-1");
        handoff.play_started(999, "scoped", Some(&account), None);
        assert_eq!(handoff.play_ended(999, None, true, now), EndOutcome::Queued);
        assert_eq!(handoff.ends.len(), super::MAX_PENDING_ENDS);
    }

    #[test]
    fn an_end_without_its_play_is_unmatched() {
        let mut handoff = Handoff::new();
        assert_eq!(
            handoff.play_ended(7, None, true, Instant::now()),
            EndOutcome::Unmatched
        );
    }

    #[test]
    fn a_ready_event_for_an_older_intent_is_refused() {
        let mut handoff = Handoff::new();
        handoff.play_requested(10, "previous");
        handoff.invalidate_play_request();
        assert!(!handoff.play_ready(10, "previous"));
        assert!(!handoff.play_failed(10, "previous"));
        handoff.play_requested(1, "a");
        handoff.play_requested(2, "b");
        assert!(!handoff.play_ready(1, "a"));
        assert!(handoff.play_failed(2, "b"));
        assert!(
            !handoff.play_ready(1, "a"),
            "the failed newest intent is still the last word"
        );
        assert!(!handoff.play_ready(2, "b"), "a failed press never starts");
        handoff.play_requested(3, "a");
        assert!(handoff.play_ready(3, "a"));
        assert!(
            !handoff.play_ready(3, "a"),
            "one press starts at most one play"
        );
    }

    #[test]
    fn a_parked_end_keeps_the_saved_owner_for_the_scope() {
        let now = Instant::now();
        let mut handoff = Handoff::new();
        handoff.play_started(1, "item-1", None, Some(("server-1", "user-1")));
        assert_eq!(
            handoff.play_ended(1, Some(5), true, now),
            EndOutcome::Parked
        );
        let end = handoff.take_unrecordable_end().expect("parked end");
        assert_eq!(end.item_id, "item-1");
        assert_eq!(end.server_id.as_deref(), Some("server-1"));
        assert_eq!(end.user_id.as_deref(), Some("user-1"));
        assert_eq!(end.position_ticks, Some(5));
        assert!(end.completed);
    }

    #[test]
    fn a_mismatched_acknowledgement_parks_the_end() {
        let now = Instant::now();
        let mut handoff = Handoff::new();
        let account = identity("C:/p", "user-1", "profile-1");
        handoff.observe(Some(account.clone()), now);
        assert_eq!(
            play(&mut handoff, 1, "item-1", Some(&account), now),
            EndOutcome::Queued
        );
        let job = handoff.take_record(now).expect("record");
        assert_eq!(
            handoff.recorded(job.request_id, "other-item", true, 1, None, now),
            ReplyOutcome::Mismatch
        );
        assert!(handoff.take_record(now).is_none());
        assert_eq!(
            handoff.take_unrecordable_end().map(|end| end.item_id),
            Some("item-1".to_owned())
        );
    }

    #[test]
    fn an_unusable_profile_id_is_refused_and_kept() {
        let dir = temp_dir("bad-id");
        std::fs::write(dir.join(super::PROFILE_ID_FILE), "bad/id").expect("write");
        assert!(matches!(
            load_or_create_profile_id(&dir, || "fresh-id".to_owned()),
            Err(ProfileIdError::Invalid)
        ));
        assert_eq!(
            std::fs::read_to_string(dir.join(super::PROFILE_ID_FILE)).expect("kept"),
            "bad/id"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn two_first_uses_agree_on_one_profile_id() {
        let dir = temp_dir("race-id");
        let first =
            load_or_create_profile_id(&dir, || "generated-first".to_owned()).expect("first");
        let second =
            load_or_create_profile_id(&dir, || "generated-second".to_owned()).expect("second");
        assert_eq!(first, "generated-first");
        assert_eq!(second, first);
        let _ = std::fs::remove_dir_all(dir);
    }
}
