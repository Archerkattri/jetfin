//! Durable outbox for watched/position edits made while the server is unreachable.
//!
//! One entry exists per `(server, user, profile, item)` scope. A newer edit for the
//! same key replaces the older desired value instead of adding a second entry, so a
//! retry can never apply the same item twice. Every read or mutation carries a
//! [`ReconcileTicket`]. Activating another scope, or reconnecting, invalidates the
//! older tickets: a late reply is reported as stale and changes nothing. The reply
//! for an older edit also never removes a newer edit recorded while it was in
//! flight.
//!
//! The in-memory model holds only the desired edit and transient attempt state.
//! [`PlayedOfflineOutbox::encode`] writes just the scope parts, item ID, desired
//! edit and sequence: no token, password, query, fragment or raw URL. The server
//! part is the escaped canonical origin and deployment prefix built by
//! [`OutboxScope::server_key`], not the address as the user typed it.
//! Attempt state is deliberately not persisted, because a request cannot survive a
//! restart; after loading, the next reconciliation reads server truth before it
//! mutates anything.
//!
//! One file can be written by more than one worker task or process (a Control-lane
//! record and a Report-lane reconcile, or two app instances on one profile). Sessions
//! therefore never save a private whole-file snapshot: [`PlayedOfflineOutbox::rebase`]
//! merges a session's changes into the file another writer left, and the store holds a
//! short sibling lock around load/merge/save. The lock is never held over a network
//! call.
//!
//! `position_ticks` is local-only in this outbox: it is persisted with the edit so a
//! later consumer can read it, but reconciliation changes only the watched flag.
//! Position reporting belongs to the playback-reporting path.

use std::collections::HashSet;

use kattri_guard::is_secret_like_value;
use serde::{Deserialize, Serialize};
use url::Url;

/// The only persisted format version this build reads or writes.
pub const FORMAT_VERSION: u32 = 1;
/// Prefix of a server key written by this build.
///
/// The pre-v2 form was `host[:port][/path]|server-id`: it dropped the scheme,
/// the effective port and the exact prefix, so one string could name several
/// origins. A key with this prefix is parsed strictly; anything else is legacy.
const SERVER_KEY_PREFIX: &str = "v2|";
const SERVER_KEY_SEPARATOR: char = '|';
/// Hard ceiling for one encoded outbox. A full entry is roughly 200 bytes.
pub const MAX_OUTBOX_BYTES: usize = 256 * 1024;
/// One entry per distinct scoped item. Coalescing keeps real outboxes far smaller.
pub const MAX_ENTRIES: usize = 1024;
/// Longest accepted server, user or profile part.
pub const MAX_SCOPE_PART_BYTES: usize = 256;
/// Longest accepted item ID.
pub const MAX_ITEM_ID_BYTES: usize = 128;

/// Typed refusal from the outbox model. It never carries the refused value.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OutboxError {
    NoActiveScope,
    EmptyScopePart,
    ScopePartTooLong,
    ControlCharacter,
    SecretLike,
    InvalidServerAddress,
    InvalidItemId,
    NegativePosition,
    Full,
    SequenceExhausted,
}

impl std::fmt::Display for OutboxError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let text = match self {
            Self::NoActiveScope => "no profile is active for the played outbox",
            Self::EmptyScopePart => "a played-outbox scope part is empty",
            Self::ScopePartTooLong => "a played-outbox scope part is too long",
            Self::ControlCharacter => "a played-outbox field contains a control character",
            Self::SecretLike => "a played-outbox field looks like a URL or credential",
            Self::InvalidServerAddress => {
                "the server address is not usable for a played-outbox scope"
            }
            Self::InvalidItemId => "the item ID is not usable in a played-outbox entry",
            Self::NegativePosition => "a played position cannot be negative",
            Self::Full => "the played outbox is full",
            Self::SequenceExhausted => "the played-outbox sequence is exhausted",
        };
        formatter.write_str(text)
    }
}

impl std::error::Error for OutboxError {}

/// Identity of one outbox partition. `server` is an opaque key built by
/// [`OutboxScope::server_key`], never the raw server URL.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct OutboxScope {
    server: String,
    user_id: String,
    profile: String,
}

impl OutboxScope {
    /// Build and validate one scope.
    ///
    /// `server` must be a current key as [`OutboxScope::server_key`] writes it.
    /// A pre-v2 or malformed key is refused here: accepting it would let a
    /// caller store entries that [`PlayedOfflineOutbox::decode`] quarantines on
    /// the next load, taking every pending edit out of the live queue.
    pub fn new(
        server: impl Into<String>,
        user_id: impl Into<String>,
        profile: impl Into<String>,
    ) -> Result<Self, OutboxError> {
        let server = scope_part(server.into())?;
        let user_id = scope_part(user_id.into())?;
        let profile = scope_part(profile.into())?;
        if classify_server_key(&server) != ServerKeyKind::Current {
            return Err(OutboxError::InvalidServerAddress);
        }
        Ok(Self {
            server,
            user_id,
            profile,
        })
    }

    /// Opaque server key from the configured address and the server's own ID.
    ///
    /// The key keeps the exact canonical origin (scheme, host and effective port,
    /// including a default port that was omitted) and the exact deployment path,
    /// escaped field by field: `v2|<scheme>|<host>|<port>|<path>|<server-id>`.
    /// Host case is normalized by the URL parser and the path is kept as parsed:
    /// a trailing or doubled slash is a different deployment prefix, not the
    /// same one.
    ///
    /// The server ID, when the server reports one, separates a reinstalled server
    /// at the same address. A missing or empty ID cannot separate two installs on
    /// one exact origin; callers that need that must supply an ID.
    ///
    /// No userinfo, query, fragment or raw URL text is stored. The canonical
    /// origin parts are, because the outbox has to tell deployments apart after a
    /// restart without a network connection.
    pub fn server_key(base_url: &str, server_id: Option<&str>) -> Result<String, OutboxError> {
        let url = Url::parse(base_url).map_err(|_| OutboxError::InvalidServerAddress)?;
        if !matches!(url.scheme(), "http" | "https")
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
        {
            return Err(OutboxError::InvalidServerAddress);
        }
        let Some(host) = url.host_str() else {
            return Err(OutboxError::EmptyScopePart);
        };
        let host = host.to_ascii_lowercase();
        // An omitted port and a written default are the same origin; the scheme is
        // kept so the same port on another scheme stays a different origin.
        let port = url
            .port_or_known_default()
            .ok_or(OutboxError::InvalidServerAddress)?
            .to_string();
        let mut key = String::from(SERVER_KEY_PREFIX);
        for field in [url.scheme(), host.as_str(), port.as_str(), url.path()] {
            key.push_str(&escape_key_part(field));
            key.push(SERVER_KEY_SEPARATOR);
        }
        if let Some(id) = server_id.filter(|id| !id.is_empty()) {
            key.push_str(&escape_key_part(id));
        }
        scope_part(key)
    }

