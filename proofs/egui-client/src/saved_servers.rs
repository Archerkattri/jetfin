//! Servers offered on the sign-in screen, kept in a file in the user's config folder.
//!
//! The file holds a display name and a base address for each server, plus each profile's
//! "Continue anyway" choice for an exact server version. It never holds a token, a password
//! or a Quick Connect secret. Entries are validated by the client-core server list, which
//! also rejects plain HTTP to public hosts and addresses with credentials or query strings.
//!
//! Every change to the file runs on one background writer thread: the sign-in click and
//! the settings button only queue the change. The writer keeps the locked, read-modify-write,
//! atomic record update, so changes are ordered, durable, retryable and never half-written,
//! and a concurrent save can never be overwritten with an older snapshot.

use std::collections::VecDeque;
use std::fs;
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::sync::{
    Arc, Condvar, Mutex,
    mpsc::{self, Receiver},
};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use kattri_client_core::server_compat::{self, ServerCompatibility};
use kattri_client_core::servers::{
    CompatAcknowledgment, ServerEntry, ServerId, ServerList, ServerListError,
};
use uuid::Uuid;

const SERVERS_FILE_NAME: &str = "servers.json";
const MAX_SAVED_SERVERS_BYTES: usize = 256 * 1024;
/// Longest a shutdown waits for a queued record write before detaching the writer.
/// A blocked filesystem call must never hang the application exit.
const WRITE_SHUTDOWN_WAIT: Duration = Duration::from_secs(1);
/// Changes kept while the writer cannot reach the record. The UI refuses more
/// instead of growing without limit.
const MAX_QUEUED_COMMANDS: usize = 64;
const NOT_STORED: &str = "Saved servers are not stored in this session.";
const NOT_WRITTEN: &str = "Saved servers could not be written.";

/// What happened to one "Continue anyway" choice.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AcknowledgeOutcome {
    /// Handed to the background writer; the choice counts as acknowledged
    /// while the write runs.
    Queued,
    /// The server is not saved yet; the choice is applied when it is.
    Deferred,
    /// The version could not be read, so only this run remembers the choice.
    SessionOnly,
    /// Nothing was remembered (below an explicit minimum, bad input, or a
    /// version that cannot be stored).
    Refused,
    /// The write could not be queued; the warning stays and a notice explains it.
    Failed,
}

/// A "Continue anyway" for an unreadable version. It is keyed by the exact
/// reported text and kept in memory only: there is no version identity to
/// persist, so a restart warns again.
#[derive(Clone, Debug, PartialEq, Eq)]
struct SessionAck {
    base_url: String,
    profile: String,
    reported: String,
}

impl SessionAck {
    fn matches(&self, base_url: &str, profile: &str, reported: &str) -> bool {
        self.base_url == base_url && self.profile == profile && self.reported == reported
    }
}

/// One "Continue anyway" to write into the saved-server record.
#[derive(Clone, Debug, PartialEq, Eq)]
struct AckWrite {
    base_url: String,
    profile: String,
    version: String,
}

/// One change the app wants in the saved-server record.
///
/// The same intent is applied twice: immediately to the in-memory list, so the
/// UI shows the result without waiting, and later by the writer thread to the
/// latest record on disk. Both paths share [`apply_intent`], so they cannot
/// drift apart.
#[derive(Clone, Debug, PartialEq, Eq)]
enum RecordIntent {
    Acknowledged(AckWrite),
    Save {
        id: ServerId,
        display_name: String,
        base_url: String,
        allow_insecure_remote_http: bool,
        pending: Option<AckWrite>,
    },
    SetFallback {
        base_url: String,
        fallback_url: Option<String>,
    },
    Rename {
        base_url: String,
        display_name: String,
    },
    Remove {
        base_url: String,
    },
}

/// What applying one intent changed. `changed` decides whether the record
/// needs a write; a duplicate save or an absent removal is accepted without
/// one.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct IntentEffect {
    changed: bool,
    added: bool,
}

/// Applies one intent to a server list. Pure, so the UI thread and the writer
/// thread run exactly the same rules.
fn apply_intent(list: &mut ServerList, intent: &RecordIntent) -> Result<IntentEffect, String> {
    match intent {
        RecordIntent::Acknowledged(write) => {
            list.acknowledge_version(&write.base_url, &write.profile, &write.version)
                .map_err(|error| error.to_string())?;
            Ok(IntentEffect {
                changed: true,
                added: false,
            })
        }
        RecordIntent::Save {
            id,
            display_name,
            base_url,
            allow_insecure_remote_http,
            pending,
        } => {
            let entry = ServerEntry::new(
                id.clone(),
                display_name,
                base_url,
                *allow_insecure_remote_http,
            )
            .map_err(|error| error.to_string())?;
            let added = match list.add(entry) {
                Ok(()) => true,
                Err(ServerListError::DuplicateBaseUrl) => false,
                Err(error) => return Err(error.to_string()),
            };
            // A "Continue anyway" chosen before sign-in becomes durable with
            // the server it belongs to, in the same write.
            let mut acknowledged = false;
            if let Some(pending) = pending
                && list.find_by_base_url(&pending.base_url).is_some()
            {
                list.acknowledge_version(&pending.base_url, &pending.profile, &pending.version)
                    .map_err(|error| error.to_string())?;
                acknowledged = true;
            }
            Ok(IntentEffect {
                changed: added || acknowledged,
                added,
            })
        }
        RecordIntent::SetFallback {
            base_url,
            fallback_url,
        } => {
            let id = list
                .find_by_base_url(base_url)
                .map(|entry| entry.id().clone())
                .ok_or_else(|| "Save or sign into this server first.".to_owned())?;
            list.set_fallback_url(&id, fallback_url.as_deref())
                .map_err(|error| error.to_string())?;
            Ok(IntentEffect {
                changed: true,
                added: false,
            })
        }
        RecordIntent::Rename {
            base_url,
            display_name,
        } => {
            let Some(entry) = list.find_by_base_url(base_url) else {
                return Err("Server is not saved.".to_owned());
            };
            let id = entry.id().clone();
            if entry.display_name() == display_name.trim() {
                return Ok(IntentEffect::default());
            }
            list.rename(&id, display_name)
                .map_err(|error| error.to_string())?;
            Ok(IntentEffect {
                changed: true,
                added: false,
            })
        }
        RecordIntent::Remove { base_url } => {
            if let Some(id) = list
                .find_by_base_url(base_url)
                .map(|entry| entry.id().clone())
            {
                list.remove(&id).map_err(|error| error.to_string())?;
                Ok(IntentEffect {
                    changed: true,
                    added: false,
                })
            } else {
                // Removing an address that is already gone is accepted, like a
                // repeated save.
                Ok(IntentEffect::default())
            }
        }
    }
}

/// The acknowledgment an intent carries, if any. A save can carry a pending
/// one from before sign-in.
fn intent_ack(intent: &RecordIntent) -> Option<&AckWrite> {
    match intent {
        RecordIntent::Acknowledged(ack) => Some(ack),
        RecordIntent::Save {
            pending: Some(ack), ..
        } => Some(ack),
        _ => None,
    }
}

struct RecordCommand {
    seq: u64,
    intent: RecordIntent,
}

/// The result of one command, with the record as it was left. The list is the
/// latest record the writer saw; the UI replays its later intents on top.
struct RecordOutcome {
    seq: u64,
    list: Option<ServerList>,
    result: RecordResult,
}

enum RecordResult {
    Acknowledged {
        write: AckWrite,
        result: Result<(), String>,
    },
    Saved {
        pending: Option<AckWrite>,
        result: Result<(), String>,
    },
    Fallback {
        result: Result<(), String>,
    },
    Renamed {
        result: Result<(), String>,
    },
    Removed {
        result: Result<(), String>,
    },
}

