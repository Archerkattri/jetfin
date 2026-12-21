//! Worker-side reconciliation for the durable played-offline outbox.
//!
//! Boundary: the offline playback UI records an edit and renders the returned
//! state; this module owns the profile-local file and the server conversation.
//! It contains no egui types, so it can be exercised without the UI crate.
//!
//! Each reconciliation activates one `(server, user, profile)` scope. A read of
//! server truth comes before any mutation, so reconnecting never posts an edit
//! the server already has. Replies are tied to the activation that issued them:
//! a reply for an older profile or connection is ignored, and a success for an
//! older edit cannot remove a newer edit recorded while it was in flight.
//!
//! A record and a reconcile can run in different worker lanes at the same time,
//! and a second app instance can open the same profile file. Every commit goes
//! through the store's sibling lock and three-way rebase, so one session's save
//! never drops another writer's edit. The lock is never held over HTTP.

use std::path::PathBuf;

use jellyfin_api::{ApiError, JellyfinClient, Session};
use kattri_client_core::played_offline::{
    CommittedEdit, OutboxError, OutboxScope, PlayedEdit, PlayedOfflineOutbox, ReadReply,
    ReconcileAction, RecordOutcome, SendReply,
};
use kattri_client_core::played_offline_store::{self, LoadOutcome, MovedAside, StoreError};

/// Bound on server round trips in one reconnect pass. The rest stays durable
/// and is picked up by the next pass. A short pass keeps playback reports from
/// waiting behind the outbox in the shared Report lane.
pub(crate) const MAX_ACTIONS_PER_RECONNECT: usize = 16;

/// What one reconciliation pass did. It holds no server text beyond item IDs.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ReconcileSummary {
    /// Edits the server confirmed, in completion order.
    pub applied: Vec<CommittedEdit>,
    pub reads: usize,
    pub mutations: usize,
    /// Entries left in the active partition.
    pub remaining: usize,
    /// Entries left in other partitions (other profiles or servers).
    pub other_pending: usize,
    /// Entries skipped for the rest of this pass after an unknown reply.
    pub blocked: usize,
    /// A corrupt file that was preserved aside when the session opened.
    pub moved_aside: Option<String>,
}

/// Failure of a record or reconcile command. Messages are safe to show.
#[derive(Debug)]
pub enum WorkerOutboxError {
    NotSignedIn,
    ScopeMismatch,
    Outbox(OutboxError),
    Store(StoreError),
    Api(ApiError),
}

impl std::fmt::Display for WorkerOutboxError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotSignedIn => {
                formatter.write_str("sign in to the server before using the played outbox")
            }
            Self::ScopeMismatch => formatter.write_str(
                "the offline edit belongs to a different server or user than the current sign-in",
            ),
            Self::Outbox(error) => write!(formatter, "{error}"),
            Self::Store(error) => write!(formatter, "{error}"),
            Self::Api(error) => write!(formatter, "{error}"),
        }
    }
}

impl std::error::Error for WorkerOutboxError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::NotSignedIn | Self::ScopeMismatch => None,
            Self::Outbox(error) => Some(error),
            Self::Store(error) => Some(error),
            Self::Api(error) => Some(error),
        }
    }
}

impl From<OutboxError> for WorkerOutboxError {
    fn from(error: OutboxError) -> Self {
        Self::Outbox(error)
    }
}

impl From<StoreError> for WorkerOutboxError {
    fn from(error: StoreError) -> Self {
        Self::Store(error)
    }
}

/// Safe text for a record that was quarantined: where it was kept and why.
fn moved_aside_notice(report: &MovedAside) -> String {
    format!(
        "a previous played outbox was kept at {}: {}",
        report.moved_to.display(),
        report.reason
    )
}

/// One open profile partition: its file, active scope and in-memory model.
pub struct OutboxSession {
    path: PathBuf,
    scope: OutboxScope,
    /// Last snapshot this session committed (or loaded): the merge base.
    base: PlayedOfflineOutbox,
    outbox: PlayedOfflineOutbox,
    moved_aside: Option<String>,
}