    /// Whether this persisted scope names the same deployment as `base_url` and
    /// `server_id`.
    ///
    /// The exact origin (scheme, host, effective port and deployment path) must
    /// match. A server ID is compared only when both sides have a non-empty one,
    /// because an identity that has not been fetched yet cannot disprove the
    /// origin it was recorded under.
    pub fn matches_server(&self, base_url: &str, server_id: Option<&str>) -> bool {
        let Ok(current) = Self::server_key(base_url, server_id) else {
            return false;
        };
        let (Some((self_origin, self_id)), Some((current_origin, current_id))) =
            (split_server_key(&self.server), split_server_key(&current))
        else {
            return false;
        };
        self_origin == current_origin
            && match (self_id.is_empty(), current_id.is_empty()) {
                (false, false) => self_id == current_id,
                _ => true,
            }
    }

    pub fn server(&self) -> &str {
        &self.server
    }

    pub fn user_id(&self) -> &str {
        &self.user_id
    }

    pub fn profile(&self) -> &str {
        &self.profile
    }
}

/// The local intent for one item: watched state plus the last observed position.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PlayedEdit {
    pub played: bool,
    pub position_ticks: Option<i64>,
}

impl PlayedEdit {
    /// Reject a negative position. Jellyfin ticks are a non-negative count.
    pub fn new(played: bool, position_ticks: Option<i64>) -> Result<Self, OutboxError> {
        if position_ticks.is_some_and(|ticks| ticks < 0) {
            return Err(OutboxError::NegativePosition);
        }
        Ok(Self {
            played,
            position_ticks,
        })
    }
}

/// An edit the server has confirmed, handed back so the caller can update its view.
/// `position_ticks` is the locally persisted observation, not a value the server
/// confirmed: this outbox only reconciles the watched flag.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CommittedEdit {
    pub item_id: String,
    pub played: bool,
    pub position_ticks: Option<i64>,
}

/// What a recorded edit did.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RecordOutcome {
    /// A new entry was created or the desired value changed.
    Recorded { pending: usize },
    /// The same desired value was already recorded; no new attempt is needed.
    Unchanged { pending: usize },
}

/// A ticket for one in-flight read or mutation. It is valid only while the
/// activation generation that issued it is current.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ReconcileTicket {
    id: u64,
    generation: u64,
}

/// The next server interaction the caller must perform.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ReconcileAction {
    /// Read the server's watched state before deciding to mutate.
    Read {
        ticket: ReconcileTicket,
        item_id: String,
    },
    /// Apply the desired watched state.
    Send {
        ticket: ReconcileTicket,
        item_id: String,
        played: bool,
    },
}

/// Result of a completed server read.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ReadReply {
    /// Server already has the desired value; the entry is gone.
    AlreadySatisfied(CommittedEdit),
    /// Server differs; the next [`PlayedOfflineOutbox::begin`] returns a send.
    NeedsSend,
    /// The ticket belongs to an abandoned attempt or scope.
    Stale,
}

/// Result of a completed mutation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SendReply {
    /// The desired edit was the newest one and the server confirmed it.
    Committed(CommittedEdit),
    /// A newer edit was recorded while this one was in flight. It stays pending.
    Superseded { pending: usize },
    /// The server confirmed something other than the requested value. The entry
    /// stays and is re-read before another mutation.
    Mismatch { server_played: bool },
    /// The ticket belongs to an abandoned attempt or scope.
    Stale,
}

/// Result of a failed mutation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FailReply {
    /// The entry stays for a later connection. It is skipped for this pass.
    Retry { retryable: bool, pending: usize },
    /// A newer edit replaced the failed one while it was in flight.
    Superseded { pending: usize },
    /// The ticket belongs to an abandoned attempt or scope.
    Stale,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum InFlightKind {
    Read,
    Send { sequence: u64 },
}

#[derive(Clone, Debug)]
struct InFlight {
    ticket: ReconcileTicket,
    scope: OutboxScope,
    item_id: String,
    kind: InFlightKind,
}

#[derive(Clone, Debug)]
struct Entry {
    scope: OutboxScope,
    item_id: String,
    edit: PlayedEdit,
    sequence: u64,
    /// Server truth observed for this entry during the current activation.
    checked: Option<bool>,
    /// Skip for the rest of this activation after an unknown read or failed send.
    blocked: bool,
}

/// The in-memory outbox. See the module documentation for the durable contract.
#[derive(Clone, Debug)]
pub struct PlayedOfflineOutbox {
    entries: Vec<Entry>,
    next_sequence: u64,
    next_ticket: u64,
    generation: u64,
    active: Option<OutboxScope>,
    in_flight: Option<InFlight>,
}

impl Default for PlayedOfflineOutbox {
    fn default() -> Self {
        Self::new()
    }
}

impl PlayedOfflineOutbox {
    pub fn new() -> Self {
        Self {
            entries: Vec::new(),
            next_sequence: 1,
            next_ticket: 1,
            generation: 0,
            active: None,
            in_flight: None,
        }
    }

    /// Make `scope` the active partition and start a new activation.
    ///
    /// Any attempt from the previous activation becomes stale, including one for
    /// the same scope after a reconnect. Transient read state is discarded, so
    /// the next pass reads server truth again.
    pub fn activate(&mut self, scope: OutboxScope) {
        self.generation = self.generation.saturating_add(1);
        self.active = Some(scope);
        self.in_flight = None;
        for entry in &mut self.entries {
            entry.checked = None;
            entry.blocked = false;
        }
    }

    pub fn active_scope(&self) -> Option<&OutboxScope> {
        self.active.as_ref()
    }

    /// Record one edit for the active scope, replacing an older desired value.
    pub fn record(
        &mut self,
        item_id: &str,
        edit: PlayedEdit,
    ) -> Result<RecordOutcome, OutboxError> {
        let scope = self.active.clone().ok_or(OutboxError::NoActiveScope)?;
        validate_item_id(item_id)?;
        if edit.position_ticks.is_some_and(|ticks| ticks < 0) {
            return Err(OutboxError::NegativePosition);
        }
        if let Some(index) = self
            .entries
            .iter()
            .position(|entry| entry.scope == scope && entry.item_id == item_id)
        {
            self.entries[index].blocked = false;
            if self.entries[index].edit == edit {
                return Ok(RecordOutcome::Unchanged {
                    pending: self.pending(),
                });
            }
            let sequence = self.take_sequence()?;
            self.entries[index].edit = edit;
            self.entries[index].sequence = sequence;
            // The observed truth belongs to the previous desired value.
            self.entries[index].checked = None;
            return Ok(RecordOutcome::Recorded {
                pending: self.pending(),
            });
        }
        if self.entries.len() >= MAX_ENTRIES {
            return Err(OutboxError::Full);
        }
        let sequence = self.take_sequence()?;
        self.entries.push(Entry {
            scope,
            item_id: item_id.to_owned(),
            edit,
            sequence,
            checked: None,
            blocked: false,
        });
        Ok(RecordOutcome::Recorded {
            pending: self.pending(),
        })
    }

