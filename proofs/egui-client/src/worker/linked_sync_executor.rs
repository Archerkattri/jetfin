//! FM-03 cross-server watched/favorite write executor behind a disabled
//! production gate.
//!
//! Enforces every safety precondition before a secondary-server mutation can
//! be planned or accepted:
//! - Production gate [`CROSS_SERVER_WRITES_ENABLED`] is `false` until
//!   authorized two-server runtime validation succeeds.
//! - Origin write must already be confirmed as succeeded.
//! - Explicit per-profile opt-in (`enabled == true`) is required.
//! - Target item ID must be a verified equivalent on the target server (never
//!   assumed equal to the origin item ID).
//! - Target server must have an independent authenticated session at the
//!   expected connection generation.
//! - Duplicate `(origin, target, kind, target_item_id, desired)` writes are
//!   suppressed while in flight or already succeeded.

#![allow(dead_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use kattri_client_core::linked_scope::{
    ProfileKey, ScopeTag, ScopedItemId, ServerKey, UserDataKind,
};

/// Production gate: cross-server write fan-out remains unreachable until
/// authorized two-server runtime validation succeeds.
pub(crate) const CROSS_SERVER_WRITES_ENABLED: bool = false;

/// Most target writes one dispatch may carry. Matches the linked-server bound.
pub(crate) const MAX_SYNC_TARGETS: usize = 32;
/// Attempts per target. Only an idempotent absolute-state write is retried, and
/// only when the failure proves nothing was applied (unreachable server).
pub(crate) const MAX_SYNC_ATTEMPTS_PER_TARGET: u8 = 2;
/// Longest accepted server address, in bytes. Matches the linked address bound.
pub(crate) const MAX_SYNC_URL_BYTES: usize = 2048;
/// Longest accepted saved sign-in scope, in characters.
pub(crate) const MAX_SYNC_SCOPE_CHARS: usize = 128;

/// Verified target server state for one cross-server write attempt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SyncTarget {
    pub(crate) server: ServerKey,
    /// Verified equivalent item ID on `server`. `None` skips the target
    /// because IDs are never assumed identical across servers.
    pub(crate) equivalent_item_id: Option<String>,
    pub(crate) authenticated: bool,
    pub(crate) session_generation: u64,
}

/// One planned secondary-server write operation.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct PlannedSyncWrite {
    pub(crate) origin: ServerKey,
    pub(crate) target: ServerKey,
    pub(crate) kind: UserDataKind,
    pub(crate) target_item_id: String,
    pub(crate) desired: bool,
    pub(crate) expected_generation: u64,
}

/// Why a candidate target was skipped instead of mutated.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SyncSkipReason {
    ProductionGateDisabled,
    OriginNotConfirmed,
    NotOptedIn,
    SameAsOrigin,
    MissingEquivalentItem,
    TargetNotAuthenticated,
    StaleSessionGeneration,
    DuplicateWrite,
    NoAddress,
    NotTargeted,
    Offline,
    ConnectionUnknown,
    SignInRequired,
    AlreadyInState,
    StaleSession,
    PlanLimit,
}

impl SyncSkipReason {
    /// Fixed chip text. It never includes server text.
    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::ProductionGateDisabled => "cross-server writes disabled",
            Self::OriginNotConfirmed => "origin write not confirmed",
            Self::NotOptedIn => "sync switch off",
            Self::SameAsOrigin => "same server as origin",
            Self::MissingEquivalentItem => "no verified equivalent item",
            Self::TargetNotAuthenticated => "target has no session",
            Self::StaleSessionGeneration => "target session ended",
            Self::DuplicateWrite => "duplicate",
            Self::NoAddress => "no saved address",
            Self::NotTargeted => "not a sync target",
            Self::Offline => "offline",
            Self::ConnectionUnknown => "connection unknown",
            Self::SignInRequired => "sign in required",
            Self::AlreadyInState => "already up to date",
            Self::StaleSession => "source session ended",
            Self::PlanLimit => "plan limit",
        }
    }
}

/// Result of planning one fan-out batch.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct SyncWritePlan {
    pub(crate) writes: Vec<PlannedSyncWrite>,
    pub(crate) skipped: Vec<(ServerKey, SyncSkipReason)>,
}

/// Per-target outcome summary after execution.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct SyncWriteSummary {
    pub(crate) succeeded: Vec<ServerKey>,
    pub(crate) failed: BTreeMap<ServerKey, String>,
}