impl OutboxSession {
    /// Open the file and activate `scope`.
    ///
    /// A file that does not decode (including one with a legacy server key) is
    /// moved aside with its bytes by the store; the path is reported, never
    /// deleted.
    pub fn open(path: impl Into<PathBuf>, scope: OutboxScope) -> Result<Self, WorkerOutboxError> {
        let path = path.into();
        let (outbox, moved_aside) = match played_offline_store::load(&path)? {
            LoadOutcome::Missing => (PlayedOfflineOutbox::new(), None),
            LoadOutcome::Loaded(outbox) => (outbox, None),
            LoadOutcome::MovedAside(report) => (
                PlayedOfflineOutbox::new(),
                Some(moved_aside_notice(&report)),
            ),
        };
        let mut session = Self {
            path,
            scope,
            base: outbox.clone(),
            outbox,
            moved_aside,
        };
        session.outbox.activate(session.scope.clone());
        Ok(session)
    }

    /// The preserved-aside notice, once.
    pub fn take_moved_aside(&mut self) -> Option<String> {
        self.moved_aside.take()
    }

    /// Record an edit durably before any server attempt.
    pub fn record(
        &mut self,
        item_id: &str,
        edit: PlayedEdit,
    ) -> Result<RecordOutcome, WorkerOutboxError> {
        let outcome = self.outbox.record(item_id, edit)?;
        if matches!(outcome, RecordOutcome::Recorded { .. }) {
            self.commit()?;
        }
        Ok(outcome)
    }

    /// Reconcile up to `max_actions` reads/mutations for the active scope.
    ///
    /// A network or API failure stops the pass and is returned after the entry
    /// is kept on disk. The next reconnect starts a new activation, which
    /// clears the per-pass block and re-reads server truth.
    pub async fn reconcile(
        &mut self,
        client: &JellyfinClient,
        session: &Session,
        max_actions: usize,
    ) -> Result<ReconcileSummary, WorkerOutboxError> {
        self.outbox.activate(self.scope.clone());
        let mut summary = ReconcileSummary::default();
        for _ in 0..max_actions {
            let Some(action) = self.outbox.begin() else {
                break;
            };
            match action {
                ReconcileAction::Read { ticket, item_id } => {
                    summary.reads += 1;
                    match client.get_item(session, &item_id).await {
                        Ok(item) => {
                            let Some(played) = item.user_data.and_then(|data| data.played) else {
                                // No usable truth: leave the edit for a later pass
                                // instead of guessing and posting a duplicate.
                                self.outbox.defer_read(ticket);
                                self.commit()?;
                                break;
                            };
                            if let ReadReply::AlreadySatisfied(edit) =
                                self.outbox.complete_read(ticket, played)
                            {
                                summary.applied.push(edit);
                            }
                        }
                        Err(error) => {
                            self.outbox.defer_read(ticket);
                            self.commit()?;
                            return Err(WorkerOutboxError::Api(error));
                        }
                    }
                }
                ReconcileAction::Send {
                    ticket,
                    item_id,
                    played,
                } => {
                    summary.mutations += 1;
                    match client.set_played(session, &item_id, played).await {
                        Ok(data) => match data.played {
                            Some(server_played) => {
                                if let SendReply::Committed(edit) =
                                    self.outbox.complete_send(ticket, server_played)
                                {
                                    summary.applied.push(edit);
                                }
                            }
                            None => {
                                // A 200 without the watched flag is not proof the
                                // mutation applied. Keep the edit and re-read.
                                self.outbox.defer_send(ticket);
                                self.commit()?;
                                break;
                            }
                        },
                        Err(error) => {
                            let retryable = error.classify().is_retryable();
                            self.outbox.fail_send(ticket, retryable);
                            self.commit()?;
                            return Err(WorkerOutboxError::Api(error));
                        }
                    }
                }
            }
            self.commit()?;
        }
        summary.remaining = self.outbox.pending();
        summary.other_pending = self.outbox.other_pending();
        summary.blocked = self.outbox.blocked();
        // Taken after the pass so a quarantine from a commit inside it is
        // reported too, not only one from the initial open.
        summary.moved_aside = self.moved_aside.take();
        Ok(summary)
    }