    /// The next action for the active scope, or `None` when nothing is ready.
    pub fn begin(&mut self) -> Option<ReconcileAction> {
        if self.in_flight.is_some() {
            return None;
        }
        let scope = self.active.clone()?;
        // Sequence order is retry order. An entry updated in place keeps its new
        // sequence, so the oldest pending edit is always attempted first.
        let index = self
            .entries
            .iter()
            .enumerate()
            .filter(|(_, entry)| entry.scope == scope && !entry.blocked)
            .min_by_key(|(_, entry)| entry.sequence)
            .map(|(index, _)| index)?;
        if self.entries[index].checked == Some(self.entries[index].edit.played) {
            // A newer edit already proved the server has this value. Re-read
            // instead of dropping it silently, so the caller still gets the
            // committed edit (including its position).
            self.entries[index].checked = None;
        }
        let item_id = self.entries[index].item_id.clone();
        let played = self.entries[index].edit.played;
        let sequence = self.entries[index].sequence;
        let checked = self.entries[index].checked;
        let entry_scope = self.entries[index].scope.clone();
        let ticket = self.new_ticket();
        match checked {
            None => {
                self.in_flight = Some(InFlight {
                    ticket,
                    scope: entry_scope,
                    item_id: item_id.clone(),
                    kind: InFlightKind::Read,
                });
                Some(ReconcileAction::Read { ticket, item_id })
            }
            Some(_) => {
                self.in_flight = Some(InFlight {
                    ticket,
                    scope: entry_scope,
                    item_id: item_id.clone(),
                    kind: InFlightKind::Send { sequence },
                });
                Some(ReconcileAction::Send {
                    ticket,
                    item_id,
                    played,
                })
            }
        }
    }

    /// Apply the server's watched state for a read ticket.
    pub fn complete_read(&mut self, ticket: ReconcileTicket, server_played: bool) -> ReadReply {
        let Some(in_flight) = self.verified(ticket, true) else {
            return ReadReply::Stale;
        };
        self.in_flight = None;
        let Some(index) = self.find(&in_flight.scope, &in_flight.item_id) else {
            return ReadReply::Stale;
        };
        if self.entries[index].edit.played == server_played {
            let entry = self.entries.remove(index);
            ReadReply::AlreadySatisfied(committed(entry))
        } else {
            self.entries[index].checked = Some(server_played);
            ReadReply::NeedsSend
        }
    }

    /// The read carried no usable watched flag. Skip the entry for this pass.
    pub fn defer_read(&mut self, ticket: ReconcileTicket) -> bool {
        let Some(in_flight) = self.verified(ticket, true) else {
            return false;
        };
        self.in_flight = None;
        if let Some(index) = self.find(&in_flight.scope, &in_flight.item_id) {
            self.entries[index].blocked = true;
        }
        true
    }

    /// Apply a successful mutation reply.
    pub fn complete_send(&mut self, ticket: ReconcileTicket, server_played: bool) -> SendReply {
        let Some(in_flight) = self.verified(ticket, false) else {
            return SendReply::Stale;
        };
        let InFlightKind::Send { sequence } = in_flight.kind else {
            return SendReply::Stale;
        };
        self.in_flight = None;
        let Some(index) = self.find(&in_flight.scope, &in_flight.item_id) else {
            return SendReply::Stale;
        };
        if self.entries[index].sequence == sequence {
            if self.entries[index].edit.played == server_played {
                let entry = self.entries.remove(index);
                return SendReply::Committed(committed(entry));
            }
            // The server answered something other than the requested value.
            // Re-read before deciding, instead of sending the same edit again.
            self.entries[index].checked = None;
            return SendReply::Mismatch { server_played };
        }
        // Our send changed server state, so any earlier read is no longer truth.
        self.entries[index].checked = None;
        SendReply::Superseded {
            pending: self.pending(),
        }
    }

    /// Record a failed mutation. The desired edit stays for a later connection.
    pub fn fail_send(&mut self, ticket: ReconcileTicket, retryable: bool) -> FailReply {
        let Some(in_flight) = self.verified(ticket, false) else {
            return FailReply::Stale;
        };
        let InFlightKind::Send { sequence } = in_flight.kind else {
            return FailReply::Stale;
        };
        self.in_flight = None;
        let Some(index) = self.find(&in_flight.scope, &in_flight.item_id) else {
            return FailReply::Stale;
        };
        if self.entries[index].sequence != sequence {
            self.entries[index].checked = None;
            return FailReply::Superseded {
                pending: self.pending(),
            };
        }
        self.entries[index].checked = None;
        self.entries[index].blocked = true;
        FailReply::Retry {
            retryable,
            pending: self.pending(),
        }
    }

    /// The mutation reply carried no usable watched flag. Keep the edit,
    /// skip it for this pass and re-read server truth on the next activation.
    pub fn defer_send(&mut self, ticket: ReconcileTicket) -> bool {
        let Some(in_flight) = self.verified(ticket, false) else {
            return false;
        };
        self.in_flight = None;
        if let Some(index) = self.find(&in_flight.scope, &in_flight.item_id) {
            self.entries[index].checked = None;
            self.entries[index].blocked = true;
        }
        true
    }

    /// Pending entries for the active scope.
    pub fn pending(&self) -> usize {
        let Some(scope) = self.active.as_ref() else {
            return 0;
        };
        self.entries
            .iter()
            .filter(|entry| &entry.scope == scope)
            .count()
    }

    /// Entries skipped for the rest of this activation.
    pub fn blocked(&self) -> usize {
        let Some(scope) = self.active.as_ref() else {
            return 0;
        };
        self.entries
            .iter()
            .filter(|entry| &entry.scope == scope && entry.blocked)
            .count()
    }

    /// Pending entries in one partition, including an inactive profile.
    pub fn pending_in(&self, scope: &OutboxScope) -> usize {
        self.entries
            .iter()
            .filter(|entry| &entry.scope == scope)
            .count()
    }

    /// Pending entries outside the active partition.
    pub fn other_pending(&self) -> usize {
        match self.active.as_ref() {
            Some(scope) => self
                .entries
                .iter()
                .filter(|entry| &entry.scope != scope)
                .count(),
            None => self.entries.len(),
        }
    }

    /// Every partition with at least one entry, for diagnostics and tests.
    pub fn scopes(&self) -> Vec<OutboxScope> {
        let mut scopes: Vec<OutboxScope> = self
            .entries
            .iter()
            .map(|entry| entry.scope.clone())
            .collect::<HashSet<_>>()
            .into_iter()
            .collect();
        scopes.sort();
        scopes
    }

    /// Take the durable state of a merged snapshot, keeping this session's
    /// activation and in-flight ticket.
    pub fn absorb(&mut self, merged: Self) {
        self.entries = merged.entries;
        self.next_sequence = merged.next_sequence;
    }