/// Why one target's write did not apply. Fixed variants only: no server text,
/// URL or token is ever carried.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SyncFailure {
    /// The production gate is off; nothing was sent.
    ProductionGateDisabled,
    /// No saved token for this profile, server and origin.
    NoSavedSignIn,
    /// The saved token was refused.
    Expired,
    /// The server could not be reached.
    Unavailable,
    /// The server answered with an error.
    Refused,
    /// The address answered as another server or the reply was unusable.
    InvalidResponse,
    /// The server accepted the request but the requested value is not set.
    NotApplied,
}

impl SyncFailure {
    /// Whether another attempt is safe. Only an unreachable server proves the
    /// idempotent absolute-state write did not reach the server.
    pub(crate) const fn retryable(self) -> bool {
        matches!(self, Self::Unavailable)
    }

    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::ProductionGateDisabled => "cross-server writes are disabled",
            Self::NoSavedSignIn => "no saved sign-in",
            Self::Expired => "sign-in expired",
            Self::Unavailable => "server unreachable",
            Self::Refused => "server refused the change",
            Self::InvalidResponse => "unexpected server response",
            Self::NotApplied => "server did not apply the change",
        }
    }
}

impl fmt::Display for SyncFailure {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.label())
    }
}

/// What one target write finally did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SyncTargetResult {
    Applied,
    Failed(SyncFailure),
}

impl SyncTargetResult {
    pub(crate) fn retryable(self) -> bool {
        match self {
            Self::Applied => false,
            Self::Failed(failure) => failure.retryable(),
        }
    }

    pub(crate) fn failure(self) -> Option<SyncFailure> {
        match self {
            Self::Applied => None,
            Self::Failed(failure) => Some(failure),
        }
    }
}

/// A malformed sync target. Variants carry no user data.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SyncRequestError {
    InvalidAddress,
    InvalidTarget,
    TargetLimit,
}

impl fmt::Display for SyncRequestError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::InvalidAddress => "the server address is malformed",
            Self::InvalidTarget => "the sync target is malformed",
            Self::TargetLimit => "too many sync targets",
        })
    }
}

/// One target server's address. The URL is redacted from `Debug`.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct SyncServerAddress {
    url: String,
    allow_insecure_remote_http: bool,
}

impl SyncServerAddress {
    pub(crate) fn new(
        url: &str,
        allow_insecure_remote_http: bool,
    ) -> Result<Self, SyncRequestError> {
        let url = url.trim();
        if url.is_empty()
            || url.len() > MAX_SYNC_URL_BYTES
            || url.chars().any(char::is_control)
            || !(url.starts_with("http://") || url.starts_with("https://"))
        {
            return Err(SyncRequestError::InvalidAddress);
        }
        Ok(Self {
            url: url.to_owned(),
            allow_insecure_remote_http,
        })
    }

    pub(crate) fn url(&self) -> &str {
        &self.url
    }

    pub(crate) fn allow_insecure_remote_http(&self) -> bool {
        self.allow_insecure_remote_http
    }
}

impl fmt::Debug for SyncServerAddress {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("SyncServerAddress")
            .field("url", &"<redacted>")
            .field(
                "allow_insecure_remote_http",
                &self.allow_insecure_remote_http,
            )
            .finish()
    }
}

/// One target write as the worker receives it.
///
/// It binds the write to the profile, origin, verified equivalent item id and
/// target session generation it was planned under, plus the routing needed for
/// a real per-target sign-in. The address is redacted from `Debug`; the token
/// is never part of this value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SyncTargetRequest {
    request_id: u64,
    profile: ProfileKey,
    origin: ServerKey,
    origin_item_id: String,
    kind: UserDataKind,
    desired: bool,
    server: ServerKey,
    target_item_id: String,
    generation: u64,
    tag: ScopeTag,
    address: SyncServerAddress,
    saved_scope: String,
}