    /// Merge this session's changes into the file under the store lock.
    ///
    /// On failure the unacknowledged change is dropped from memory too, so a
    /// later successful commit cannot persist an edit the caller was told had
    /// failed.
    fn commit(&mut self) -> Result<(), WorkerOutboxError> {
        match played_offline_store::update(&self.path, &self.base, &self.outbox) {
            Ok(outcome) => {
                if let Some(report) = outcome.moved_aside {
                    // The file was quarantined while this session was open. Keep
                    // the notice so the next reply tells the user instead of
                    // reporting a plain success.
                    self.remember_moved_aside(&report);
                }
                self.base = outcome.outbox.clone();
                self.outbox.absorb(outcome.outbox);
                Ok(())
            }
            Err(error) => {
                self.outbox = self.base.clone();
                self.outbox.activate(self.scope.clone());
                Err(WorkerOutboxError::Store(error))
            }
        }
    }

    fn remember_moved_aside(&mut self, report: &MovedAside) {
        let notice = moved_aside_notice(report);
        self.moved_aside = Some(match self.moved_aside.take() {
            Some(existing) => format!("{existing}; {notice}"),
            None => notice,
        });
    }
}

/// Build the scope the worker uses for one profile.
/// [`OutboxScope::server_key`] stores the escaped canonical origin and
/// deployment prefix, never the raw URL.
#[allow(dead_code)] // The offline playback UI lane builds the scope at edit time.
pub(crate) fn scope_for(
    server_base_url: &str,
    server_id: Option<&str>,
    user_id: &str,
    profile: &str,
) -> Result<OutboxScope, OutboxError> {
    OutboxScope::new(
        OutboxScope::server_key(server_base_url, server_id)?,
        user_id,
        profile,
    )
}

/// Check a scope captured at edit time against the live session.
///
/// The server origin must match and the user must be the same. A server ID
/// that both sides know must match too; an unreported ID cannot disprove the
/// origin. A mismatch is refused instead of re-attributing the edit.
pub(crate) fn validate_scope(
    base_url: &str,
    server_id: Option<&str>,
    user_id: &str,
    scope: &OutboxScope,
) -> Result<(), WorkerOutboxError> {
    if scope.user_id() == user_id && scope.matches_server(base_url, server_id) {
        Ok(())
    } else {
        Err(WorkerOutboxError::ScopeMismatch)
    }
}

/// Require a signed-in client and session for a server conversation.
pub(crate) fn require_session<'a>(
    client: Option<&'a JellyfinClient>,
    session: Option<&'a Session>,
) -> Result<(&'a JellyfinClient, &'a Session), WorkerOutboxError> {
    match (client, session) {
        (Some(client), Some(session)) => Ok((client, session)),
        _ => Err(WorkerOutboxError::NotSignedIn),
    }
}

/// Check a captured scope against the live account before touching its partition.
///
/// A record and a reconcile follow the same policy: without a live session
/// (signed out) the captured scope cannot be checked, so the command is refused
/// instead of trusted. The handoff keeps the end queued, retries it with
/// backoff and revives it after the next sign-in of the same account.
pub(crate) fn authorize_scope<'a>(
    client: Option<&'a JellyfinClient>,
    session: Option<&'a Session>,
    server_id: Option<&str>,
    scope: &OutboxScope,
) -> Result<(&'a JellyfinClient, &'a Session), WorkerOutboxError> {
    let (client, session) = require_session(client, session)?;
    validate_scope(client.server_base_url(), server_id, &session.user.id, scope)?;
    Ok((client, session))
}

#[cfg(test)]
mod tests {
    use super::{
        OutboxSession, WorkerOutboxError, authorize_scope, require_session, scope_for,
        validate_scope,
    };
    use jellyfin_api::{ClientConfig, JellyfinClient};
    use kattri_client_core::played_offline::{OutboxError, PlayedEdit, ReconcileAction};
    use kattri_client_core::played_offline_store::{self, LoadOutcome};

    fn edit(played: bool) -> PlayedEdit {
        PlayedEdit::new(played, None).expect("edit")
    }