    /// Rebase one session onto the file another session wrote.
    ///
    /// `base` is the last committed snapshot, `local` the session's working
    /// model and `disk` the current file. A local removal only removes the
    /// exact entry it acknowledged; a newer on-disk edit for the same key
    /// wins. A local creation or update is replayed with a sequence allocated
    /// from the on-disk counter, so two writers never persist the same
    /// sequence. Untouched keys are taken from disk.
    pub fn rebase(base: &Self, local: &Self, mut disk: Self) -> Result<Self, OutboxError> {
        // Acknowledgements: remove only what this session actually saw and
        // completed. A newer edit recorded meanwhile stays.
        for previous in &base.entries {
            if local.find(&previous.scope, &previous.item_id).is_some() {
                continue;
            }
            let unchanged = disk
                .find(&previous.scope, &previous.item_id)
                .is_some_and(|index| {
                    disk.entries[index].sequence == previous.sequence
                        && disk.entries[index].edit == previous.edit
                });
            if unchanged {
                disk.entries.retain(|entry| {
                    entry.scope != previous.scope || entry.item_id != previous.item_id
                });
            }
        }

        // New or changed local intents, renumbered under the on-disk counter.
        disk.next_sequence = disk
            .next_sequence
            .max(base.next_sequence)
            .max(local.next_sequence);
        for wanted in &local.entries {
            let unchanged = base
                .find(&wanted.scope, &wanted.item_id)
                .is_some_and(|index| {
                    base.entries[index].sequence == wanted.sequence
                        && base.entries[index].edit == wanted.edit
                });
            if unchanged {
                // Keep the disk value but carry this session's transient state
                // when it still describes the same desired edit.
                if let Some(index) = disk.find(&wanted.scope, &wanted.item_id)
                    && disk.entries[index].edit == wanted.edit
                {
                    disk.entries[index].checked = wanted.checked;
                    disk.entries[index].blocked = wanted.blocked;
                }
                continue;
            }
            let existing = disk.find(&wanted.scope, &wanted.item_id);
            if existing.is_none() && disk.entries.len() >= MAX_ENTRIES {
                return Err(OutboxError::Full);
            }
            let sequence = disk.take_sequence()?;
            let entry = Entry {
                scope: wanted.scope.clone(),
                item_id: wanted.item_id.clone(),
                edit: wanted.edit,
                sequence,
                checked: wanted.checked,
                blocked: wanted.blocked,
            };
            match existing {
                Some(index) => disk.entries[index] = entry,
                None => disk.entries.push(entry),
            }
        }
        disk.entries.sort_by_key(|entry| entry.sequence);
        Ok(disk)
    }

    /// Encode the durable part of the outbox.
    pub fn encode(&self) -> Result<Vec<u8>, OutboxCodecError> {
        let mut entries: Vec<PersistedEntry> = self
            .entries
            .iter()
            .map(|entry| PersistedEntry {
                server: entry.scope.server().to_owned(),
                user_id: entry.scope.user_id().to_owned(),
                profile: entry.scope.profile().to_owned(),
                item_id: entry.item_id.clone(),
                played: entry.edit.played,
                position_ticks: entry.edit.position_ticks,
                sequence: entry.sequence,
            })
            .collect();
        // Sequence order is the retry order and is unique per entry, so the
        // encoded bytes are deterministic and a restart keeps FIFO fairness.
        entries.sort_by_key(|entry| entry.sequence);
        let persisted = PersistedOutbox {
            version: FORMAT_VERSION,
            next_sequence: self.next_sequence,
            entries,
        };
        let bytes = serde_json::to_vec(&persisted).map_err(|_| OutboxCodecError::Malformed)?;
        if bytes.len() > MAX_OUTBOX_BYTES {
            return Err(OutboxCodecError::TooLarge);
        }
        Ok(bytes)
    }

    /// Decode a durable outbox. In-flight attempts do not survive a restart.
    pub fn decode(bytes: &[u8]) -> Result<Self, OutboxCodecError> {
        if bytes.len() > MAX_OUTBOX_BYTES {
            return Err(OutboxCodecError::TooLarge);
        }
        let persisted: PersistedOutbox =
            serde_json::from_slice(bytes).map_err(|_| OutboxCodecError::Malformed)?;
        if persisted.version != FORMAT_VERSION {
            return Err(OutboxCodecError::UnsupportedVersion(u64::from(
                persisted.version,
            )));
        }
        if persisted.entries.len() > MAX_ENTRIES {
            return Err(OutboxCodecError::Invalid("too many entries"));
        }
        if persisted.next_sequence == 0 {
            return Err(OutboxCodecError::Invalid("zero next sequence"));
        }
        let mut outbox = Self::new();
        outbox.next_sequence = persisted.next_sequence;
        let mut keys = HashSet::new();
        let mut sequences = HashSet::new();
        let mut max_sequence = 0;
        for entry in persisted.entries {
            match classify_server_key(&entry.server) {
                ServerKeyKind::Current => {}
                // The old key cannot name one origin, so refuse the record rather
                // than attach its edits to a guessed server. The store keeps the
                // bytes in a `.corrupt` sibling.
                ServerKeyKind::Legacy => {
                    return Err(OutboxCodecError::AmbiguousLegacyServerKey);
                }
                ServerKeyKind::Malformed => {
                    return Err(OutboxCodecError::Invalid("server key"));
                }
            }
            let scope = OutboxScope::new(entry.server, entry.user_id, entry.profile)
                .map_err(|_| OutboxCodecError::Invalid("scope"))?;
            validate_item_id(&entry.item_id).map_err(|_| OutboxCodecError::Invalid("item ID"))?;
            let edit = PlayedEdit::new(entry.played, entry.position_ticks)
                .map_err(|_| OutboxCodecError::Invalid("edit"))?;
            if !keys.insert((scope.clone(), entry.item_id.clone())) {
                return Err(OutboxCodecError::Invalid("duplicate entry"));
            }
            if entry.sequence == 0 || !sequences.insert(entry.sequence) {
                return Err(OutboxCodecError::Invalid("sequence"));
            }
            max_sequence = max_sequence.max(entry.sequence);
            outbox.entries.push(Entry {
                scope,
                item_id: entry.item_id,
                edit,
                sequence: entry.sequence,
                checked: None,
                blocked: false,
            });
        }
        if max_sequence >= outbox.next_sequence {
            return Err(OutboxCodecError::Invalid("sequence past the next value"));
        }
        outbox.entries.sort_by_key(|entry| entry.sequence);
        Ok(outbox)
    }

    fn take_sequence(&mut self) -> Result<u64, OutboxError> {
        let sequence = self.next_sequence;
        self.next_sequence = sequence
            .checked_add(1)
            .ok_or(OutboxError::SequenceExhausted)?;
        Ok(sequence)
    }

    fn new_ticket(&mut self) -> ReconcileTicket {
        let ticket = ReconcileTicket {
            id: self.next_ticket,
            generation: self.generation,
        };
        self.next_ticket = self.next_ticket.saturating_add(1);
        ticket
    }

    fn verified(&self, ticket: ReconcileTicket, read: bool) -> Option<InFlight> {
        let in_flight = self.in_flight.as_ref()?;
        if in_flight.ticket != ticket || ticket.generation != self.generation {
            return None;
        }
        match (read, in_flight.kind) {
            (true, InFlightKind::Read) | (false, InFlightKind::Send { .. }) => {
                Some(in_flight.clone())
            }
            _ => None,
        }
    }

    fn find(&self, scope: &OutboxScope, item_id: &str) -> Option<usize> {
        self.entries
            .iter()
            .position(|entry| &entry.scope == scope && entry.item_id == item_id)
    }
}

fn committed(entry: Entry) -> CommittedEdit {
    CommittedEdit {
        item_id: entry.item_id,
        played: entry.edit.played,
        position_ticks: entry.edit.position_ticks,
    }
}

/// Escape the scope separator inside one part so concatenation stays unambiguous.
fn escape_key_part(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for character in value.chars() {
        match character {
            '%' => escaped.push_str("%25"),
            '|' => escaped.push_str("%7C"),
            other => escaped.push(other),
        }
    }
    escaped
}