impl RecordResult {
    fn for_intent(intent: &RecordIntent, result: Result<(), String>) -> Self {
        match intent {
            RecordIntent::Acknowledged(write) => RecordResult::Acknowledged {
                write: write.clone(),
                result,
            },
            RecordIntent::Save { pending, .. } => RecordResult::Saved {
                pending: pending.clone(),
                result,
            },
            RecordIntent::SetFallback { .. } => RecordResult::Fallback { result },
            RecordIntent::Rename { .. } => RecordResult::Renamed { result },
            RecordIntent::Remove { .. } => RecordResult::Removed { result },
        }
    }
}

#[derive(Default)]
struct WriterState {
    queue: VecDeque<RecordCommand>,
    in_flight: bool,
    shutting_down: bool,
}

/// Test-only fault injection shared with the writer thread.
#[derive(Clone, Default)]
struct WriteHooks {
    #[cfg(test)]
    fail_next: Arc<std::sync::atomic::AtomicBool>,
}

/// Writes saved-server changes on its own thread, in the order the app made
/// them.
///
/// Every command re-reads the record under the sidecar lock, changes it and
/// replaces the file atomically. Because one thread owns the file, a save can
/// never overwrite an earlier acknowledgment (or an update from another
/// process) with a stale snapshot, and the UI never waits for the lock.
struct RecordWriter {
    shared: Arc<(Mutex<WriterState>, Condvar)>,
    finished: Arc<(Mutex<bool>, Condvar)>,
    outcomes: Receiver<RecordOutcome>,
    thread: Option<JoinHandle<()>>,
    shutdown_wait: Duration,
}

impl RecordWriter {
    fn spawn(path: PathBuf, hooks: WriteHooks) -> std::io::Result<Self> {
        let shared = Arc::new((Mutex::new(WriterState::default()), Condvar::new()));
        let finished = Arc::new((Mutex::new(false), Condvar::new()));
        let worker_shared = Arc::clone(&shared);
        let worker_finished = Arc::clone(&finished);
        let worker_hooks = hooks;
        let worker_path = path;
        let (result_tx, outcomes) = mpsc::channel();
        let thread = thread::Builder::new()
            .name("kattri-saved-servers-writer".to_owned())
            .spawn(move || {
                loop {
                    let command = {
                        let (lock, changed) = &*worker_shared;
                        let mut state = lock
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        while state.queue.is_empty() && !state.shutting_down {
                            state = changed
                                .wait(state)
                                .unwrap_or_else(std::sync::PoisonError::into_inner);
                        }
                        match state.queue.pop_front() {
                            Some(command) => {
                                state.in_flight = true;
                                command
                            }
                            // Shutting down and nothing left to write.
                            None => break,
                        }
                    };
                    let result = run_command(&worker_path, &command, &worker_hooks);
                    let _ = result_tx.send(result);
                    let (lock, changed) = &*worker_shared;
                    let mut state = lock
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    state.in_flight = false;
                    changed.notify_all();
                }
                let (lock, done) = &*worker_finished;
                *lock
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = true;
                done.notify_all();
            })?;
        Ok(Self {
            shared,
            finished,
            outcomes,
            thread: Some(thread),
            shutdown_wait: WRITE_SHUTDOWN_WAIT,
        })
    }

    /// Queue one change. Commands are written in exactly this order; nothing
    /// is coalesced, so a later save cannot overtake an earlier acknowledgment.
    fn enqueue(&mut self, command: RecordCommand) -> Result<(), String> {
        if self.thread.as_ref().is_none_or(JoinHandle::is_finished) {
            return Err(NOT_STORED.to_owned());
        }
        let (lock, changed) = &*self.shared;
        let mut state = lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if state.shutting_down {
            return Err(NOT_STORED.to_owned());
        }
        if state.queue.len() >= MAX_QUEUED_COMMANDS {
            return Err(NOT_WRITTEN.to_owned());
        }
        state.queue.push_back(command);
        changed.notify_one();
        Ok(())
    }

    fn drain_outcomes(&mut self) -> Vec<RecordOutcome> {
        let mut outcomes = Vec::new();
        while let Ok(outcome) = self.outcomes.try_recv() {
            outcomes.push(outcome);
        }
        outcomes
    }

    /// Wait until every queued change has been written or has failed.
    /// Returns false when the deadline passes first.
    #[cfg(test)]
    fn wait_idle(&self, timeout: Duration) -> bool {
        let (lock, changed) = &*self.shared;
        let mut state = lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let deadline = Instant::now() + timeout;
        while !state.queue.is_empty() || state.in_flight {
            let now = Instant::now();
            if now >= deadline {
                return false;
            }
            state = changed
                .wait_timeout(state, deadline - now)
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .0;
        }
        true
    }
}

impl Drop for RecordWriter {
    fn drop(&mut self) {
        {
            let (lock, changed) = &*self.shared;
            let mut state = lock
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            state.shutting_down = true;
            changed.notify_all();
        }
        let Some(thread) = self.thread.take() else {
            return;
        };
        // Bounded wait: a blocked filesystem call must not hang shutdown. The
        // record write is atomic, so an interrupted write cannot corrupt it.
        let finished = {
            let (lock, done) = &*self.finished;
            let mut state = lock
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let deadline = Instant::now() + self.shutdown_wait;
            while !*state {
                let now = Instant::now();
                if now >= deadline {
                    break;
                }
                state = done
                    .wait_timeout(state, deadline - now)
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .0;
            }
            *state
        };
        if finished {
            if thread.join().is_err() {
                tracing::warn!("saved-server writer thread panicked during shutdown");
            }
        } else {
            tracing::debug!("saved-server writer still busy at shutdown; detaching it");
        }
    }
}

/// File that holds the saved servers, or `None` when no per-user config folder is known.
pub(crate) fn default_servers_path() -> Option<PathBuf> {
    kattri_platform::app_dirs::AppDirs::get().map(|dirs| dirs.config_dir().join(SERVERS_FILE_NAME))
}

pub(crate) struct SavedServers {
    list: ServerList,
    notice: Option<String>,
    /// "Continue anyway" for a server that is not saved yet.
    pending_ack: Option<AckWrite>,
    /// "Continue anyway" for an unreadable version, for this run only.
    session_ack: Option<SessionAck>,
    /// A failed acknowledgment write, shown next to the warning.
    ack_notice: Option<String>,
    /// Changes handed to the writer and not yet confirmed, oldest first. The
    /// in-memory list is the last confirmed record with these applied on top,
    /// so display matches the eventual record while a write runs.
    outstanding: VecDeque<OutstandingIntent>,
    next_seq: u64,
    /// Background record writer, when the list has a file to write.
    writer: Option<RecordWriter>,
    #[cfg(test)]
    hooks: WriteHooks,
}

struct OutstandingIntent {
    seq: u64,
    intent: RecordIntent,
}

impl SavedServers {
    /// Read the saved list from `path`. A missing file is an empty list. A file that
    /// cannot be read is also an empty list, with a notice for the sign-in screen.
    pub(crate) fn open(path: Option<PathBuf>) -> Self {
        let mut notice = None;
        let mut list = ServerList::new();
        let mut read_path = path.clone();
        if let Some(file) = path.as_deref() {
            match read_bounded_text(file) {
                Ok(Some(text)) => {
                    match ServerList::decode(&text) {
                        Ok(decoded) => list = decoded,
                        Err(error) => {
                            tracing::warn!(%error, "saved server list could not be decoded");
                            notice = Some(match move_corrupt_aside(file) {
                            Ok(_) => "Saved server list was corrupt; a copy was kept aside.",
                            Err(_) => "Saved server list was corrupt and could not be moved aside.",
                        }
                        .to_owned());
                            if !notice
                                .as_deref()
                                .is_some_and(|text| text.contains("was kept aside"))
                            {
                                read_path = None;
                            }
                        }
                    }
                }
                Ok(None) => {}
                Err(error) => {
                    tracing::warn!(%error, "saved server list could not be read");
                    match move_corrupt_aside(file) {
                        Ok(_) => {
                            notice = Some(
                                "Saved server list could not be read; a copy was kept aside."
                                    .to_owned(),
                            )
                        }
                        Err(_) => {
                            notice = Some("Saved servers could not be read.".to_owned());
                            read_path = None;
                        }
                    }
                }
            }
        }
        let hooks = WriteHooks::default();
        let writer = read_path.as_deref().and_then(|path| {
            match RecordWriter::spawn(path.to_path_buf(), hooks.clone()) {
                Ok(writer) => Some(writer),
                Err(error) => {
                    tracing::warn!(%error, "saved-server writer could not be started");
                    None
                }
            }
        });
        Self {
            list,
            notice,
            pending_ack: None,
            session_ack: None,
            ack_notice: None,
            outstanding: VecDeque::new(),
            next_seq: 0,
            writer,
            #[cfg(test)]
            hooks,
        }
    }