impl SyncTargetRequest {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        request_id: u64,
        profile: ProfileKey,
        origin: ServerKey,
        origin_item_id: &str,
        kind: UserDataKind,
        desired: bool,
        server: ServerKey,
        target_item_id: &str,
        generation: u64,
        tag: ScopeTag,
        address: SyncServerAddress,
        saved_scope: &str,
    ) -> Result<Self, SyncRequestError> {
        // Both ids follow the scoped item rule, so a target id can never carry
        // whitespace or a URL, and the origin id stays scoped to the origin.
        ScopedItemId::new(origin.clone(), origin_item_id)
            .map_err(|_| SyncRequestError::InvalidTarget)?;
        ScopedItemId::new(server.clone(), target_item_id)
            .map_err(|_| SyncRequestError::InvalidTarget)?;
        if tag.profile() != &profile || tag.server() != &server {
            return Err(SyncRequestError::InvalidTarget);
        }
        if generation != tag.epoch().get() {
            return Err(SyncRequestError::InvalidTarget);
        }
        let saved_scope = saved_scope.trim();
        if saved_scope.is_empty()
            || saved_scope.chars().count() > MAX_SYNC_SCOPE_CHARS
            || saved_scope.chars().any(char::is_control)
        {
            return Err(SyncRequestError::InvalidTarget);
        }
        Ok(Self {
            request_id,
            profile,
            origin,
            origin_item_id: origin_item_id.to_owned(),
            kind,
            desired,
            server,
            target_item_id: target_item_id.to_owned(),
            generation,
            tag,
            address,
            saved_scope: saved_scope.to_owned(),
        })
    }

    pub(crate) fn request_id(&self) -> u64 {
        self.request_id
    }

    pub(crate) fn profile(&self) -> &ProfileKey {
        &self.profile
    }

    pub(crate) fn origin(&self) -> &ServerKey {
        &self.origin
    }

    pub(crate) fn origin_item_id(&self) -> &str {
        &self.origin_item_id
    }

    pub(crate) fn kind(&self) -> UserDataKind {
        self.kind
    }

    pub(crate) fn desired(&self) -> bool {
        self.desired
    }

    pub(crate) fn server(&self) -> &ServerKey {
        &self.server
    }

    pub(crate) fn target_item_id(&self) -> &str {
        &self.target_item_id
    }

    pub(crate) fn generation(&self) -> u64 {
        self.generation
    }

    pub(crate) fn tag(&self) -> &ScopeTag {
        &self.tag
    }

    pub(crate) fn address(&self) -> &SyncServerAddress {
        &self.address
    }

    pub(crate) fn saved_scope(&self) -> &str {
        &self.saved_scope
    }
}

/// Pure executor state tracking duplicate suppression and per-target results.
#[derive(Clone, Debug, Default)]
pub(crate) struct SyncWriteExecutor {
    inflight: BTreeSet<PlannedSyncWrite>,
    confirmed: BTreeSet<PlannedSyncWrite>,
}

impl SyncWritePlan {
    pub(crate) fn is_empty(&self) -> bool {
        self.writes.is_empty()
    }

    pub(crate) fn target_count(&self) -> usize {
        self.writes.len()
    }
}

impl SyncWriteExecutor {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Writes still waiting for a result.
    pub(crate) fn pending(&self) -> usize {
        self.inflight.len()
    }