/// How one persisted server field relates to the current key format.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ServerKeyKind {
    /// `v2|scheme|host|port|path|server-id`, written by this build.
    Current,
    /// The pre-v2 form. It lost the scheme, the effective port and the exact
    /// prefix, so it cannot be mapped back to one origin.
    Legacy,
    /// Claims the current prefix but is not a valid current key.
    Malformed,
}

fn classify_server_key(value: &str) -> ServerKeyKind {
    let Some(rest) = value.strip_prefix(SERVER_KEY_PREFIX) else {
        return ServerKeyKind::Legacy;
    };
    if parse_current_server_key(rest) {
        ServerKeyKind::Current
    } else {
        ServerKeyKind::Malformed
    }
}

/// Strict shape check: five canonical escaped fields and nothing else.
fn parse_current_server_key(rest: &str) -> bool {
    let mut fields = rest.split(SERVER_KEY_SEPARATOR);
    let (Some(scheme), Some(host), Some(port), Some(path), Some(server_id), None) = (
        fields.next(),
        fields.next(),
        fields.next(),
        fields.next(),
        fields.next(),
        fields.next(),
    ) else {
        return false;
    };
    matches!(scheme, "http" | "https")
        && !host.is_empty()
        && port.parse::<u16>().is_ok()
        && path.starts_with('/')
        && [scheme, host, port, path, server_id]
            .into_iter()
            .all(canonical_key_field)
}

/// Split a current key into `(origin, server-id)`. The origin is
/// `scheme|host|port|path`; the ID is the last field and may be empty.
fn split_server_key(key: &str) -> Option<(&str, &str)> {
    let rest = key.strip_prefix(SERVER_KEY_PREFIX)?;
    let (origin, server_id) = rest.rsplit_once(SERVER_KEY_SEPARATOR)?;
    (origin.split(SERVER_KEY_SEPARATOR).count() == 4).then_some((origin, server_id))
}

/// A field is canonical when unescaping and escaping it again is byte-identical.
/// Only `%25` and `%7C` are valid escapes, so a tampered or hand-written field is
/// refused instead of being silently reinterpreted.
fn canonical_key_field(field: &str) -> bool {
    unescape_key_part(field).is_some_and(|value| escape_key_part(&value) == field)
}

fn unescape_key_part(value: &str) -> Option<String> {
    let mut unescaped = String::with_capacity(value.len());
    let mut characters = value.chars();
    while let Some(character) = characters.next() {
        if character != '%' {
            unescaped.push(character);
            continue;
        }
        let decoded = match (characters.next()?, characters.next()?) {
            ('2', '5') => '%',
            ('7', 'C') => '|',
            _ => return None,
        };
        unescaped.push(decoded);
    }
    Some(unescaped)
}

fn scope_part(value: String) -> Result<String, OutboxError> {
    if value.is_empty() {
        return Err(OutboxError::EmptyScopePart);
    }
    if value.len() > MAX_SCOPE_PART_BYTES {
        return Err(OutboxError::ScopePartTooLong);
    }
    if value.chars().any(char::is_control) {
        return Err(OutboxError::ControlCharacter);
    }
    if value == "." || value == ".." || value.contains("://") || is_secret_like_value(&value) {
        return Err(OutboxError::SecretLike);
    }
    Ok(value)
}

fn validate_item_id(value: &str) -> Result<(), OutboxError> {
    if value.is_empty()
        || value.len() > MAX_ITEM_ID_BYTES
        || value.chars().any(char::is_control)
        || value == "."
        || value == ".."
        || is_secret_like_value(value)
    {
        return Err(OutboxError::InvalidItemId);
    }
    Ok(())
}

/// Errors from encoding or decoding the durable record.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OutboxCodecError {
    Malformed,
    UnsupportedVersion(u64),
    TooLarge,
    Invalid(&'static str),
    /// A persisted server key predates the exact-origin format. The old key
    /// cannot name one origin, so the record is refused instead of guessed.
    AmbiguousLegacyServerKey,
}

impl std::fmt::Display for OutboxCodecError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Malformed => formatter.write_str("played outbox is not a valid record"),
            Self::UnsupportedVersion(version) => {
                write!(
                    formatter,
                    "played outbox version {version} is not supported"
                )
            }
            Self::TooLarge => write!(
                formatter,
                "played outbox is larger than {MAX_OUTBOX_BYTES} bytes"
            ),
            Self::Invalid(reason) => write!(formatter, "played outbox is inconsistent: {reason}"),
            Self::AmbiguousLegacyServerKey => formatter.write_str(
                "played outbox holds a legacy server key that cannot be mapped to one origin",
            ),
        }
    }
}

impl std::error::Error for OutboxCodecError {}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PersistedOutbox {
    version: u32,
    next_sequence: u64,
    entries: Vec<PersistedEntry>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PersistedEntry {
    server: String,
    user_id: String,
    profile: String,
    item_id: String,
    played: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    position_ticks: Option<i64>,
    sequence: u64,
}

#[cfg(test)]
mod tests {
    use super::{
        FailReply, OutboxCodecError, OutboxError, OutboxScope, PlayedEdit, PlayedOfflineOutbox,
        ReadReply, RecordOutcome, SendReply,
    };

    fn scope(profile: &str) -> OutboxScope {
        OutboxScope::new(
            OutboxScope::server_key("https://server.example/jellyfin", Some("srv-1"))
                .expect("server key"),
            "user-1",
            profile,
        )
        .expect("scope")
    }

    fn edit(played: bool) -> PlayedEdit {
        PlayedEdit::new(played, Some(120)).expect("edit")
    }

    fn read_ticket(outbox: &mut PlayedOfflineOutbox) -> super::ReconcileTicket {
        let Some(super::ReconcileAction::Read { ticket, .. }) = outbox.begin() else {
            panic!("expected a read");
        };
        ticket
    }

    fn send_ticket(outbox: &mut PlayedOfflineOutbox) -> super::ReconcileTicket {
        let Some(super::ReconcileAction::Send { ticket, .. }) = outbox.begin() else {
            panic!("expected a send");
        };
        ticket
    }

    #[test]
    fn server_key_keeps_the_exact_origin_and_deployment_prefix() {
        let key = OutboxScope::server_key("https://EXAMPLE.invalid:8443/jellyfin/", Some("srv-1"))
            .expect("key");
        assert_eq!(key, "v2|https|example.invalid|8443|/jellyfin/|srv-1");
        assert!(!key.contains("://"));
        assert_ne!(
            key,
            OutboxScope::server_key("https://example.invalid:8443/other", Some("srv-1"))
                .expect("key")
        );
        assert_ne!(
            key,
            OutboxScope::server_key("https://example.invalid:8443/jellyfin", Some("srv-1"))
                .expect("key"),
            "a trailing slash is a different deployment prefix"
        );
        assert_ne!(
            key,
            OutboxScope::server_key("https://example.invalid:8443/jellyfin/", Some("srv-2"))
                .expect("key")
        );
    }