    #[test]
    fn scope_keeps_the_exact_origin_and_deployment_prefix() {
        let scope = scope_for(
            "http://127.0.0.1:8096/jellyfin",
            Some("srv-1"),
            "user-1",
            "default",
        )
        .expect("scope");
        assert_eq!(scope.server(), "v2|http|127.0.0.1|8096|/jellyfin|srv-1");
        assert_eq!(scope.user_id(), "user-1");
        assert_eq!(scope.profile(), "default");
    }

    #[test]
    fn scope_distinguishes_transport_and_makes_the_default_port_explicit() {
        let http = scope_for("http://127.0.0.1:8096", Some("srv-1"), "u", "p").expect("http");
        let https = scope_for("https://127.0.0.1:8096", Some("srv-1"), "u", "p").expect("https");
        assert_ne!(http.server(), https.server());
        assert_eq!(
            scope_for("http://127.0.0.1", Some("srv-1"), "u", "p")
                .expect("implicit")
                .server(),
            scope_for("http://127.0.0.1:80", Some("srv-1"), "u", "p")
                .expect("explicit")
                .server()
        );
    }

    #[test]
    fn scope_for_refuses_credentials_and_query_text() {
        assert_eq!(
            scope_for("https://user:pass@media.example", Some("srv-1"), "u", "p"),
            Err(OutboxError::InvalidServerAddress)
        );
        assert_eq!(
            scope_for("https://media.example?token=abc", Some("srv-1"), "u", "p"),
            Err(OutboxError::InvalidServerAddress)
        );
    }

    #[test]
    fn a_scope_mismatch_is_refused_instead_of_re_attributed() {
        let scope =
            scope_for("http://127.0.0.1:8096", Some("srv-1"), "user-1", "default").expect("scope");
        assert!(validate_scope("http://127.0.0.1:8096", Some("srv-1"), "user-1", &scope).is_ok());
        assert!(matches!(
            validate_scope("https://127.0.0.1:8096", Some("srv-1"), "user-1", &scope),
            Err(WorkerOutboxError::ScopeMismatch)
        ));
        assert!(matches!(
            validate_scope("http://127.0.0.1:8096", Some("srv-2"), "user-1", &scope),
            Err(WorkerOutboxError::ScopeMismatch)
        ));
        assert!(matches!(
            validate_scope("http://127.0.0.1:8096", Some("srv-1"), "user-2", &scope),
            Err(WorkerOutboxError::ScopeMismatch)
        ));
    }

    #[test]
    fn a_signed_out_record_is_refused_like_an_account_switch() {
        let scope =
            scope_for("http://127.0.0.1:8096", Some("srv-1"), "user-1", "default").expect("scope");
        // The captured scope cannot be checked without a live account, so the
        // record is refused instead of written on trust.
        assert!(matches!(
            authorize_scope(None, None, Some("srv-1"), &scope),
            Err(WorkerOutboxError::NotSignedIn)
        ));
        let client = JellyfinClient::new(
            ClientConfig::new(
                "http://127.0.0.1:8096",
                "Kattri test",
                "test device",
                "device-id",
                "test-version",
            )
            .expect("config"),
        )
        .expect("loopback client");
        assert!(matches!(
            authorize_scope(Some(&client), None, Some("srv-1"), &scope),
            Err(WorkerOutboxError::NotSignedIn)
        ));
    }

    #[test]
    fn a_missing_sign_in_is_refused_and_explained() {
        let error = require_session(None, None).expect_err("no session");
        assert!(matches!(error, WorkerOutboxError::NotSignedIn));
        assert_eq!(
            error.to_string(),
            "sign in to the server before using the played outbox"
        );
        assert!(std::error::Error::source(&error).is_none());
    }

    struct TestDir(std::path::PathBuf);

    impl TestDir {
        fn new(name: &str) -> Self {
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |elapsed| elapsed.as_nanos());
            let path = std::env::temp_dir().join(format!(
                "kattri-worker-played-{name}-{}-{nanos:x}",
                std::process::id()
            ));
            std::fs::create_dir_all(&path).expect("create test directory");
            Self(path)
        }