    pub(crate) fn entries(&self) -> &[ServerEntry] {
        self.list.entries()
    }

    /// The server to resume a saved sign-in on: the default one, else the first.
    pub(crate) fn resume_candidate(&self) -> Option<&ServerEntry> {
        self.list
            .default_server()
            .or_else(|| self.list.entries().first())
    }

    pub(crate) fn fallback_url_for(&self, base_url: &str) -> Option<&str> {
        let canonical = ServerList::canonicalize_url(base_url, true).ok()?;
        self.list
            .entries()
            .iter()
            .find(|entry| entry.base_url() == canonical)
            .and_then(ServerEntry::fallback_url)
    }

    /// Sets the failover address for a saved server. Validation and the
    /// in-memory update are immediate; the record write is queued and its
    /// failure is reported through [`SavedServers::notice`].
    pub(crate) fn set_fallback_url(
        &mut self,
        base_url: &str,
        fallback_url: Option<&str>,
    ) -> Result<(), String> {
        self.poll_ack_writes();
        let canonical =
            ServerList::canonicalize_url(base_url, true).map_err(|error| error.to_string())?;
        if self.list.find_by_base_url(&canonical).is_none() {
            return Err("Save or sign into this server first.".to_owned());
        }
        let intent = RecordIntent::SetFallback {
            base_url: canonical,
            fallback_url: fallback_url.map(str::to_owned),
        };
        let mut next = self.list.clone();
        apply_intent(&mut next, &intent)?;
        let previous = std::mem::replace(&mut self.list, next);
        if let Err(message) = self.enqueue_intent(intent) {
            self.list = previous;
            return Err(message);
        }
        Ok(())
    }

    /// Renames a saved server. The name is validated by the server list; the
    /// in-memory list changes immediately and the record write is queued. A
    /// name that is already stored is accepted without a write.
    pub(crate) fn rename(&mut self, base_url: &str, display_name: &str) -> Result<(), String> {
        self.poll_ack_writes();
        let canonical =
            ServerList::canonicalize_url(base_url, true).map_err(|error| error.to_string())?;
        if self.list.find_by_base_url(&canonical).is_none() {
            return Err("Server is not saved.".to_owned());
        }
        let intent = RecordIntent::Rename {
            base_url: canonical,
            display_name: display_name.to_owned(),
        };
        let mut next = self.list.clone();
        let effect = apply_intent(&mut next, &intent)?;
        if !effect.changed {
            return Ok(());
        }
        let previous = std::mem::replace(&mut self.list, next);
        if let Err(message) = self.enqueue_intent(intent) {
            self.list = previous;
            return Err(message);
        }
        Ok(())
    }

    /// Removes a saved server and its acknowledgments. The in-memory list drops
    /// it immediately; the record write is queued and its failure is reported
    /// through [`SavedServers::notice`]. Removing an address that is not saved
    /// is accepted without a write, like a repeated save.
    pub(crate) fn remove(&mut self, base_url: &str) -> Result<(), String> {
        self.poll_ack_writes();
        let canonical =
            ServerList::canonicalize_url(base_url, true).map_err(|error| error.to_string())?;
        let intent = RecordIntent::Remove {
            base_url: canonical,
        };
        let mut next = self.list.clone();
        apply_intent(&mut next, &intent)?;
        let previous = std::mem::replace(&mut self.list, next);
        if let Err(message) = self.enqueue_intent(intent) {
            self.list = previous;
            return Err(message);
        }
        Ok(())
    }

    /// Whether this profile already continued past the exact version the
    /// server reports. A changed version, another server or another profile
    /// never matches.
    pub(crate) fn acknowledged(
        &self,
        base_url: &str,
        profile: &str,
        reported: Option<&str>,
    ) -> bool {
        let Ok(canonical) = ServerList::canonicalize_url(base_url, true) else {
            return false;
        };
        if let Some(key) = server_compat::version_key(reported) {
            if self.pending_ack.as_ref().is_some_and(|pending| {
                pending.base_url == canonical
                    && pending.profile == profile
                    && pending.version == key
            }) {
                return true;
            }
            // A queued write counts as acknowledged while it runs: the
            // warning must not flash back before the record is durable.
            if self.queued_acknowledgment(&canonical, profile, &key) {
                return true;
            }
            return self
                .list
                .find_by_base_url(&canonical)
                .and_then(|entry| entry.acknowledged_version(profile))
                .is_some_and(|saved| saved == key);
        }
        self.session_ack
            .as_ref()
            .is_some_and(|ack| ack.matches(&canonical, profile, reported.unwrap_or("").trim()))
    }

    /// Remembers that the viewer chose "Continue anyway" for this server and
    /// the exact version it reported.
    ///
    /// A saved server is queued to the background writer, which uses the same
    /// locked, atomic record as the rest of the list. An unsaved server keeps
    /// the choice in memory until sign-in saves it. An unreadable version is
    /// remembered for this run only.
    pub(crate) fn acknowledge(
        &mut self,
        base_url: &str,
        profile: &str,
        reported: Option<&str>,
    ) -> AcknowledgeOutcome {
        self.poll_ack_writes();
        self.ack_notice = None;
        let profile = profile.trim();
        let Ok(canonical) = ServerList::canonicalize_url(base_url, true) else {
            return AcknowledgeOutcome::Refused;
        };
        let assessment = ServerCompatibility::shipped().classify(reported);
        if !assessment.verdict().can_continue_anyway() {
            return AcknowledgeOutcome::Refused;
        }
        let Some(version) = server_compat::version_key(reported) else {
            let reported = reported.unwrap_or("").trim();
            // The text is unparsed and server-controlled: keep the run-only
            // record inside the same bound the version parser uses.
            if reported.len() > server_compat::MAX_VERSION_BYTES {
                self.ack_notice = Some("This server version cannot be remembered.".to_owned());
                return AcknowledgeOutcome::Refused;
            }
            self.session_ack = Some(SessionAck {
                base_url: canonical,
                profile: profile.to_owned(),
                reported: reported.to_owned(),
            });
            return AcknowledgeOutcome::SessionOnly;
        };
        if CompatAcknowledgment::new(profile, &version).is_err() {
            return AcknowledgeOutcome::Refused;
        }
        if self.list.find_by_base_url(&canonical).is_none() {
            self.pending_ack = Some(AckWrite {
                base_url: canonical,
                profile: profile.to_owned(),
                version,
            });
            return AcknowledgeOutcome::Deferred;
        }
        let write = AckWrite {
            base_url: canonical,
            profile: profile.to_owned(),
            version,
        };
        if let Err(message) = self.enqueue_ack(write) {
            // The in-memory list stays unchanged, so the warning stays too.
            self.ack_notice = Some(message);
            return AcknowledgeOutcome::Failed;
        }
        self.pending_ack = None;
        AcknowledgeOutcome::Queued
    }

    fn enqueue_ack(&mut self, write: AckWrite) -> Result<(), String> {
        self.enqueue_intent(RecordIntent::Acknowledged(write))
            .map(|_| ())
    }