    /// Plan writes using the live production gate ([`CROSS_SERVER_WRITES_ENABLED`]).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn plan_production(
        &mut self,
        origin: &ServerKey,
        origin_confirmed: bool,
        opted_in: bool,
        kind: UserDataKind,
        desired: bool,
        expected_generations: &BTreeMap<ServerKey, u64>,
        targets: &[SyncTarget],
    ) -> SyncWritePlan {
        self.plan_with_gate(
            CROSS_SERVER_WRITES_ENABLED,
            origin,
            origin_confirmed,
            opted_in,
            kind,
            desired,
            expected_generations,
            targets,
        )
    }

    /// Plan writes with an explicit gate value (production passes
    /// [`CROSS_SERVER_WRITES_ENABLED`], which is `false`).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn plan_with_gate(
        &mut self,
        gate_enabled: bool,
        origin: &ServerKey,
        origin_confirmed: bool,
        opted_in: bool,
        kind: UserDataKind,
        desired: bool,
        expected_generations: &BTreeMap<ServerKey, u64>,
        targets: &[SyncTarget],
    ) -> SyncWritePlan {
        let mut plan = SyncWritePlan::default();
        for target in targets {
            if !gate_enabled {
                plan.skipped.push((
                    target.server.clone(),
                    SyncSkipReason::ProductionGateDisabled,
                ));
                continue;
            }
            if !origin_confirmed {
                plan.skipped
                    .push((target.server.clone(), SyncSkipReason::OriginNotConfirmed));
                continue;
            }
            if !opted_in {
                plan.skipped
                    .push((target.server.clone(), SyncSkipReason::NotOptedIn));
                continue;
            }
            if &target.server == origin {
                plan.skipped
                    .push((target.server.clone(), SyncSkipReason::SameAsOrigin));
                continue;
            }
            let Some(ref target_item_id) = target.equivalent_item_id else {
                plan.skipped
                    .push((target.server.clone(), SyncSkipReason::MissingEquivalentItem));
                continue;
            };
            if target_item_id.trim().is_empty() {
                plan.skipped
                    .push((target.server.clone(), SyncSkipReason::MissingEquivalentItem));
                continue;
            }
            if !target.authenticated {
                plan.skipped.push((
                    target.server.clone(),
                    SyncSkipReason::TargetNotAuthenticated,
                ));
                continue;
            }
            let expected = expected_generations.get(&target.server).copied();
            if expected != Some(target.session_generation) {
                plan.skipped.push((
                    target.server.clone(),
                    SyncSkipReason::StaleSessionGeneration,
                ));
                continue;
            }
            let write = PlannedSyncWrite {
                origin: origin.clone(),
                target: target.server.clone(),
                kind,
                target_item_id: target_item_id.clone(),
                desired,
                expected_generation: target.session_generation,
            };
            if self.confirmed.contains(&write) || !self.inflight.insert(write.clone()) {
                plan.skipped
                    .push((target.server.clone(), SyncSkipReason::DuplicateWrite));
                continue;
            }
            plan.writes.push(write);
        }
        plan
    }

    /// Record outcomes for a completed batch. Failed writes are released so an
    /// explicit retry is possible. Suppress only the last confirmed value.
    pub(crate) fn record_results(
        &mut self,
        results: Vec<(PlannedSyncWrite, Result<(), String>)>,
    ) -> SyncWriteSummary {
        let mut summary = SyncWriteSummary::default();
        for (write, result) in results {
            if !self.inflight.remove(&write) {
                continue;
            }
            match result {
                Ok(()) => {
                    let mut opposite = write.clone();
                    opposite.desired = !write.desired;
                    self.confirmed.remove(&opposite);
                    summary.succeeded.push(write.target.clone());
                    self.confirmed.insert(write);
                }
                Err(error) => {
                    summary.failed.insert(write.target, error);
                }
            }
        }
        summary
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn server(name: &str) -> ServerKey {
        ServerKey::from_base_url(&format!("http://127.0.0.1:8096/{name}")).expect("server key")
    }

    #[test]
    fn production_gate_is_disabled_and_unreachable() {
        const { assert!(!CROSS_SERVER_WRITES_ENABLED) };
        let mut exec = SyncWriteExecutor::new();
        let origin = server("a");
        let target = server("b");
        let mut gens = BTreeMap::new();
        gens.insert(target.clone(), 1);
        let plan = exec.plan_production(
            &origin,
            true,
            true,
            UserDataKind::Watched,
            true,
            &gens,
            &[SyncTarget {
                server: target.clone(),
                equivalent_item_id: Some("b-item".to_owned()),
                authenticated: true,
                session_generation: 1,
            }],
        );
        assert!(plan.writes.is_empty());
        assert_eq!(
            plan.skipped,
            vec![(target, SyncSkipReason::ProductionGateDisabled)]
        );
    }

    #[test]
    fn enforces_origin_opt_in_equivalent_id_auth_and_generation() {
        let mut exec = SyncWriteExecutor::new();
        let origin = server("a");
        let missing_id = server("b");
        let unauth = server("c");
        let stale = server("d");
        let ok = server("e");
        let mut gens = BTreeMap::new();
        gens.insert(missing_id.clone(), 1);
        gens.insert(unauth.clone(), 1);
        gens.insert(stale.clone(), 2);
        gens.insert(ok.clone(), 3);

        let targets = vec![
            SyncTarget {
                server: origin.clone(),
                equivalent_item_id: Some("a-item".to_owned()),
                authenticated: true,
                session_generation: 1,
            },
            SyncTarget {
                server: missing_id.clone(),
                equivalent_item_id: None,
                authenticated: true,
                session_generation: 1,
            },
            SyncTarget {
                server: unauth.clone(),
                equivalent_item_id: Some("c-item".to_owned()),
                authenticated: false,
                session_generation: 1,
            },
            SyncTarget {
                server: stale.clone(),
                equivalent_item_id: Some("d-item".to_owned()),
                authenticated: true,
                session_generation: 1,
            },
            SyncTarget {
                server: ok.clone(),
                equivalent_item_id: Some("e-item".to_owned()),
                authenticated: true,
                session_generation: 3,
            },
        ];

        assert!(
            exec.plan_with_gate(
                true,
                &origin,
                false,
                true,
                UserDataKind::Watched,
                true,
                &gens,
                &targets
            )
            .writes
            .is_empty()
        );
        assert!(
            exec.plan_with_gate(
                true,
                &origin,
                true,
                false,
                UserDataKind::Favorite,
                true,
                &gens,
                &targets
            )
            .writes
            .is_empty()
        );

        let plan = exec.plan_with_gate(
            true,
            &origin,
            true,
            true,
            UserDataKind::Favorite,
            true,
            &gens,
            &targets,
        );
        assert_eq!(plan.writes.len(), 1);
        assert_eq!(plan.writes[0].target, ok);
        assert_eq!(plan.writes[0].target_item_id, "e-item");
        assert!(
            plan.skipped
                .contains(&(origin, SyncSkipReason::SameAsOrigin))
        );
        assert!(
            plan.skipped
                .contains(&(missing_id, SyncSkipReason::MissingEquivalentItem))
        );
        assert!(
            plan.skipped
                .contains(&(unauth, SyncSkipReason::TargetNotAuthenticated))
        );
        assert!(
            plan.skipped
                .contains(&(stale, SyncSkipReason::StaleSessionGeneration))
        );
    }

    #[test]
    fn suppresses_duplicates_and_reports_partial_failure_allowing_retry() {
        let mut exec = SyncWriteExecutor::new();
        let origin = server("a");
        let t1 = server("b");
        let t2 = server("c");
        let mut gens = BTreeMap::new();
        gens.insert(t1.clone(), 1);
        gens.insert(t2.clone(), 1);
        let targets = vec![
            SyncTarget {
                server: t1.clone(),
                equivalent_item_id: Some("b-1".to_owned()),
                authenticated: true,
                session_generation: 1,
            },
            SyncTarget {
                server: t2.clone(),
                equivalent_item_id: Some("c-1".to_owned()),
                authenticated: true,
                session_generation: 1,
            },
        ];

        let plan1 = exec.plan_with_gate(
            true,
            &origin,
            true,
            true,
            UserDataKind::Watched,
            true,
            &gens,
            &targets,
        );
        assert_eq!(plan1.writes.len(), 2);

        // Immediate duplicate is suppressed.
        let dup = exec.plan_with_gate(
            true,
            &origin,
            true,
            true,
            UserDataKind::Watched,
            true,
            &gens,
            &targets,
        );
        assert!(dup.writes.is_empty());
        assert_eq!(dup.skipped.len(), 2);

        // t1 succeeds, t2 fails.
        let summary = exec.record_results(vec![
            (plan1.writes[0].clone(), Ok(())),
            (plan1.writes[1].clone(), Err("timeout".to_owned())),
        ]);
        assert_eq!(summary.succeeded, vec![t1]);
        assert_eq!(summary.failed.get(&t2).map(String::as_str), Some("timeout"));

        // Retry queues only failed t2.
        let retry = exec.plan_with_gate(
            true,
            &origin,
            true,
            true,
            UserDataKind::Watched,
            true,
            &gens,
            &targets,
        );
        assert_eq!(retry.writes.len(), 1);
        assert_eq!(retry.writes[0].target, t2);
    }

    #[test]
    fn watched_on_off_on_creates_three_distinct_updates() {
        let mut exec = SyncWriteExecutor::new();
        let origin = server("a");
        let target = server("b");
        let mut gens = BTreeMap::new();
        gens.insert(target.clone(), 1);
        let targets = vec![SyncTarget {
            server: target.clone(),
            equivalent_item_id: Some("b-1".to_owned()),
            authenticated: true,
            session_generation: 1,
        }];

        for desired in [true, false, true] {
            let plan = exec.plan_with_gate(
                true,
                &origin,
                true,
                true,
                UserDataKind::Watched,
                desired,
                &gens,
                &targets,
            );
            assert_eq!(plan.writes.len(), 1, "desired={desired}");
            let summary = exec.record_results(vec![(plan.writes[0].clone(), Ok(()))]);
            assert_eq!(summary.succeeded, vec![target.clone()]);
        }

        // Repeating the last confirmed value is still suppressed.
        let dup = exec.plan_with_gate(
            true,
            &origin,
            true,
            true,
            UserDataKind::Watched,
            true,
            &gens,
            &targets,
        );
        assert!(dup.writes.is_empty());
    }

    fn tag(server: &ServerKey) -> ScopeTag {
        ScopeTag::new(
            ProfileKey::parse("default").expect("profile"),
            server.clone(),
            kattri_client_core::epoch::Epoch::FIRST,
        )
    }

    fn request(
        server: &ServerKey,
        origin: &ServerKey,
        generation: u64,
    ) -> Result<SyncTargetRequest, SyncRequestError> {
        SyncTargetRequest::new(
            7,
            ProfileKey::parse("default").expect("profile"),
            origin.clone(),
            "origin-item",
            UserDataKind::Watched,
            true,
            server.clone(),
            "target-item",
            generation,
            tag(server),
            SyncServerAddress::new("https://media.example/jellyfin", false)?,
            "default",
        )
    }

    #[test]
    fn a_target_request_is_bound_to_its_profile_server_and_generation() {
        let origin = server("a");
        let target = server("b");
        assert!(request(&target, &origin, 1).is_ok());

        // The tag names another server than the write.
        let crossed = SyncTargetRequest::new(
            7,
            ProfileKey::parse("default").expect("profile"),
            origin.clone(),
            "origin-item",
            UserDataKind::Watched,
            true,
            target.clone(),
            "target-item",
            1,
            tag(&origin),
            SyncServerAddress::new("https://media.example", false).expect("address"),
            "default",
        );
        assert_eq!(crossed, Err(SyncRequestError::InvalidTarget));

        // Generation and tag epoch disagree.
        let mismatched = SyncTargetRequest::new(
            7,
            ProfileKey::parse("default").expect("profile"),
            origin,
            "origin-item",
            UserDataKind::Watched,
            true,
            target.clone(),
            "target-item",
            2,
            tag(&target),
            SyncServerAddress::new("https://media.example", false).expect("address"),
            "default",
        );
        assert_eq!(mismatched, Err(SyncRequestError::InvalidTarget));

        // An empty, oversized or control-bearing item id is refused.
        for bad in ["", " ", "bad\nitem"] {
            assert!(
                ScopedItemId::new(target.clone(), bad).is_err(),
                "the scoped id rule refuses {bad:?}"
            );
        }
    }

    #[test]
    fn a_target_request_never_debugs_its_address() {
        let origin = server("a");
        let target = server("b");
        let request = request(&target, &origin, 1).expect("request");
        let debug = format!("{request:?}");
        assert!(!debug.contains("media.example"), "{debug}");
        assert!(debug.contains("redacted"), "{debug}");
        assert_eq!(request.saved_scope(), "default");
        assert_eq!(request.target_item_id(), "target-item");
        assert_eq!(request.origin_item_id(), "origin-item");
    }

    #[test]
    fn only_unreachable_writes_are_retried_and_the_bound_is_explicit() {
        assert!(SyncFailure::Unavailable.retryable());
        for failure in [
            SyncFailure::ProductionGateDisabled,
            SyncFailure::NoSavedSignIn,
            SyncFailure::Expired,
            SyncFailure::Refused,
            SyncFailure::InvalidResponse,
            SyncFailure::NotApplied,
        ] {
            assert!(!failure.retryable(), "{failure:?}");
        }
        assert!(SyncTargetResult::Failed(SyncFailure::Unavailable).retryable());
        assert!(!SyncTargetResult::Applied.retryable());
        const {
            assert!(MAX_SYNC_ATTEMPTS_PER_TARGET == 2);
            assert!(MAX_SYNC_TARGETS >= 2);
        };
    }

    #[test]
    fn skip_reasons_have_fixed_labels() {
        assert_eq!(
            SyncSkipReason::ProductionGateDisabled.label(),
            "cross-server writes disabled"
        );
        assert_eq!(
            SyncSkipReason::MissingEquivalentItem.label(),
            "no verified equivalent item"
        );
        assert_eq!(SyncSkipReason::Offline.label(), "offline");
    }
}