        fn file(&self, name: &str) -> std::path::PathBuf {
            self.0.join(name)
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn opening_a_legacy_outbox_moves_it_aside_and_starts_empty() {
        let dir = TestDir::new("legacy");
        let path = dir.file("outbox.json");
        let record = b"{\"version\":1,\"next_sequence\":2,\"entries\":[{\"server\":\"127.0.0.1:8096|srv-1\",\"user_id\":\"user-1\",\"profile\":\"default\",\"item_id\":\"item-1\",\"played\":true,\"sequence\":1}]}";
        std::fs::write(&path, record).expect("write legacy record");
        let scope =
            scope_for("http://127.0.0.1:8096", Some("srv-1"), "user-1", "default").expect("scope");
        let mut outbox = OutboxSession::open(path.clone(), scope).expect("open");
        assert!(outbox.take_moved_aside().is_some(), "the move is reported");
        assert!(!path.exists());
        assert_eq!(
            std::fs::read(dir.file("outbox.json.corrupt")).expect("moved-aside bytes"),
            record.to_vec(),
            "the legacy record is preserved, not deleted"
        );
    }

    #[test]
    fn two_sessions_on_one_file_keep_both_records() {
        let dir = TestDir::new("two-sessions");
        let path = dir.file("outbox.json");
        let scope =
            scope_for("http://127.0.0.1:8096", Some("srv-1"), "user-1", "default").expect("scope");
        // Both sessions load the same empty snapshot before either writes.
        let mut first = OutboxSession::open(path.clone(), scope.clone()).expect("first");
        let mut second = OutboxSession::open(path.clone(), scope.clone()).expect("second");
        first.record("item-a", edit(true)).expect("a");
        second.record("item-b", edit(true)).expect("b");
        drop(first);
        drop(second);

        let LoadOutcome::Loaded(saved) = played_offline_store::load(&path).expect("load") else {
            panic!("saved outbox loads");
        };
        assert_eq!(
            saved.pending_in(&scope),
            2,
            "the second save merges the first session's record"
        );
    }

    #[test]
    fn a_failed_commit_is_not_persisted_by_a_later_commit() {
        let dir = TestDir::new("failed-commit");
        let path = dir.file("outbox.json");
        let scope =
            scope_for("http://127.0.0.1:8096", Some("srv-1"), "user-1", "default").expect("scope");
        let mut session = OutboxSession::open(path.clone(), scope.clone()).expect("open");

        // Make the commit's lock acquisition fail deterministically. The lock
        // file is persistent, so replace it with a directory first.
        let lock_path = path.with_file_name("outbox.json.lock");
        std::fs::remove_file(&lock_path).expect("remove lock file");
        std::fs::create_dir(&lock_path).expect("lock directory");
        assert!(session.record("item-1", edit(true)).is_err());
        std::fs::remove_dir(&lock_path).expect("unblock");

        session.record("item-2", edit(true)).expect("second record");
        drop(session);

        let LoadOutcome::Loaded(mut saved) = played_offline_store::load(&path).expect("load")
        else {
            panic!("saved outbox loads");
        };
        assert_eq!(
            saved.pending_in(&scope),
            1,
            "only the acknowledged edit is durable"
        );
        saved.activate(scope);
        assert!(matches!(
            saved.begin(),
            Some(ReconcileAction::Read { item_id, .. }) if item_id == "item-2"
        ));
    }

    #[test]
    fn a_commit_that_quarantines_the_file_reports_it() {
        let dir = TestDir::new("commit-corrupt");
        let path = dir.file("outbox.json");
        let scope =
            scope_for("http://127.0.0.1:8096", Some("srv-1"), "user-1", "default").expect("scope");
        let mut session = OutboxSession::open(path.clone(), scope).expect("open");
        // Another writer (or a crash) leaves a record this build cannot decode
        // after the session opened.
        std::fs::write(&path, b"{not json").expect("write corrupt record");

        session.record("item-1", edit(true)).expect("record");
        let notice = session
            .take_moved_aside()
            .expect("the quarantine is reported, not hidden");
        assert!(notice.contains("outbox.json.corrupt"), "{notice}");
        assert_eq!(
            std::fs::read(dir.file("outbox.json.corrupt")).expect("aside bytes"),
            b"{not json".to_vec(),
            "the refused record is preserved, not deleted"
        );
        assert!(
            session.take_moved_aside().is_none(),
            "the notice is reported once"
        );
    }
}