    /// Hands one intent to the writer and keeps it as an optimistic overlay
    /// until its outcome arrives.
    fn enqueue_intent(&mut self, intent: RecordIntent) -> Result<u64, String> {
        let writer = self.writer.as_mut().ok_or_else(|| NOT_STORED.to_owned())?;
        let seq = self.next_seq;
        writer.enqueue(RecordCommand {
            seq,
            intent: intent.clone(),
        })?;
        self.next_seq = self.next_seq.wrapping_add(1);
        self.outstanding
            .push_back(OutstandingIntent { seq, intent });
        Ok(seq)
    }

    /// Whether the newest "Continue anyway" handed to the writer for this
    /// server and profile is still waiting for its record write. An older
    /// queued choice is hidden by a newer one, as the in-memory list would be.
    fn queued_acknowledgment(&self, base_url: &str, profile: &str, version: &str) -> bool {
        self.outstanding
            .iter()
            .rev()
            .filter_map(|entry| intent_ack(&entry.intent))
            .find(|ack| ack.base_url == base_url && ack.profile == profile)
            .is_some_and(|ack| ack.version == version)
    }

    /// Whether a later acknowledgment for the same server and profile is still
    /// queued, in which case an older failure is not the last word.
    fn has_outstanding_acknowledgment(&self, base_url: &str, profile: &str) -> bool {
        self.outstanding
            .iter()
            .filter_map(|entry| intent_ack(&entry.intent))
            .any(|ack| ack.base_url == base_url && ack.profile == profile)
    }

    /// Applies finished background changes: a success becomes part of the
    /// in-memory list, a failure brings the warning back with a notice.
    pub(crate) fn has_pending_writes(&self) -> bool {
        !self.outstanding.is_empty()
    }

    pub(crate) fn poll_ack_writes(&mut self) {
        let Some(writer) = self.writer.as_mut() else {
            return;
        };
        for outcome in writer.drain_outcomes() {
            self.settle(outcome);
        }
    }

    /// Drops the settled intent, adopts the record the writer saw and replays
    /// the intents that are still queued, so the display never loses a newer
    /// change and never keeps a failed one.
    fn settle(&mut self, outcome: RecordOutcome) {
        while let Some(front) = self.outstanding.front() {
            let seq = front.seq;
            self.outstanding.pop_front();
            if seq == outcome.seq {
                break;
            }
        }
        let mut list = outcome.list.unwrap_or_else(|| self.list.clone());
        for outstanding in &self.outstanding {
            let _ = apply_intent(&mut list, &outstanding.intent);
        }
        self.list = list;
        match outcome.result {
            RecordResult::Acknowledged { write, result } => match result {
                Ok(()) => {
                    if !self.has_outstanding_acknowledgment(&write.base_url, &write.profile) {
                        self.ack_notice = None;
                    }
                }
                Err(message) => {
                    if !self.has_outstanding_acknowledgment(&write.base_url, &write.profile) {
                        self.ack_notice = Some(message);
                    }
                }
            },
            RecordResult::Saved { pending, result } => match result {
                Ok(()) => {
                    if self.pending_ack == pending {
                        self.pending_ack = None;
                    }
                }
                Err(message) => self.notice = Some(message),
            },
            RecordResult::Fallback { result }
            | RecordResult::Renamed { result }
            | RecordResult::Removed { result } => {
                if let Err(message) = result {
                    self.notice = Some(message);
                }
            }
        }
    }

    /// The last acknowledgment write failed; the warning is still in effect.
    pub(crate) fn ack_notice(&self) -> Option<&str> {
        self.ack_notice.as_deref()
    }

    /// Drops choices that belong to a server the viewer has left. Saved or
    /// already queued acknowledgments are untouched.
    pub(crate) fn cancel_pending_ack(&mut self) {
        self.pending_ack = None;
        self.session_ack = None;
        self.ack_notice = None;
    }

    pub(crate) fn notice(&self) -> Option<&str> {
        self.notice.as_deref()
    }

    /// Save a server after a successful sign-in. A server already in the list, by its
    /// canonical address, is left as it is. A failure sets the notice instead.
    pub(crate) fn remember(
        &mut self,
        display_name: &str,
        base_url: &str,
        allow_insecure_remote_http: bool,
    ) -> Result<(), String> {
        let result = self.try_remember(display_name, base_url, allow_insecure_remote_http);
        match &result {
            Ok(()) => self.notice = None,
            Err(message) => self.notice = Some(message.clone()),
        }
        result
    }

    fn try_remember(
        &mut self,
        display_name: &str,
        base_url: &str,
        allow_insecure_remote_http: bool,
    ) -> Result<(), String> {
        self.poll_ack_writes();
        let id = ServerId::parse(&Uuid::new_v4().hyphenated().to_string())
            .map_err(|error| error.to_string())?;
        // Validate the name and address now, so bad input keeps its immediate
        // error. The writer validates again against the record it reads.
        let entry = ServerEntry::new(
            id.clone(),
            display_name,
            base_url,
            allow_insecure_remote_http,
        )
        .map_err(|error| error.to_string())?;
        let intent = RecordIntent::Save {
            id,
            display_name: entry.display_name().to_owned(),
            base_url: entry.base_url().to_owned(),
            allow_insecure_remote_http,
            pending: self
                .pending_ack
                .as_ref()
                .filter(|pending| pending.base_url == entry.base_url())
                .cloned(),
        };
        let mut next = self.list.clone();
        let effect = apply_intent(&mut next, &intent)?;
        if !effect.changed {
            // A repeated save is accepted without another write, exactly as
            // before.
            return Ok(());
        }
        let previous = std::mem::replace(&mut self.list, next);
        if let Err(message) = self.enqueue_intent(intent) {
            self.list = previous;
            return Err(message);
        }
        Ok(())
    }

    #[cfg(test)]
    fn fail_next_persist_for_test(&mut self) {
        self.hooks
            .fail_next
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }

    /// Waits until every queued record change finished, then applies the
    /// results. Tests use it instead of sleeping.
    #[cfg(test)]
    pub(crate) fn wait_for_ack_writes(&mut self) {
        if let Some(writer) = self.writer.as_ref() {
            assert!(
                writer.wait_idle(Duration::from_secs(10)),
                "the background record write completes"
            );
        }
        self.poll_ack_writes();
    }
}

fn lock_sidecar(path: &Path) -> std::io::Result<fs::File> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("servers.json");
    let lock = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path.with_file_name(format!("{name}.lock")))?;
    lock.lock()?;
    Ok(lock)
}

/// Applies one command to the record on disk: read the latest list under the
/// sidecar lock, change it, and replace the file atomically. Reading first is
/// what keeps a concurrent save or another process from being overwritten.
fn run_command(path: &Path, command: &RecordCommand, hooks: &WriteHooks) -> RecordOutcome {
    let seq = command.seq;
    let lock = match lock_sidecar(path) {
        Ok(lock) => lock,
        Err(error) => {
            tracing::warn!(%error, "saved server list lock could not be opened");
            return RecordOutcome {
                seq,
                list: None,
                result: RecordResult::for_intent(&command.intent, Err(NOT_WRITTEN.to_owned())),
            };
        }
    };
    let mut list = match read_bounded_text_locked(path) {
        Ok(Some(text)) => match ServerList::decode(&text) {
            Ok(list) => list,
            Err(error) => {
                tracing::warn!(%error, "saved server list could not be decoded; keeping it");
                return RecordOutcome {
                    seq,
                    list: None,
                    result: RecordResult::for_intent(&command.intent, Err(NOT_WRITTEN.to_owned())),
                };
            }
        },
        Ok(None) => ServerList::new(),
        Err(error) => {
            tracing::warn!(%error, "saved server list could not be read before writing");
            return RecordOutcome {
                seq,
                list: None,
                result: RecordResult::for_intent(&command.intent, Err(NOT_WRITTEN.to_owned())),
            };
        }
    };
    let before = list.clone();
    let result = match apply_intent(&mut list, &command.intent) {
        Ok(effect) if !effect.changed => Ok(()),
        Ok(_) if fail_next(hooks) => Err(NOT_WRITTEN.to_owned()),
        Ok(_) => kattri_settings::profile::write_atomic(path, list.encode().as_bytes()).map_err(
            |error| {
                tracing::warn!(%error, "saved server list could not be written");
                NOT_WRITTEN.to_owned()
            },
        ),
        Err(message) => Err(message),
    };
    drop(lock);
    RecordOutcome {
        seq,
        // A failed command leaves the record as it was; the UI must not keep
        // its optimistic change.
        list: Some(if result.is_ok() { list } else { before }),
        result: RecordResult::for_intent(&command.intent, result),
    }
}