    #[test]
    fn server_key_distinguishes_scheme_and_makes_the_default_port_explicit() {
        let http = OutboxScope::server_key("http://media.invalid", Some("srv-1")).expect("key");
        let https = OutboxScope::server_key("https://media.invalid", Some("srv-1")).expect("key");
        assert_ne!(http, https);
        assert_eq!(
            http,
            OutboxScope::server_key("http://media.invalid:80", Some("srv-1")).expect("key")
        );
        assert_eq!(
            https,
            OutboxScope::server_key("https://media.invalid:443", Some("srv-1")).expect("key")
        );
        assert_ne!(
            OutboxScope::server_key("http://media.invalid:8443", Some("srv-1")).expect("key"),
            OutboxScope::server_key("https://media.invalid:8443", Some("srv-1")).expect("key")
        );
        assert_eq!(
            OutboxScope::server_key("http://127.0.0.1:8096", None).expect("key"),
            "v2|http|127.0.0.1|8096|/|"
        );
    }

    #[test]
    fn server_key_never_collapses_a_missing_id_into_another_origin() {
        // Missing and empty IDs are one partition on one origin: the documented
        // residual ambiguity, because only a reported ID can separate installs.
        assert_eq!(
            OutboxScope::server_key("https://media.invalid", None).expect("key"),
            OutboxScope::server_key("https://media.invalid", Some("")).expect("key")
        );
        assert_ne!(
            OutboxScope::server_key("https://one.invalid", Some("same-id")).expect("key"),
            OutboxScope::server_key("https://two.invalid", Some("same-id")).expect("key")
        );
        assert_ne!(
            OutboxScope::server_key("http://media.invalid", None).expect("key"),
            OutboxScope::server_key("https://media.invalid", None).expect("key")
        );
    }

    #[test]
    fn server_key_refuses_credentials_query_and_separator_tricks() {
        assert_eq!(
            OutboxScope::server_key("https://user:pass@example.invalid", None),
            Err(OutboxError::InvalidServerAddress)
        );
        assert_eq!(
            OutboxScope::server_key("https://example.invalid?token=abc", None),
            Err(OutboxError::InvalidServerAddress)
        );
        assert_ne!(
            OutboxScope::server_key("http://host/a|b", Some("c")).expect("key"),
            OutboxScope::server_key("http://host/a", Some("b|c")).expect("key")
        );
        // Escapes are applied once: a literal percent sequence is not the
        // character it names.
        assert_ne!(
            OutboxScope::server_key("http://host/%7C", Some("|")).expect("key"),
            OutboxScope::server_key("http://host/|", Some("%7C")).expect("key")
        );
        assert_ne!(
            OutboxScope::server_key("http://host/a//b", Some("srv-1")).expect("key"),
            OutboxScope::server_key("http://host/a/b", Some("srv-1")).expect("key")
        );
    }

    fn record_with_server(server: &str) -> Vec<u8> {
        format!(
            "{{\"version\":1,\"next_sequence\":2,\"entries\":[{{\"server\":{server:?},\"user_id\":\"user-1\",\"profile\":\"default\",\"item_id\":\"item-1\",\"played\":true,\"sequence\":1}}]}}"
        )
        .into_bytes()
    }

    #[test]
    fn legacy_server_keys_are_refused_instead_of_guessed() {
        for server in [
            "media.invalid|srv-1",
            "media.invalid:8096/jellyfin|srv-1",
            "server.example/jellyfin|srv-1",
        ] {
            assert_eq!(
                PlayedOfflineOutbox::decode(&record_with_server(server))
                    .expect_err("legacy key is refused"),
                OutboxCodecError::AmbiguousLegacyServerKey,
                "{server}"
            );
        }
    }

    #[test]
    fn a_malformed_v2_key_is_not_reinterpreted_as_legacy() {
        for server in [
            "v2|https|media.invalid",
            "v2|ftp|media.invalid|21|/|srv-1",
            "v2|https|media.invalid|not-a-port|/|srv-1",
            "v2|https|media.invalid|443|no-leading-slash|srv-1",
            "v2|https|media.invalid|443|/|srv-1|extra",
            "v2|https|media.invalid|443|/%7c|srv-1",
        ] {
            assert_eq!(
                PlayedOfflineOutbox::decode(&record_with_server(server))
                    .expect_err("malformed current key is refused"),
                OutboxCodecError::Invalid("server key"),
                "{server}"
            );
        }
    }

    #[test]
    fn scope_parts_reject_empty_oversized_control_and_secret_like_text() {
        assert_eq!(
            OutboxScope::new("", "u", "p"),
            Err(OutboxError::EmptyScopePart)
        );
        assert_eq!(
            OutboxScope::new("s", "u", "x".repeat(257)),
            Err(OutboxError::ScopePartTooLong)
        );
        assert_eq!(
            OutboxScope::new("s", "u\n", "p"),
            Err(OutboxError::ControlCharacter)
        );
        for value in ["https://host", "token=abc", "Bearer abc", "api_key=x"] {
            assert_eq!(
                OutboxScope::new(value, "u", "p"),
                Err(OutboxError::SecretLike),
                "{value}"
            );
        }
    }

    #[test]
    fn a_scope_refuses_a_server_part_the_codec_would_quarantine() {
        for server in [
            "media.example|srv-1",
            "v2|https|media.invalid",
            "v2|ftp|media.invalid|21|/|srv-1",
            "v2|https|media.invalid|not-a-port|/|srv-1",
        ] {
            assert_eq!(
                OutboxScope::new(server, "u", "p"),
                Err(OutboxError::InvalidServerAddress),
                "{server}"
            );
        }
        let key = OutboxScope::server_key("https://media.invalid", Some("srv-1")).expect("key");
        assert!(OutboxScope::new(key, "u", "p").is_ok());
    }

    #[test]
    fn recording_an_item_twice_coalesces_to_one_latest_entry() {
        let mut outbox = PlayedOfflineOutbox::new();
        outbox.activate(scope("default"));
        assert!(matches!(
            outbox.record("item-1", edit(true)),
            Ok(RecordOutcome::Recorded { pending: 1 })
        ));
        assert!(matches!(
            outbox.record("item-1", edit(true)),
            Ok(RecordOutcome::Unchanged { pending: 1 })
        ));
        assert!(matches!(
            outbox.record("item-1", edit(false)),
            Ok(RecordOutcome::Recorded { pending: 1 })
        ));
        assert_eq!(outbox.pending(), 1);
    }

    #[test]
    fn server_truth_short_circuits_a_redundant_mutation() {
        let mut outbox = PlayedOfflineOutbox::new();
        outbox.activate(scope("default"));
        outbox.record("item-1", edit(true)).expect("record");
        let super::ReconcileAction::Read { ticket, .. } = outbox.begin().expect("read") else {
            panic!("first action is a read");
        };
        assert_eq!(
            outbox.complete_read(ticket, true),
            ReadReply::AlreadySatisfied(super::CommittedEdit {
                item_id: "item-1".into(),
                played: true,
                position_ticks: Some(120),
            })
        );
        assert!(outbox.begin().is_none());
        assert_eq!(outbox.pending(), 0);
    }

    #[test]
    fn stale_reply_after_reactivation_changes_nothing() {
        let mut outbox = PlayedOfflineOutbox::new();
        let first = scope("default");
        outbox.activate(first.clone());
        outbox.record("item-1", edit(true)).expect("record");
        let super::ReconcileAction::Read { ticket, .. } = outbox.begin().expect("read") else {
            panic!("read");
        };
        outbox.activate(scope("kids"));
        assert_eq!(outbox.complete_read(ticket, true), ReadReply::Stale);
        assert_eq!(outbox.pending_in(&first), 1);
        outbox.activate(first);
        assert_eq!(outbox.pending(), 1);
    }