fn fail_next(hooks: &WriteHooks) -> bool {
    #[cfg(test)]
    {
        hooks
            .fail_next
            .swap(false, std::sync::atomic::Ordering::SeqCst)
    }
    #[cfg(not(test))]
    {
        let _ = hooks;
        false
    }
}

fn read_bounded_text(path: &Path) -> std::io::Result<Option<String>> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
        && !parent.exists()
    {
        return Ok(None);
    }
    let _lock = lock_sidecar(path)?;
    read_bounded_text_locked(path)
}

/// Reads the record while the caller already holds the sidecar lock.
fn read_bounded_text_locked(path: &Path) -> std::io::Result<Option<String>> {
    let file = match fs::File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let mut bytes = Vec::new();
    file.take((MAX_SAVED_SERVERS_BYTES + 1) as u64)
        .read_to_end(&mut bytes)?;
    if bytes.len() > MAX_SAVED_SERVERS_BYTES {
        return Err(std::io::Error::new(
            ErrorKind::InvalidData,
            "saved server list is too large",
        ));
    }
    String::from_utf8(bytes)
        .map(Some)
        .map_err(|_| std::io::Error::new(ErrorKind::InvalidData, "saved server list is not UTF-8"))
}

/// Preserve malformed or unsupported data for recovery instead of overwriting it.
fn move_corrupt_aside(path: &Path) -> std::io::Result<PathBuf> {
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs());
    let stem = path
        .file_stem()
        .and_then(|name| name.to_str())
        .unwrap_or("servers");
    let extension = path
        .extension()
        .and_then(|name| name.to_str())
        .unwrap_or("json");
    let aside = path.with_file_name(format!(
        "{stem}.corrupt-{timestamp}-{}.{}",
        Uuid::new_v4().simple(),
        extension
    ));
    fs::rename(path, &aside)?;
    Ok(aside)
}

#[cfg(test)]
mod tests {
    use super::{AcknowledgeOutcome, SavedServers};
    use kattri_client_core::servers::{ServerEntry, ServerId, ServerList};
    use std::path::PathBuf;
    use uuid::Uuid;

    fn temp_file() -> PathBuf {
        std::env::temp_dir()
            .join(format!("kattri-saved-servers-{}", Uuid::new_v4()))
            .join("servers.json")
    }