    #[test]
    fn an_old_success_does_not_remove_a_newer_edit() {
        let mut outbox = PlayedOfflineOutbox::new();
        outbox.activate(scope("default"));
        outbox.record("item-1", edit(true)).expect("record");
        let ticket = read_ticket(&mut outbox);
        outbox.complete_read(ticket, false);
        let super::ReconcileAction::Send { ticket, .. } = outbox.begin().expect("send") else {
            panic!("send");
        };
        outbox.record("item-1", edit(false)).expect("newer edit");
        assert_eq!(
            outbox.complete_send(ticket, true),
            SendReply::Superseded { pending: 1 }
        );
        assert_eq!(outbox.pending(), 1);
        let ticket = read_ticket(&mut outbox);
        outbox.complete_read(ticket, true);
        assert!(matches!(
            outbox.begin(),
            Some(super::ReconcileAction::Send { played: false, .. })
        ));
    }

    #[test]
    fn a_failed_send_keeps_the_edit_and_blocks_only_this_activation() {
        let mut outbox = PlayedOfflineOutbox::new();
        outbox.activate(scope("default"));
        outbox.record("item-1", edit(true)).expect("record");
        let ticket = read_ticket(&mut outbox);
        outbox.complete_read(ticket, false);
        let ticket = send_ticket(&mut outbox);
        assert_eq!(
            outbox.fail_send(ticket, true),
            FailReply::Retry {
                retryable: true,
                pending: 1
            }
        );
        assert_eq!(outbox.blocked(), 1);
        assert!(outbox.begin().is_none());
        outbox.activate(scope("default"));
        assert_eq!(outbox.blocked(), 0);
        assert!(matches!(
            outbox.begin(),
            Some(super::ReconcileAction::Read { .. })
        ));
    }

    #[test]
    fn a_full_outbox_refuses_a_new_item_but_still_updates_an_existing_one() {
        let mut outbox = PlayedOfflineOutbox::new();
        outbox.activate(scope("default"));
        for index in 0..super::MAX_ENTRIES {
            outbox
                .record(&format!("item-{index}"), edit(index % 2 == 0))
                .expect("record");
        }
        assert_eq!(
            outbox.record("item-overflow", edit(true)),
            Err(OutboxError::Full)
        );
        assert!(matches!(
            outbox.record("item-0", edit(false)),
            Ok(RecordOutcome::Recorded { .. })
        ));
    }

    #[test]
    fn a_newer_edit_matching_observed_truth_is_re_read_not_dropped() {
        let mut outbox = PlayedOfflineOutbox::new();
        outbox.activate(scope("default"));
        outbox
            .record("item-1", PlayedEdit::new(true, Some(10)).expect("edit"))
            .expect("record");
        let ticket = read_ticket(&mut outbox);
        outbox.complete_read(ticket, false);
        outbox
            .record("item-1", PlayedEdit::new(false, Some(20)).expect("edit"))
            .expect("newer edit");
        assert!(matches!(
            outbox.begin(),
            Some(super::ReconcileAction::Read { .. })
        ));
    }

    #[test]
    fn activation_invalidates_an_in_flight_send_ticket() {
        let mut outbox = PlayedOfflineOutbox::new();
        let scope = scope("default");
        outbox.activate(scope.clone());
        outbox.record("item-1", edit(true)).expect("record");
        let ticket = read_ticket(&mut outbox);
        outbox.complete_read(ticket, false);
        let super::ReconcileAction::Send { ticket, .. } = outbox.begin().expect("send") else {
            panic!("send");
        };
        outbox.activate(scope);
        assert_eq!(outbox.complete_send(ticket, true), SendReply::Stale);
        assert_eq!(outbox.pending(), 1);
    }

    #[test]
    fn a_mismatched_reply_leads_with_a_server_read_again() {
        let mut outbox = PlayedOfflineOutbox::new();
        outbox.activate(scope("default"));
        outbox.record("item-1", edit(true)).expect("record");
        let ticket = read_ticket(&mut outbox);
        outbox.complete_read(ticket, false);
        let ticket = send_ticket(&mut outbox);
        assert_eq!(
            outbox.complete_send(ticket, false),
            SendReply::Mismatch {
                server_played: false
            }
        );
        assert!(matches!(
            outbox.begin(),
            Some(super::ReconcileAction::Read { .. })
        ));
    }

    #[test]
    fn an_unknown_read_blocks_the_entry_until_reactivation() {
        let mut outbox = PlayedOfflineOutbox::new();
        outbox.activate(scope("default"));
        outbox.record("item-1", edit(true)).expect("record");
        let ticket = read_ticket(&mut outbox);
        assert!(outbox.defer_read(ticket));
        assert_eq!(outbox.blocked(), 1);
        assert!(outbox.begin().is_none());
        outbox.activate(scope("default"));
        assert!(matches!(
            outbox.begin(),
            Some(super::ReconcileAction::Read { .. })
        ));
    }

    #[test]
    fn record_needs_an_active_scope_and_valid_fields() {
        let mut outbox = PlayedOfflineOutbox::new();
        assert_eq!(
            outbox.record("item-1", edit(true)),
            Err(OutboxError::NoActiveScope)
        );
        outbox.activate(scope("default"));
        assert_eq!(
            outbox.record(
                "item-1",
                PlayedEdit {
                    played: true,
                    position_ticks: Some(-1)
                }
            ),
            Err(OutboxError::NegativePosition)
        );
        assert_eq!(
            outbox.record("token=abc", edit(true)),
            Err(OutboxError::InvalidItemId)
        );
    }

    #[test]
    fn encode_and_decode_round_trip_only_the_durable_fields() {
        let mut outbox = PlayedOfflineOutbox::new();
        outbox.activate(scope("default"));
        outbox.record("item-1", edit(true)).expect("record");
        let ticket = read_ticket(&mut outbox);
        outbox.complete_read(ticket, false);
        let bytes = outbox.encode().expect("encode");
        let text = std::str::from_utf8(&bytes).expect("utf8");
        assert!(!text.contains("://"));
        assert!(!text.contains("token"));
        let mut restored = PlayedOfflineOutbox::decode(&bytes).expect("decode");
        assert!(restored.begin().is_none(), "no scope is active after load");
        restored.activate(scope("default"));
        assert!(matches!(
            restored.begin(),
            Some(super::ReconcileAction::Read { .. })
        ));
    }

    #[test]
    fn decode_rejects_wrong_version_duplicates_and_secret_like_scope() {
        let mut outbox = PlayedOfflineOutbox::new();
        outbox.activate(scope("default"));
        outbox.record("item-1", edit(true)).expect("record");
        let bytes = outbox.encode().expect("encode");

        let wrong = String::from_utf8(bytes.clone())
            .expect("utf8")
            .replace("\"version\":1", "\"version\":2");
        assert_eq!(
            PlayedOfflineOutbox::decode(wrong.as_bytes()).expect_err("wrong version"),
            OutboxCodecError::UnsupportedVersion(2)
        );

        let duplicate = String::from_utf8(bytes.clone()).expect("utf8");
        let entry = duplicate
            .split_once("\"entries\":[")
            .and_then(|(_, rest)| rest.split_once(']'))
            .map(|(entry, _)| entry.to_owned())
            .expect("entry");
        let doubled = duplicate.replace(
            &format!("\"entries\":[{entry}]"),
            &format!("\"entries\":[{entry},{entry}]"),
        );
        assert_eq!(
            PlayedOfflineOutbox::decode(doubled.as_bytes()).expect_err("duplicate entry"),
            OutboxCodecError::Invalid("duplicate entry")
        );

        let server = scope("default").server().to_owned();
        let secret = String::from_utf8(bytes).expect("utf8").replace(
            &format!("\"server\":\"{server}\""),
            "\"server\":\"v2|https|server.example|443|/token=abc|srv-1\"",
        );
        assert_eq!(
            PlayedOfflineOutbox::decode(secret.as_bytes()).expect_err("secret-like scope"),
            OutboxCodecError::Invalid("scope")
        );
    }

    #[test]
    fn rebase_keeps_a_newer_edit_when_an_older_session_acknowledges() {
        let scope = scope("default");
        let mut base = PlayedOfflineOutbox::new();
        base.activate(scope.clone());
        base.record("item-1", edit(true)).expect("seed");

        // Session A read item-1 and found the server already satisfied it.
        let mut local = base.clone();
        let ticket = read_ticket(&mut local);
        assert!(matches!(
            local.complete_read(ticket, true),
            super::ReadReply::AlreadySatisfied(_)
        ));
        assert_eq!(local.pending_in(&scope), 0);

        // Session B recorded a newer desired value before A committed.
        let mut disk = base.clone();
        disk.activate(scope.clone());
        disk.record("item-1", edit(false)).expect("newer edit");

        let mut merged = PlayedOfflineOutbox::rebase(&base, &local, disk).expect("rebase");
        assert_eq!(merged.pending_in(&scope), 1, "the newer edit survives");
        merged.activate(scope);
        assert!(matches!(
            merged.begin(),
            Some(super::ReconcileAction::Read { .. })
        ));
    }

    #[test]
    fn rebase_keeps_a_record_made_while_a_read_was_in_flight() {
        let scope = scope("default");
        let mut base = PlayedOfflineOutbox::new();
        base.activate(scope.clone());
        base.record("item-old", edit(true)).expect("seed");

        // A learned the server differs and now holds a send decision.
        let mut local = base.clone();
        let ticket = read_ticket(&mut local);
        assert_eq!(
            local.complete_read(ticket, false),
            super::ReadReply::NeedsSend
        );

        // Another session recorded a new item meanwhile.
        let mut disk = base.clone();
        disk.activate(scope.clone());
        disk.record("item-new", edit(true)).expect("record new");

        let merged = PlayedOfflineOutbox::rebase(&base, &local, disk).expect("rebase");
        assert_eq!(merged.pending_in(&scope), 2, "neither edit is lost");
    }

    #[test]
    fn rebase_renumbers_so_two_writers_never_share_a_sequence() {
        let scope = scope("default");
        let mut base = PlayedOfflineOutbox::new();
        base.activate(scope.clone());
        base.record("item-seed", edit(true)).expect("seed");

        // Both sessions start from the same next_sequence.
        let mut first = base.clone();
        first.activate(scope.clone());
        first.record("item-a", edit(true)).expect("a");
        let mut second = base.clone();
        second.activate(scope.clone());
        second.record("item-b", edit(true)).expect("b");

        let disk = PlayedOfflineOutbox::rebase(&base, &first, base.clone()).expect("first");
        let merged = PlayedOfflineOutbox::rebase(&base, &second, disk).expect("second");
        let bytes = merged.encode().expect("encode");
        assert!(
            PlayedOfflineOutbox::decode(&bytes).is_ok(),
            "duplicate sequences would make the next load quarantine the file"
        );
        assert_eq!(merged.pending_in(&scope), 3);
    }

    #[test]
    fn retry_order_is_sequence_order_not_insertion_order() {
        let mut outbox = PlayedOfflineOutbox::new();
        outbox.activate(scope("default"));
        outbox.record("item-a", edit(true)).expect("a");
        outbox.record("item-b", edit(true)).expect("b");
        outbox.record("item-a", edit(false)).expect("update a");
        let Some(super::ReconcileAction::Read { item_id, .. }) = outbox.begin() else {
            panic!("read");
        };
        assert_eq!(item_id, "item-b", "the oldest sequence is retried first");
    }

    #[test]
    fn a_failed_send_re_reads_before_the_next_mutation() {
        let mut outbox = PlayedOfflineOutbox::new();
        let scope = scope("default");
        outbox.activate(scope.clone());
        outbox.record("item-1", edit(true)).expect("record");
        let ticket = read_ticket(&mut outbox);
        outbox.complete_read(ticket, false);
        let ticket = send_ticket(&mut outbox);
        assert!(matches!(
            outbox.fail_send(ticket, true),
            super::FailReply::Retry { .. }
        ));
        outbox.activate(scope);
        assert!(
            matches!(outbox.begin(), Some(super::ReconcileAction::Read { .. })),
            "an ambiguous failed send is re-read, not repeated"
        );
    }

    #[test]
    fn an_unconfirmed_send_keeps_the_edit() {
        let mut outbox = PlayedOfflineOutbox::new();
        let scope = scope("default");
        outbox.activate(scope.clone());
        outbox.record("item-1", edit(true)).expect("record");
        let ticket = read_ticket(&mut outbox);
        outbox.complete_read(ticket, false);
        let ticket = send_ticket(&mut outbox);
        assert!(outbox.defer_send(ticket));
        assert_eq!(outbox.pending(), 1);
        outbox.activate(scope);
        assert!(matches!(
            outbox.begin(),
            Some(super::ReconcileAction::Read { .. })
        ));
    }

    #[test]
    fn a_scope_matches_only_its_own_origin_and_known_server_id() {
        let scope = OutboxScope::new(
            OutboxScope::server_key("https://media.example/jellyfin", Some("srv-1")).expect("key"),
            "user-1",
            "default",
        )
        .expect("scope");
        assert!(scope.matches_server("https://media.example/jellyfin", Some("srv-1")));
        assert!(
            scope.matches_server("https://media.example/jellyfin", None),
            "an unreported ID cannot disprove the origin"
        );
        assert!(
            !scope.matches_server("http://media.example/jellyfin", Some("srv-1")),
            "transport is part of the origin"
        );
        assert!(!scope.matches_server("https://media.example/other", Some("srv-1")));
        assert!(!scope.matches_server("https://media.example/jellyfin", Some("srv-2")));
    }

    #[test]
    fn other_pending_counts_partitions_outside_the_active_one() {
        let mut outbox = PlayedOfflineOutbox::new();
        outbox.activate(scope("default"));
        outbox.record("item-1", edit(true)).expect("one");
        outbox.activate(scope("kids"));
        outbox.record("item-2", edit(true)).expect("two");
        assert_eq!(outbox.pending(), 1);
        assert_eq!(outbox.other_pending(), 1);
    }
}