    #[test]
    fn a_new_server_is_saved_once_and_read_back() {
        let path = temp_file();
        let mut saved = SavedServers::open(Some(path.clone()));
        assert!(saved.entries().is_empty());
        saved
            .remember("Living room", "http://10.0.0.10:8096", false)
            .expect("first save succeeds");
        saved
            .remember("Living room", "http://10.0.0.10:8096/", false)
            .expect("repeat save is accepted");
        assert_eq!(saved.entries().len(), 1);

        saved.wait_for_ack_writes();
        let reopened = SavedServers::open(Some(path.clone()));
        assert_eq!(reopened.entries().len(), 1);
        assert_eq!(reopened.entries()[0].display_name(), "Living room");
        assert!(reopened.notice().is_none());
        if let Some(dir) = path.parent() {
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    #[test]
    fn a_missing_folder_reports_an_error_without_changing_the_list() {
        let mut saved = SavedServers::open(None);
        assert!(saved.entries().is_empty());
        assert!(
            saved
                .remember("Lab", "http://10.0.0.5:8096", false)
                .is_err()
        );
        assert!(saved.entries().is_empty());
        assert!(
            saved
                .remember("Lab", "http://10.0.0.5:8096", false)
                .is_err()
        );
    }

    #[test]
    fn a_public_plain_http_address_is_refused() {
        let mut saved = SavedServers::open(None);
        assert!(
            saved
                .remember("Public", "http://example.com", false)
                .is_err()
        );
        assert!(saved.entries().is_empty());
    }

    #[test]
    fn a_corrupt_file_is_moved_aside_and_not_overwritten() {
        let path = temp_file();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("create test directory");
        }
        std::fs::write(&path, b"not a server list").expect("write corrupt fixture");

        let saved = SavedServers::open(Some(path.clone()));

        assert!(saved.entries().is_empty());
        assert!(
            saved
                .notice()
                .is_some_and(|notice| notice.contains("copy was kept aside"))
        );
        assert!(!path.exists());
        let aside = std::fs::read_dir(path.parent().expect("test path has a parent"))
            .expect("read test directory")
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .find(|candidate| {
                candidate
                    .file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| {
                        name.starts_with("servers.corrupt-") && name.ends_with(".json")
                    })
            })
            .expect("corrupt file is preserved with a timestamped name");
        assert_eq!(
            std::fs::read(aside).expect("read preserved fixture"),
            b"not a server list"
        );
        if let Some(dir) = path.parent() {
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    #[test]
    fn stale_legacy_temp_path_does_not_block_a_server_save() {
        let path = temp_file();
        let parent = path.parent().expect("test path has a parent");
        std::fs::create_dir_all(parent).expect("create test directory");
        let legacy_temp = path.with_extension("json.tmp");
        std::fs::create_dir(&legacy_temp).expect("seed stale legacy temp directory");

        let mut saved = SavedServers::open(Some(path.clone()));
        saved
            .remember("Living room", "http://10.0.0.10:8096", false)
            .expect("stale legacy temp must not block the atomic save");
        assert_eq!(saved.entries().len(), 1);
        saved.wait_for_ack_writes();
        assert_eq!(
            SavedServers::open(Some(path.clone())).entries().len(),
            1,
            "saved server list must be readable back"
        );
        let _ = std::fs::remove_dir_all(parent);
    }

    #[test]
    fn an_acknowledgment_is_per_server_profile_and_exact_version() {
        let path = temp_file();
        let mut saved = SavedServers::open(Some(path.clone()));
        saved
            .remember("Living room", "http://10.0.0.10:8096", false)
            .expect("remember first server");
        saved
            .remember("Office", "http://10.0.0.11:8096", false)
            .expect("remember second server");

        assert_eq!(
            saved.acknowledge("http://10.0.0.10:8096", "kids", Some("12.5.0")),
            AcknowledgeOutcome::Queued
        );
        saved.wait_for_ack_writes();
        assert!(saved.acknowledged("http://10.0.0.10:8096", "kids", Some("12.5.0")));
        // The same version spelled differently is the same version.
        assert!(saved.acknowledged("http://10.0.0.10:8096/", "kids", Some("12.5.0.0+build")));
        // A changed version, another profile and another server all warn again.
        assert!(!saved.acknowledged("http://10.0.0.10:8096", "kids", Some("12.5.1")));
        assert!(!saved.acknowledged("http://10.0.0.10:8096", "default", Some("12.5.0")));
        assert!(!saved.acknowledged("http://10.0.0.11:8096", "kids", Some("12.5.0")));
        // An unreadable version is never suppressed by a stored readable one.
        assert!(!saved.acknowledged("http://10.0.0.10:8096", "kids", Some("dev")));
        assert!(!saved.acknowledged("http://10.0.0.10:8096", "kids", None));

        // Restart: the acknowledgment is read back from the record.
        let reopened = SavedServers::open(Some(path.clone()));
        assert!(reopened.acknowledged("http://10.0.0.10:8096", "kids", Some("12.5.0")));
        assert!(!reopened.acknowledged("http://10.0.0.10:8096", "kids", Some("12.6.0")));
        assert_eq!(reopened.entries().len(), 2, "both connections survive");
        if let Some(dir) = path.parent() {
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    #[test]
    fn an_unreadable_version_is_remembered_only_for_this_run() {
        let path = temp_file();
        let mut saved = SavedServers::open(Some(path.clone()));
        saved
            .remember("Living room", "http://10.0.0.10:8096", false)
            .expect("remember server");

        assert_eq!(
            saved.acknowledge("http://10.0.0.10:8096", "default", None),
            AcknowledgeOutcome::SessionOnly
        );
        assert!(saved.acknowledged("http://10.0.0.10:8096", "default", None));
        assert!(!saved.acknowledged("http://10.0.0.10:8096", "default", Some("dev")));
        assert!(!saved.acknowledged("http://10.0.0.10:8096", "kids", None));
        assert!(!saved.acknowledged("http://10.0.0.11:8096", "default", None));

        assert_eq!(
            saved.acknowledge("http://10.0.0.10:8096", "default", Some("dev")),
            AcknowledgeOutcome::SessionOnly
        );
        assert!(saved.acknowledged("http://10.0.0.10:8096", "default", Some("dev")));
        assert!(
            !saved.acknowledged("http://10.0.0.10:8096", "default", Some("other")),
            "the exact reported text is the only key"
        );

        // Nothing was written, so a restart warns again.
        saved.wait_for_ack_writes();
        let reopened = SavedServers::open(Some(path.clone()));
        assert!(!reopened.acknowledged("http://10.0.0.10:8096", "default", None));
        assert!(!reopened.acknowledged("http://10.0.0.10:8096", "default", Some("dev")));
        if let Some(dir) = path.parent() {
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    #[test]
    fn an_acknowledgment_before_sign_in_is_applied_when_the_server_is_saved() {
        let path = temp_file();
        let mut saved = SavedServers::open(Some(path.clone()));
        assert_eq!(
            saved.acknowledge("http://10.0.0.10:8096", "default", Some("12.5.0")),
            AcknowledgeOutcome::Deferred
        );
        assert!(
            saved.acknowledged("http://10.0.0.10:8096", "default", Some("12.5.0")),
            "the choice holds while the sign-in is in progress"
        );

        saved
            .remember("Living room", "http://10.0.0.10:8096", false)
            .expect("sign-in saves the server");
        saved.wait_for_ack_writes();
        let reopened = SavedServers::open(Some(path.clone()));
        assert!(reopened.acknowledged("http://10.0.0.10:8096", "default", Some("12.5.0")));
        assert!(
            !reopened.acknowledged("http://10.0.0.10:8096", "default", Some("12.5.1")),
            "a later version still warns"
        );
        if let Some(dir) = path.parent() {
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    #[test]
    fn late_save_does_not_clear_a_different_pending_choice() {
        let mut saved = SavedServers::open(None);
        let previous = super::AckWrite {
            base_url: "https://a.example/".into(),
            profile: "default".into(),
            version: "12.5.0".into(),
        };
        for current in [
            super::AckWrite {
                base_url: "https://b.example/".into(),
                ..previous.clone()
            },
            super::AckWrite {
                profile: "kids".into(),
                ..previous.clone()
            },
            super::AckWrite {
                version: "12.6.0".into(),
                ..previous.clone()
            },
            previous.clone(),
        ] {
            saved.pending_ack = Some(current.clone());
            saved.settle(super::RecordOutcome {
                seq: 1,
                list: None,
                result: super::RecordResult::Saved {
                    pending: Some(previous.clone()),
                    result: Ok(()),
                },
            });
            assert_eq!(saved.pending_ack, (current != previous).then_some(current));
        }
    }

    #[test]
    fn cancelling_drops_only_the_unsaved_choice() {
        let path = temp_file();
        let mut saved = SavedServers::open(Some(path.clone()));
        saved
            .remember("Living room", "http://10.0.0.10:8096", false)
            .expect("remember server");
        assert_eq!(
            saved.acknowledge("http://10.0.0.10:8096", "default", Some("12.5.0")),
            AcknowledgeOutcome::Queued
        );
        saved.wait_for_ack_writes();
        assert_eq!(
            saved.acknowledge("http://10.0.0.20:8096", "default", Some("12.5.0")),
            AcknowledgeOutcome::Deferred
        );
        saved.cancel_pending_ack();
        assert!(
            !saved.acknowledged("http://10.0.0.20:8096", "default", Some("12.5.0")),
            "leaving the server drops the unsaved choice"
        );
        assert!(
            saved.acknowledged("http://10.0.0.10:8096", "default", Some("12.5.0")),
            "a saved acknowledgment is not cancelled"
        );

        // A new unsaved server replaces the old pending choice.
        saved.acknowledge("http://10.0.0.20:8096", "default", Some("12.5.0"));
        saved.acknowledge("http://10.0.0.30:8096", "default", Some("12.5.0"));
        assert!(!saved.acknowledged("http://10.0.0.20:8096", "default", Some("12.5.0")));
        assert!(saved.acknowledged("http://10.0.0.30:8096", "default", Some("12.5.0")));
        if let Some(dir) = path.parent() {
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    #[test]
    fn a_write_failure_keeps_the_warning_and_reports_it() {
        let path = temp_file();
        let mut saved = SavedServers::open(Some(path.clone()));
        saved
            .remember("Living room", "http://10.0.0.10:8096", false)
            .expect("remember server");
        saved.wait_for_ack_writes();
        saved.fail_next_persist_for_test();
        assert_eq!(
            saved.acknowledge("http://10.0.0.10:8096", "default", Some("12.5.0")),
            AcknowledgeOutcome::Queued
        );
        saved.wait_for_ack_writes();
        assert!(
            !saved.acknowledged("http://10.0.0.10:8096", "default", Some("12.5.0")),
            "a failed write must not suppress the warning in memory"
        );
        assert!(saved.ack_notice().is_some());

        assert_eq!(
            saved.acknowledge("http://10.0.0.10:8096", "default", Some("12.5.0")),
            AcknowledgeOutcome::Queued
        );
        saved.wait_for_ack_writes();
        assert!(saved.acknowledged("http://10.0.0.10:8096", "default", Some("12.5.0")));
        assert!(saved.ack_notice().is_none(), "a retry clears the notice");
        if let Some(dir) = path.parent() {
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    #[test]
    fn a_real_write_failure_keeps_the_previous_record() {
        let path = temp_file();
        let mut saved = SavedServers::open(Some(path.clone()));
        saved
            .remember("Living room", "http://10.0.0.10:8096", false)
            .expect("remember server");
        saved.wait_for_ack_writes();
        // A record the writer cannot decode must be kept, never overwritten.
        let broken = b"not a server list";
        std::fs::write(&path, broken).expect("corrupt the record");
        assert_eq!(
            saved.acknowledge("http://10.0.0.10:8096", "default", Some("12.5.0")),
            AcknowledgeOutcome::Queued
        );
        saved.wait_for_ack_writes();
        assert!(!saved.acknowledged("http://10.0.0.10:8096", "default", Some("12.5.0")));
        assert!(saved.ack_notice().is_some(), "the failure is reported");
        assert_eq!(
            std::fs::read(&path).expect("the record is still there"),
            broken,
            "an unreadable record is preserved for recovery"
        );
        if let Some(dir) = path.parent() {
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    #[test]
    fn acknowledging_does_not_block_on_the_record_lock() {
        let path = temp_file();
        let mut saved = SavedServers::open(Some(path.clone()));
        saved
            .remember("Living room", "http://10.0.0.10:8096", false)
            .expect("remember server");
        saved.wait_for_ack_writes();
        let lock = super::lock_sidecar(&path).expect("hold the record lock");
        let started = std::time::Instant::now();
        assert_eq!(
            saved.acknowledge("http://10.0.0.10:8096", "default", Some("12.5.0")),
            AcknowledgeOutcome::Queued,
            "the click only queues; it never waits for the file"
        );
        let elapsed = started.elapsed();
        assert!(
            elapsed < std::time::Duration::from_secs(1),
            "the UI thread is not blocked, took {elapsed:?}"
        );
        assert!(
            saved.acknowledged("http://10.0.0.10:8096", "default", Some("12.5.0")),
            "a queued choice counts while it is written"
        );
        drop(lock);
        saved.wait_for_ack_writes();
        assert!(saved.acknowledged("http://10.0.0.10:8096", "default", Some("12.5.0")));
        let reopened = SavedServers::open(Some(path.clone()));
        assert!(reopened.acknowledged("http://10.0.0.10:8096", "default", Some("12.5.0")));
        if let Some(dir) = path.parent() {
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    #[test]
    fn shutdown_flushes_a_queued_acknowledgment() {
        let path = temp_file();
        {
            let mut saved = SavedServers::open(Some(path.clone()));
            saved
                .remember("Living room", "http://10.0.0.10:8096", false)
                .expect("remember server");
            assert_eq!(
                saved.acknowledge("http://10.0.0.10:8096", "default", Some("12.5.0")),
                AcknowledgeOutcome::Queued
            );
            // Dropping the store joins the writer after its last queued write.
        }
        let reopened = SavedServers::open(Some(path.clone()));
        assert!(reopened.acknowledged("http://10.0.0.10:8096", "default", Some("12.5.0")));
        if let Some(dir) = path.parent() {
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    #[test]
    fn shutdown_is_bounded_while_the_record_lock_is_held() {
        let path = temp_file();
        let mut saved = SavedServers::open(Some(path.clone()));
        saved
            .remember("Living room", "http://10.0.0.10:8096", false)
            .expect("remember server");
        saved.wait_for_ack_writes();
        let lock = super::lock_sidecar(&path).expect("hold the record lock");
        assert_eq!(
            saved.acknowledge("http://10.0.0.10:8096", "default", Some("12.5.0")),
            AcknowledgeOutcome::Queued
        );
        let started = std::time::Instant::now();
        drop(saved);
        let elapsed = started.elapsed();
        assert!(
            elapsed < std::time::Duration::from_secs(5),
            "a blocked write cannot hang shutdown, took {elapsed:?}"
        );
        drop(lock);
        // The detached writer finishes on its own; wait for its lock before
        // removing the folder.
        let _writer_done = super::lock_sidecar(&path).expect("writer released the lock");
        if let Some(dir) = path.parent() {
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    #[test]
    fn a_queued_acknowledgment_survives_a_later_server_save() {
        let path = temp_file();
        let mut saved = SavedServers::open(Some(path.clone()));
        saved
            .remember("Living room", "http://10.0.0.10:8096", false)
            .expect("remember first server");
        assert_eq!(
            saved.acknowledge("http://10.0.0.10:8096", "default", Some("12.5.0")),
            AcknowledgeOutcome::Queued
        );
        // The save is queued behind the acknowledgment, so its older snapshot
        // cannot drop it.
        saved
            .remember("Office", "http://10.0.0.11:8096", false)
            .expect("remember second server");
        saved.wait_for_ack_writes();
        let reopened = SavedServers::open(Some(path.clone()));
        assert_eq!(reopened.entries().len(), 2, "both servers survive");
        assert!(
            reopened.acknowledged("http://10.0.0.10:8096", "default", Some("12.5.0")),
            "the queued acknowledgment survives the later save"
        );
        if let Some(dir) = path.parent() {
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    #[test]
    fn an_old_record_without_acknowledgments_still_loads() {
        let path = temp_file();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("create test directory");
        }
        std::fs::write(
            &path,
            b"{\"version\":1,\"default_id\":\"11111111-2222-4333-8444-555555555555\",\"servers\":[{\"id\":\"11111111-2222-4333-8444-555555555555\",\"display_name\":\"Home\",\"base_url\":\"https://a.example\",\"allow_insecure_remote_http\":false}]}",
        )
        .expect("write old record");
        let saved = SavedServers::open(Some(path.clone()));
        assert_eq!(saved.entries().len(), 1, "the connection is preserved");
        assert!(!saved.acknowledged("https://a.example", "default", Some("12.5.0")));
        assert!(saved.notice().is_none());
        if let Some(dir) = path.parent() {
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    #[test]
    fn malformed_acknowledgment_data_keeps_the_saved_server() {
        let path = temp_file();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("create test directory");
        }
        std::fs::write(
            &path,
            b"{\"version\":1,\"default_id\":\"11111111-2222-4333-8444-555555555555\",\"servers\":[{\"id\":\"11111111-2222-4333-8444-555555555555\",\"display_name\":\"Home\",\"base_url\":\"https://a.example\",\"allow_insecure_remote_http\":false,\"compat_acknowledgments\":[{\"profile\":\"default\",\"version\":7}]}]}",
        )
        .expect("write record with bad acknowledgment");
        let saved = SavedServers::open(Some(path.clone()));
        assert_eq!(saved.entries().len(), 1, "the connection is preserved");
        assert!(saved.notice().is_none(), "bad acks are not corruption");
        assert!(!saved.acknowledged("https://a.example", "default", Some("12.5.0")));
        if let Some(dir) = path.parent() {
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    #[test]
    fn an_oversized_unreadable_version_is_not_retained() {
        let path = temp_file();
        let mut saved = SavedServers::open(Some(path.clone()));
        saved
            .remember("Living room", "http://10.0.0.10:8096", false)
            .expect("remember server");
        let huge = "9".repeat(1024 * 1024);
        assert_eq!(
            saved.acknowledge("http://10.0.0.10:8096", "default", Some(&huge)),
            AcknowledgeOutcome::Refused,
            "server-controlled version text above the bound is not kept"
        );
        assert!(
            !saved.acknowledged("http://10.0.0.10:8096", "default", Some(&huge)),
            "nothing is remembered for oversized text"
        );
        assert!(
            saved.ack_notice().is_some(),
            "the refusal is explained beside the warning"
        );
        saved.wait_for_ack_writes();
        if let Some(dir) = path.parent() {
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    #[test]
    fn saving_and_removal_do_not_block_on_the_record_lock() {
        let path = temp_file();
        let mut saved = SavedServers::open(Some(path.clone()));
        saved
            .remember("Living room", "http://10.0.0.10:8096", false)
            .expect("remember server");
        saved.wait_for_ack_writes();

        let lock = super::lock_sidecar(&path).expect("hold the record lock");
        let started = std::time::Instant::now();
        assert_eq!(
            saved.acknowledge("http://10.0.0.10:8096", "default", Some("12.5.0")),
            AcknowledgeOutcome::Queued
        );
        saved
            .remember("Office", "http://10.0.0.11:8096", false)
            .expect("a save is queued");
        saved
            .set_fallback_url("http://10.0.0.10:8096", Some("https://fallback.example"))
            .expect("a fallback change is queued");
        saved
            .remove("http://10.0.0.11:8096")
            .expect("a removal is queued");
        let elapsed = started.elapsed();
        println!("AFTER: ack + save + fallback + removal with a held lock returned in {elapsed:?}");
        assert!(
            elapsed < std::time::Duration::from_secs(1),
            "the app thread never waits for the record lock, took {elapsed:?}"
        );

        // The display already reflects every queued change.
        assert!(saved.acknowledged("http://10.0.0.10:8096", "default", Some("12.5.0")));
        assert_eq!(
            saved.fallback_url_for("http://10.0.0.10:8096"),
            Some("https://fallback.example")
        );
        assert_eq!(
            saved.entries().len(),
            1,
            "the removed server is gone at once"
        );

        drop(lock);
        saved.wait_for_ack_writes();

        let reopened = SavedServers::open(Some(path.clone()));
        assert_eq!(reopened.entries().len(), 1);
        assert!(reopened.acknowledged("http://10.0.0.10:8096", "default", Some("12.5.0")));
        assert_eq!(
            reopened.fallback_url_for("http://10.0.0.10:8096"),
            Some("https://fallback.example")
        );
        if let Some(dir) = path.parent() {
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    #[test]
    fn two_acknowledgments_for_different_servers_both_persist() {
        let path = temp_file();
        let mut saved = SavedServers::open(Some(path.clone()));
        saved
            .remember("Living room", "http://10.0.0.10:8096", false)
            .expect("remember first server");
        saved
            .remember("Office", "http://10.0.0.11:8096", false)
            .expect("remember second server");
        saved.wait_for_ack_writes();

        let lock = super::lock_sidecar(&path).expect("hold the record lock");
        assert_eq!(
            saved.acknowledge("http://10.0.0.10:8096", "default", Some("12.5.0")),
            AcknowledgeOutcome::Queued
        );
        assert_eq!(
            saved.acknowledge("http://10.0.0.11:8096", "default", Some("12.5.0")),
            AcknowledgeOutcome::Queued
        );
        drop(lock);
        saved.wait_for_ack_writes();

        let reopened = SavedServers::open(Some(path.clone()));
        assert!(reopened.acknowledged("http://10.0.0.10:8096", "default", Some("12.5.0")));
        assert!(
            reopened.acknowledged("http://10.0.0.11:8096", "default", Some("12.5.0")),
            "the second queued choice must not replace the first"
        );
        if let Some(dir) = path.parent() {
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    #[test]
    fn a_later_acknowledgment_replaces_the_earlier_one() {
        let path = temp_file();
        let mut saved = SavedServers::open(Some(path.clone()));
        saved
            .remember("Living room", "http://10.0.0.10:8096", false)
            .expect("remember server");
        saved.wait_for_ack_writes();

        let lock = super::lock_sidecar(&path).expect("hold the record lock");
        saved.acknowledge("http://10.0.0.10:8096", "default", Some("12.5.0"));
        saved.acknowledge("http://10.0.0.10:8096", "default", Some("12.6.0"));
        assert!(
            !saved.acknowledged("http://10.0.0.10:8096", "default", Some("12.5.0")),
            "the newest queued choice is the one shown"
        );
        assert!(saved.acknowledged("http://10.0.0.10:8096", "default", Some("12.6.0")));
        drop(lock);
        saved.wait_for_ack_writes();

        let reopened = SavedServers::open(Some(path.clone()));
        assert!(reopened.acknowledged("http://10.0.0.10:8096", "default", Some("12.6.0")));
        assert!(!reopened.acknowledged("http://10.0.0.10:8096", "default", Some("12.5.0")));
        if let Some(dir) = path.parent() {
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    #[test]
    fn a_queued_save_keeps_another_process_update() {
        let path = temp_file();
        let mut saved = SavedServers::open(Some(path.clone()));
        saved
            .remember("Living room", "http://10.0.0.10:8096", false)
            .expect("remember server");
        saved.wait_for_ack_writes();

        let lock = super::lock_sidecar(&path).expect("hold the record lock");
        saved
            .remember("Office", "http://10.0.0.11:8096", false)
            .expect("the save is queued");

        // Another process updates the record while the writer is blocked.
        let text = std::fs::read_to_string(&path).expect("read the record");
        let mut other = ServerList::decode(&text).expect("decode the record");
        let id = ServerId::parse(&Uuid::new_v4().hyphenated().to_string()).expect("server id");
        other
            .add(ServerEntry::new(id, "Attic", "http://10.0.0.12:8096", false).expect("entry"))
            .expect("add the other process entry");
        kattri_settings::profile::write_atomic(&path, other.encode().as_bytes())
            .expect("other process writes");
        drop(lock);

        saved.wait_for_ack_writes();
        let urls = saved
            .entries()
            .iter()
            .map(|entry| entry.base_url().to_owned())
            .collect::<Vec<_>>();
        assert!(
            urls.contains(&"http://10.0.0.12:8096".to_owned()),
            "the other process update is not overwritten: {urls:?}"
        );
        assert!(
            urls.contains(&"http://10.0.0.11:8096".to_owned()),
            "the queued save is applied: {urls:?}"
        );
        let reopened = SavedServers::open(Some(path.clone()));
        assert_eq!(reopened.entries().len(), 3);
        if let Some(dir) = path.parent() {
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    #[test]
    fn a_failed_save_restores_the_optimistic_entry_and_reports_it() {
        let path = temp_file();
        let mut saved = SavedServers::open(Some(path.clone()));
        saved
            .remember("Living room", "http://10.0.0.10:8096", false)
            .expect("remember server");
        saved.wait_for_ack_writes();
        saved.fail_next_persist_for_test();
        saved
            .remember("Office", "http://10.0.0.11:8096", false)
            .expect("the change is queued");
        assert_eq!(saved.entries().len(), 2, "the queued save is shown at once");
        saved.wait_for_ack_writes();
        assert_eq!(saved.entries().len(), 1, "a failed save is rolled back");
        assert!(saved.notice().is_some(), "the failure is reported");
        let reopened = SavedServers::open(Some(path.clone()));
        assert_eq!(reopened.entries().len(), 1);
        if let Some(dir) = path.parent() {
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    #[test]
    fn removing_a_server_keeps_the_default_valid() {
        let path = temp_file();
        let mut saved = SavedServers::open(Some(path.clone()));
        saved
            .remember("Living room", "http://10.0.0.10:8096", false)
            .expect("remember first server");
        saved
            .remember("Office", "http://10.0.0.11:8096", false)
            .expect("remember second server");
        saved.wait_for_ack_writes();
        saved
            .remove("http://10.0.0.10:8096")
            .expect("remove the default server");
        assert_eq!(
            saved
                .resume_candidate()
                .map(|entry| entry.base_url().to_owned()),
            Some("http://10.0.0.11:8096".to_owned()),
            "the first remaining server becomes the default"
        );
        saved.wait_for_ack_writes();
        let reopened = SavedServers::open(Some(path.clone()));
        assert_eq!(reopened.entries().len(), 1);
        assert_eq!(
            reopened
                .resume_candidate()
                .map(|entry| entry.base_url().to_owned()),
            Some("http://10.0.0.11:8096".to_owned())
        );
        if let Some(dir) = path.parent() {
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    #[test]
    fn a_server_rename_shows_at_once_and_persists() {
        let path = temp_file();
        let mut saved = SavedServers::open(Some(path.clone()));
        saved
            .remember("Living room", "http://10.0.0.10:8096", false)
            .expect("remember server");
        saved.wait_for_ack_writes();

        let lock = super::lock_sidecar(&path).expect("hold the record lock");
        saved
            .rename("http://10.0.0.10:8096/", "Cinema")
            .expect("the rename is queued");
        assert_eq!(
            saved.entries()[0].display_name(),
            "Cinema",
            "the row updates without waiting for the file"
        );
        drop(lock);
        saved.wait_for_ack_writes();

        let reopened = SavedServers::open(Some(path.clone()));
        assert_eq!(reopened.entries().len(), 1);
        assert_eq!(reopened.entries()[0].display_name(), "Cinema");
        if let Some(dir) = path.parent() {
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    #[test]
    fn a_server_rename_is_validated_and_needs_a_saved_server() {
        let path = temp_file();
        let mut saved = SavedServers::open(Some(path.clone()));
        saved
            .remember("Living room", "http://10.0.0.10:8096", false)
            .expect("remember server");
        saved.wait_for_ack_writes();

        assert!(
            saved.rename("http://10.0.0.99:8096", "Other").is_err(),
            "an absent server is refused"
        );
        assert!(
            saved.rename("http://10.0.0.10:8096", "   ").is_err(),
            "a blank name is refused"
        );
        assert!(
            saved.rename("http://10.0.0.10:8096", "bad\tname").is_err(),
            "a control character is refused"
        );
        assert_eq!(saved.entries()[0].display_name(), "Living room");
        assert_eq!(
            saved.rename("http://10.0.0.10:8096", "Living room"),
            Ok(()),
            "an unchanged name is accepted without a write"
        );
        saved.wait_for_ack_writes();
        if let Some(dir) = path.parent() {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}
