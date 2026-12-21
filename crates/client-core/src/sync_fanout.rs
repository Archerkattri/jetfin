//! Bridge from the persisted per-profile sync switches to the per-server
//! watched/favorite fan-out (FM-03).
//!
//! Pure: no I/O, clock, network, credentials, or UI.
//! [`plan_user_data_sync`](crate::linked_scope::plan_user_data_sync) owns the
//! mutation rules; this module joins the persisted
//! [`kattri_settings::SyncSettings`] to [`LinkedServers`] and keeps one
//! displayable state per linked server for the result chips.

use kattri_settings::SyncSettings;

use crate::linked_scope::{
    LinkedServers, MutationOutcome, ServerConnection, ServerKey, SkipReason, SyncPolicy,
    UserDataKind,
};

/// Display state of one linked server for one user-data action.
///
/// These are the five states a chip row shows. `Disabled` is kept apart from
/// `Skipped` because it is the user's switch, not a server condition.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ServerSyncStatus {
    /// The watched/favorite switch is off; only the origin server is written.
    Disabled,
    /// Left out for a server-side reason (offline, unknown, sign-in, ...).
    Skipped(SkipReason),
    /// A mutation is planned and no result has arrived yet.
    Planned,
    /// The server confirmed the write.
    Ok,
    /// The write ran and failed.
    Failed,
}

impl ServerSyncStatus {
    /// Short text for a chip. Every label is a fixed string, so no server text
    /// is ever echoed.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Disabled => "Disabled",
            Self::Skipped(reason) => skip_label(reason),
            Self::Planned => "Planned",
            Self::Ok => "OK",
            Self::Failed => "Failed",
        }
    }

    /// Whether a mutation is still waiting for its result.
    pub const fn is_planned(self) -> bool {
        matches!(self, Self::Planned)
    }

    /// Whether the server has a final result.
    pub const fn is_finished(self) -> bool {
        matches!(self, Self::Ok | Self::Failed)
    }

    /// Fold one planner skip reason into the five display states.
    fn from_skip(reason: SkipReason) -> Self {
        if reason == SkipReason::SyncDisabled {
            Self::Disabled
        } else {
            Self::Skipped(reason)
        }
    }
}

const fn skip_label(reason: SkipReason) -> &'static str {
    match reason {
        SkipReason::SyncDisabled => "Disabled",
        SkipReason::NotTargeted => "Skipped: not a sync target",
        SkipReason::NotLinked => "Skipped: not linked",
        SkipReason::Offline => "Skipped: offline",
        SkipReason::ConnectionUnknown => "Skipped: connection unknown",
        SkipReason::SignInRequired => "Skipped: sign in required",
        SkipReason::AlreadyInState => "Skipped: already up to date",
        SkipReason::Duplicate => "Skipped: duplicate",
        SkipReason::StaleSession => "Skipped: session ended",
        SkipReason::PlanLimit => "Skipped: plan limit",
    }
}

/// One linked server's place in the fan-out, in link order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServerSyncEntry {
    server: ServerKey,
    display_name: String,
    origin: bool,
    status: ServerSyncStatus,
}

impl ServerSyncEntry {
    pub fn server(&self) -> &ServerKey {
        &self.server
    }

    pub fn display_name(&self) -> &str {
        &self.display_name
    }

    /// The server the user acted on. It is attempted even with the switch off.
    pub fn is_origin(&self) -> bool {
        self.origin
    }

    pub fn status(&self) -> ServerSyncStatus {
        self.status
    }

    /// One bounded chip line: `Name: status`.
    pub fn summary_line(&self) -> String {
        format!("{}: {}", self.display_name, self.status.label())
    }
}

/// The per-server fan-out for one user action and its display state.
///
/// Bounded by construction: one entry per linked server, and [`LinkedServers`]
/// accepts at most [`MAX_LINKED_SERVERS`](crate::linked_scope::MAX_LINKED_SERVERS)
/// links.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SyncFanoutPlan {
    kind: UserDataKind,
    origin: ServerKey,
    switch_enabled: bool,
    origin_linked: bool,
    entries: Vec<ServerSyncEntry>,
}

impl SyncFanoutPlan {
    pub fn kind(&self) -> UserDataKind {
        self.kind
    }

    pub fn origin(&self) -> &ServerKey {
        &self.origin
    }

    /// The resolved switch: the stored choice, or the linked-server default.
    pub fn switch_enabled(&self) -> bool {
        self.switch_enabled
    }

    /// Whether the origin server is in the profile's linked list.
    pub fn origin_linked(&self) -> bool {
        self.origin_linked
    }

    pub fn entries(&self) -> &[ServerSyncEntry] {
        &self.entries
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn entry(&self, server: &ServerKey) -> Option<&ServerSyncEntry> {
        self.entries.iter().find(|entry| entry.server == *server)
    }

    /// Servers that carry a planned mutation, in link order.
    pub fn planned(&self) -> impl Iterator<Item = &ServerKey> {
        self.entries
            .iter()
            .filter(|entry| entry.status.is_planned())
            .map(|entry| &entry.server)
    }

    /// Fold one planner result into its server row.
    ///
    /// Only a `Planned` row of this plan's kind can change, so a delayed result
    /// cannot relabel a skipped server or the other switch. Returns whether the
    /// result was accepted; a second result for the same server is refused.
    pub fn record(&mut self, outcome: &MutationOutcome) -> bool {
        let (server, kind) = match outcome {
            MutationOutcome::Applied { server, kind, .. }
            | MutationOutcome::Failed { server, kind, .. }
            | MutationOutcome::Skipped { server, kind, .. } => (server, *kind),
        };
        if kind != self.kind {
            return false;
        }
        let Some(entry) = self
            .entries
            .iter_mut()
            .find(|entry| entry.server == *server)
        else {
            return false;
        };
        if !entry.status.is_planned() {
            return false;
        }
        entry.status = match outcome {
            MutationOutcome::Applied { .. } => ServerSyncStatus::Ok,
            MutationOutcome::Failed { .. } => ServerSyncStatus::Failed,
            MutationOutcome::Skipped { reason, .. } => ServerSyncStatus::from_skip(*reason),
        };
        true
    }

    /// Counts by display state.
    pub fn summary(&self) -> SyncFanoutSummary {
        let mut summary = SyncFanoutSummary::default();
        for entry in &self.entries {
            match entry.status {
                ServerSyncStatus::Disabled => summary.disabled += 1,
                ServerSyncStatus::Skipped(_) => summary.skipped += 1,
                ServerSyncStatus::Planned => summary.planned += 1,
                ServerSyncStatus::Ok => summary.ok += 1,
                ServerSyncStatus::Failed => summary.failed += 1,
            }
        }
        summary
    }

    /// One line for a status bar.
    pub fn summary_line(&self) -> String {
        self.summary().label(self.kind)
    }
}

/// Counts of the five display states for one fan-out.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SyncFanoutSummary {
    pub disabled: usize,
    pub skipped: usize,
    pub planned: usize,
    pub ok: usize,
    pub failed: usize,
}

impl SyncFanoutSummary {
    pub const fn total(&self) -> usize {
        self.disabled + self.skipped + self.planned + self.ok + self.failed
    }

    /// One bounded sentence naming the action.
    pub fn label(&self, kind: UserDataKind) -> String {
        format!(
            "{}: {} OK, {} failed, {} planned, {} skipped, {} disabled",
            kind_label(kind),
            self.ok,
            self.failed,
            self.planned,
            self.skipped,
            self.disabled,
        )
    }
}

const fn kind_label(kind: UserDataKind) -> &'static str {
    match kind {
        UserDataKind::Watched => "Watched",
        UserDataKind::Favorite => "Favorites",
    }
}

/// Join the persisted switches to one profile's linked servers for one action.
///
/// The per-server order mirrors
/// [`plan_user_data_sync`](crate::linked_scope::plan_user_data_sync):
/// 1. the origin server is attempted even when the switch is off;
/// 2. another server is `Disabled` when the switch is off;
/// 3. a linked server that is not online is skipped with its connection reason.
///
/// Checks that need the merged group (session epoch, expected state, duplicate
/// item) stay in the planner; [`SyncFanoutPlan::record`] folds its results back.
pub fn plan_sync_fanout(
    settings: &SyncSettings,
    links: &LinkedServers,
    kind: UserDataKind,
    origin: &ServerKey,
) -> SyncFanoutPlan {
    let switch_enabled = effective_switch(settings, links.len(), kind);
    let origin_linked = links.is_linked(origin);
    let entries = links
        .entries()
        .iter()
        .map(|link| {
            let is_origin = link.server() == origin;
            let status = if is_origin || switch_enabled {
                connection_status(link.connection())
            } else {
                ServerSyncStatus::Disabled
            };
            ServerSyncEntry {
                server: link.server().clone(),
                display_name: link.display_name().to_owned(),
                origin: is_origin,
                status,
            }
        })
        .collect();
    SyncFanoutPlan {
        kind,
        origin: origin.clone(),
        switch_enabled,
        origin_linked,
        entries,
    }
}

fn connection_status(connection: ServerConnection) -> ServerSyncStatus {
    match connection {
        ServerConnection::Online => ServerSyncStatus::Planned,
        ServerConnection::Offline => ServerSyncStatus::Skipped(SkipReason::Offline),
        ServerConnection::Unknown => ServerSyncStatus::Skipped(SkipReason::ConnectionUnknown),
        ServerConnection::SignInRequired => ServerSyncStatus::Skipped(SkipReason::SignInRequired),
    }
}

fn effective_switch(settings: &SyncSettings, linked_servers: usize, kind: UserDataKind) -> bool {
    match kind {
        UserDataKind::Watched => settings.watched_effective(linked_servers),
        UserDataKind::Favorite => settings.favorites_effective(linked_servers),
    }
}

/// Copy the persisted switches into a planner policy.
///
/// An unset switch stays unset, so
/// [`plan_user_data_sync`](crate::linked_scope::plan_user_data_sync) resolves
/// the same linked-server default the page shows. The target set is untouched.
pub fn apply_sync_settings(policy: &mut SyncPolicy, settings: &SyncSettings) {
    let target = policy.settings_mut();
    match settings.watched() {
        Some(enabled) => target.set_watched(enabled),
        None => target.clear_watched(),
    }
    match settings.favorites() {
        Some(enabled) => target.set_favorites(enabled),
        None => target.clear_favorites(),
    }
}

/// A planner policy carrying the persisted switches.
pub fn policy_from_settings(settings: &SyncSettings) -> SyncPolicy {
    let mut policy = SyncPolicy::new();
    apply_sync_settings(&mut policy, settings);
    policy
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use kattri_settings::SyncSettings as PersistedSyncSettings;

    use super::*;
    use crate::linked_scope::{
        IngestOutcome, LinkedServer, MediaCopy, MergeIndex, MergedGroup, MutationFailure,
        ProfileKey, ProviderIds, ScopeBoundary, ScopedItemId, UserDataIntent, UserDataSnapshot,
        plan_user_data_sync,
    };

    const GUID_A: &str = "11111111-2222-4333-8444-555555555555";
    const GUID_B: &str = "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee";
    const GUID_C: &str = "01234567-89ab-4def-8123-456789abcdef";
    const GUID_D: &str = "fedcba98-7654-4321-8fed-cba987654321";

    fn server(guid: &str) -> ServerKey {
        ServerKey::from_guid(guid).expect("valid server guid")
    }

    fn profile() -> ProfileKey {
        ProfileKey::parse("main").expect("valid profile")
    }

    fn linked(servers: &[(&ServerKey, ServerConnection)]) -> LinkedServers {
        let mut links = LinkedServers::new(profile());
        for (index, (server, connection)) in servers.iter().enumerate() {
            let mut entry =
                LinkedServer::new((*server).clone(), &format!("Server {}", index + 1), None)
                    .expect("linked server");
            entry.set_connection(*connection);
            links.link(entry).expect("link");
        }
        links
    }

    fn status(plan: &SyncFanoutPlan, server: &ServerKey) -> Option<ServerSyncStatus> {
        plan.entry(server).map(ServerSyncEntry::status)
    }

    fn item(server: &ServerKey, id: &str) -> ScopedItemId {
        ScopedItemId::new(server.clone(), id).expect("valid item id")
    }

    fn applied(server: &ServerKey, kind: UserDataKind) -> MutationOutcome {
        MutationOutcome::Applied {
            server: server.clone(),
            item: item(server, "item"),
            kind,
            state: UserDataSnapshot::new(true, false),
        }
    }

    fn failed(server: &ServerKey, kind: UserDataKind) -> MutationOutcome {
        MutationOutcome::Failed {
            server: server.clone(),
            item: item(server, "item"),
            kind,
            failure: MutationFailure::Unreachable,
        }
    }

    #[test]
    fn the_default_switch_is_off_with_zero_or_one_linked_server() {
        let a = server(GUID_A);
        let settings = PersistedSyncSettings::default();

        let none = plan_sync_fanout(
            &settings,
            &LinkedServers::new(profile()),
            UserDataKind::Watched,
            &a,
        );
        assert!(!none.switch_enabled());
        assert!(!none.origin_linked());
        assert!(none.entries().is_empty());
        assert!(none.is_empty());

        let links = linked(&[(&a, ServerConnection::Online)]);
        let one = plan_sync_fanout(&settings, &links, UserDataKind::Watched, &a);
        assert!(!one.switch_enabled());
        assert_eq!(one.len(), 1);
        assert_eq!(one.entries()[0].status(), ServerSyncStatus::Planned);
        assert!(one.entries()[0].is_origin());
        assert_eq!(one.summary().planned, 1);
    }

    #[test]
    fn the_default_switch_is_on_with_two_or_more_linked_servers() {
        let a = server(GUID_A);
        let b = server(GUID_B);
        let c = server(GUID_C);
        let links = linked(&[
            (&a, ServerConnection::Online),
            (&b, ServerConnection::Online),
            (&c, ServerConnection::Online),
        ]);
        let settings = PersistedSyncSettings::default();
        for kind in [UserDataKind::Watched, UserDataKind::Favorite] {
            let plan = plan_sync_fanout(&settings, &links, kind, &a);
            assert!(plan.switch_enabled(), "{kind:?}");
            assert_eq!(
                plan.planned().collect::<Vec<_>>(),
                vec![&a, &b, &c],
                "{kind:?}"
            );
        }
    }

    #[test]
    fn explicit_watched_off_and_favorites_on_are_independent() {
        let a = server(GUID_A);
        let b = server(GUID_B);
        let links = linked(&[
            (&a, ServerConnection::Online),
            (&b, ServerConnection::Online),
        ]);
        let mut settings = PersistedSyncSettings::default();
        settings.set_watched(false);
        settings.set_favorites(true);

        let watched = plan_sync_fanout(&settings, &links, UserDataKind::Watched, &a);
        assert!(!watched.switch_enabled());
        assert_eq!(status(&watched, &a), Some(ServerSyncStatus::Planned));
        assert_eq!(status(&watched, &b), Some(ServerSyncStatus::Disabled));

        let favorites = plan_sync_fanout(&settings, &links, UserDataKind::Favorite, &a);
        assert!(favorites.switch_enabled());
        assert_eq!(status(&favorites, &a), Some(ServerSyncStatus::Planned));
        assert_eq!(status(&favorites, &b), Some(ServerSyncStatus::Planned));

        // Mirror: watched on, favorites off.
        settings.set_watched(true);
        settings.set_favorites(false);
        let watched = plan_sync_fanout(&settings, &links, UserDataKind::Watched, &a);
        assert!(watched.switch_enabled());
        assert_eq!(status(&watched, &b), Some(ServerSyncStatus::Planned));
        let favorites = plan_sync_fanout(&settings, &links, UserDataKind::Favorite, &a);
        assert!(!favorites.switch_enabled());
        assert_eq!(status(&favorites, &b), Some(ServerSyncStatus::Disabled));
    }

    #[test]
    fn unlinked_servers_are_excluded() {
        let a = server(GUID_A);
        let b = server(GUID_B);
        let c = server(GUID_C);
        let links = linked(&[
            (&a, ServerConnection::Online),
            (&b, ServerConnection::Online),
        ]);
        let plan = plan_sync_fanout(
            &PersistedSyncSettings::default(),
            &links,
            UserDataKind::Watched,
            &a,
        );
        assert!(plan.entry(&c).is_none());
        assert_eq!(plan.len(), 2);
        assert!(plan.origin_linked());

        // An origin that is not linked gets no row and does not stop the fan-out.
        let plan = plan_sync_fanout(
            &PersistedSyncSettings::default(),
            &links,
            UserDataKind::Watched,
            &c,
        );
        assert!(!plan.origin_linked());
        assert_eq!(plan.len(), 2);
        assert!(plan.entries().iter().all(|entry| !entry.is_origin()));
    }

    #[test]
    fn the_origin_is_listed_once() {
        let a = server(GUID_A);
        let b = server(GUID_B);
        let c = server(GUID_C);
        let links = linked(&[
            (&a, ServerConnection::Online),
            (&b, ServerConnection::Online),
            (&c, ServerConnection::Online),
        ]);
        let plan = plan_sync_fanout(
            &PersistedSyncSettings::default(),
            &links,
            UserDataKind::Favorite,
            &b,
        );
        assert_eq!(plan.len(), 3);
        assert_eq!(
            plan.entries()
                .iter()
                .filter(|entry| entry.is_origin())
                .count(),
            1
        );
        assert_eq!(plan.entry(&b).map(ServerSyncEntry::is_origin), Some(true));
        let unique: BTreeSet<&ServerKey> =
            plan.entries().iter().map(ServerSyncEntry::server).collect();
        assert_eq!(unique.len(), plan.len(), "no server is listed twice");
        assert_eq!(plan.origin(), &b);
    }

    #[test]
    fn the_fanout_is_bounded_by_the_linked_server_limit() {
        let servers: Vec<ServerKey> = (0..crate::linked_scope::MAX_LINKED_SERVERS)
            .map(|index| server(&format!("{index:08x}-0000-4000-8000-000000000000")))
            .collect();
        let pairs: Vec<(&ServerKey, ServerConnection)> = servers
            .iter()
            .map(|server| (server, ServerConnection::Online))
            .collect();
        let mut links = linked(&pairs);
        let plan = plan_sync_fanout(
            &PersistedSyncSettings::default(),
            &links,
            UserDataKind::Watched,
            &servers[0],
        );
        assert_eq!(plan.len(), crate::linked_scope::MAX_LINKED_SERVERS);
        assert_eq!(
            plan.planned().count(),
            crate::linked_scope::MAX_LINKED_SERVERS
        );
        assert_eq!(
            plan.summary().total(),
            crate::linked_scope::MAX_LINKED_SERVERS
        );

        let entry = LinkedServer::new(server(GUID_D), "One too many", None).expect("linked server");
        assert_eq!(
            links.link(entry),
            Err(crate::linked_scope::ScopeError::LinkedServerLimit),
            "the link list is the fan-out bound"
        );
    }

    #[test]
    fn connection_state_decides_skips_and_the_switch_comes_first() {
        let a = server(GUID_A);
        let b = server(GUID_B);
        let c = server(GUID_C);
        let mut links = linked(&[
            (&a, ServerConnection::Online),
            (&b, ServerConnection::Offline),
            (&c, ServerConnection::SignInRequired),
        ]);
        let settings = PersistedSyncSettings::default();
        let plan = plan_sync_fanout(&settings, &links, UserDataKind::Watched, &a);
        assert_eq!(status(&plan, &a), Some(ServerSyncStatus::Planned));
        assert_eq!(
            status(&plan, &b),
            Some(ServerSyncStatus::Skipped(SkipReason::Offline))
        );
        assert_eq!(
            status(&plan, &c),
            Some(ServerSyncStatus::Skipped(SkipReason::SignInRequired))
        );

        links
            .set_connection(&b, ServerConnection::Unknown)
            .expect("linked");
        let unknown = plan_sync_fanout(&settings, &links, UserDataKind::Watched, &a);
        assert_eq!(
            status(&unknown, &b),
            Some(ServerSyncStatus::Skipped(SkipReason::ConnectionUnknown))
        );

        // Switch off: another server is Disabled, not skipped for its connection.
        let mut off = PersistedSyncSettings::default();
        off.set_watched(false);
        let disabled = plan_sync_fanout(&off, &links, UserDataKind::Watched, &a);
        assert_eq!(status(&disabled, &b), Some(ServerSyncStatus::Disabled));
        assert_eq!(status(&disabled, &c), Some(ServerSyncStatus::Disabled));

        // The origin still follows its own connection state.
        links
            .set_connection(&a, ServerConnection::Offline)
            .expect("linked");
        let origin_offline = plan_sync_fanout(&off, &links, UserDataKind::Watched, &a);
        assert_eq!(
            status(&origin_offline, &a),
            Some(ServerSyncStatus::Skipped(SkipReason::Offline))
        );
    }

    #[test]
    fn recording_outcomes_moves_only_planned_rows() {
        let a = server(GUID_A);
        let b = server(GUID_B);
        let c = server(GUID_C);
        let links = linked(&[
            (&a, ServerConnection::Online),
            (&b, ServerConnection::Online),
            (&c, ServerConnection::SignInRequired),
        ]);
        let mut plan = plan_sync_fanout(
            &PersistedSyncSettings::default(),
            &links,
            UserDataKind::Watched,
            &a,
        );
        assert_eq!(
            plan.summary(),
            SyncFanoutSummary {
                disabled: 0,
                skipped: 1,
                planned: 2,
                ok: 0,
                failed: 0,
            }
        );
        assert_eq!(plan.summary().total(), 3);
        let line = plan.summary_line();
        assert!(line.contains("Watched"), "{line}");
        assert!(line.contains("2 planned"), "{line}");

        assert!(plan.record(&applied(&a, UserDataKind::Watched)));
        assert_eq!(status(&plan, &a), Some(ServerSyncStatus::Ok));
        assert!(plan.record(&failed(&b, UserDataKind::Watched)));
        assert_eq!(status(&plan, &b), Some(ServerSyncStatus::Failed));
        assert_eq!(
            plan.summary(),
            SyncFanoutSummary {
                disabled: 0,
                skipped: 1,
                planned: 0,
                ok: 1,
                failed: 1,
            }
        );

        // A second result, the other switch, a non-planned server and an
        // unknown server are all refused.
        assert!(!plan.record(&applied(&a, UserDataKind::Watched)));
        assert!(!plan.record(&applied(&b, UserDataKind::Favorite)));
        assert!(!plan.record(&applied(&c, UserDataKind::Watched)));
        assert!(!plan.record(&applied(&server(GUID_D), UserDataKind::Watched)));
        assert_eq!(plan.summary().ok, 1);
        assert_eq!(plan.summary().failed, 1);
    }

    #[test]
    fn status_labels_are_fixed() {
        assert_eq!(ServerSyncStatus::Disabled.label(), "Disabled");
        assert_eq!(
            ServerSyncStatus::Skipped(SkipReason::Offline).label(),
            "Skipped: offline"
        );
        assert_eq!(ServerSyncStatus::Planned.label(), "Planned");
        assert_eq!(ServerSyncStatus::Ok.label(), "OK");
        assert_eq!(ServerSyncStatus::Failed.label(), "Failed");
        assert!(ServerSyncStatus::Ok.is_finished());
        assert!(!ServerSyncStatus::Ok.is_planned());
        assert!(!ServerSyncStatus::Planned.is_finished());

        let a = server(GUID_A);
        let links = linked(&[(&a, ServerConnection::Online)]);
        let plan = plan_sync_fanout(
            &PersistedSyncSettings::default(),
            &links,
            UserDataKind::Watched,
            &a,
        );
        assert_eq!(plan.kind(), UserDataKind::Watched);
        let entry = plan.entries().first().expect("one row");
        assert_eq!(entry.display_name(), "Server 1");
        assert_eq!(entry.summary_line(), "Server 1: Planned");

        let kind = UserDataKind::Favorite;
        let summary = SyncFanoutSummary {
            disabled: 1,
            skipped: 2,
            planned: 3,
            ok: 4,
            failed: 5,
        };
        assert_eq!(summary.total(), 15);
        assert!(summary.label(kind).starts_with("Favorites:"));
    }

    #[test]
    fn the_policy_bridge_keeps_the_tri_state_and_the_targets() {
        let unset = PersistedSyncSettings::default();
        let policy = policy_from_settings(&unset);
        assert_eq!(policy.settings().watched(), None);
        assert_eq!(policy.settings().favorites(), None);
        assert!(policy.targets().all_linked());

        let mut settings = PersistedSyncSettings::default();
        settings.set_watched(false);
        settings.set_favorites(true);
        let mut policy = SyncPolicy::new();
        policy.targets_mut().set_all_linked(false);
        apply_sync_settings(&mut policy, &settings);
        assert_eq!(policy.settings().watched(), Some(false));
        assert_eq!(policy.settings().favorites(), Some(true));
        assert!(!policy.targets().all_linked(), "targets are not replaced");

        settings.clear_watched();
        apply_sync_settings(&mut policy, &settings);
        assert_eq!(policy.settings().watched(), None);
        assert!(policy.settings().watched_effective(2));
    }

    fn copy(server: &ServerKey, id: &str) -> MediaCopy {
        MediaCopy::new(
            item(server, id),
            ProviderIds::new(Some("42"), None, None).expect("provider ids"),
            "Movie",
            UserDataSnapshot::new(false, false),
        )
        .expect("media copy")
    }

    fn merged_group(links: &LinkedServers, boundary: &ScopeBoundary) -> MergedGroup {
        let mut index = MergeIndex::new(profile());
        for (position, link) in links.entries().iter().enumerate() {
            let tag = boundary.tag_for(link.server()).expect("session");
            let outcome = index.ingest(
                &tag,
                boundary,
                links,
                copy(link.server(), &format!("item-{position}")),
            );
            assert!(
                matches!(
                    outcome,
                    IngestOutcome::NewGroup(_) | IngestOutcome::JoinedGroup(_)
                ),
                "unexpected ingest outcome: {outcome:?}"
            );
        }
        let first = links.entries().first().expect("one linked server");
        index
            .group_for(&item(first.server(), "item-0"))
            .expect("group present")
            .clone()
    }

    /// The fan-out rows must agree with the planner for the same scope: every
    /// planned mutation is a `Planned` row and every skip carries the same reason.
    fn agreement(
        settings: &PersistedSyncSettings,
        links: &LinkedServers,
        boundary: &ScopeBoundary,
        group: &MergedGroup,
        source: &ScopedItemId,
    ) {
        for kind in [UserDataKind::Watched, UserDataKind::Favorite] {
            let fanout = plan_sync_fanout(settings, links, kind, source.server());
            let policy = policy_from_settings(settings);
            let intent = UserDataIntent::new(kind, source.clone(), true);
            let plan = plan_user_data_sync(boundary, links, &policy, group, &intent, false);
            let planned: BTreeSet<&ServerKey> = plan
                .mutations()
                .iter()
                .map(|mutation| mutation.server())
                .collect();
            let shown: BTreeSet<&ServerKey> = fanout.planned().collect();
            assert_eq!(planned, shown, "{kind:?}");
            for skip in plan.skipped() {
                let entry = fanout
                    .entry(skip.server())
                    .unwrap_or_else(|| panic!("{} missing from the fan-out", skip.server()));
                assert_eq!(
                    entry.status(),
                    ServerSyncStatus::from_skip(skip.reason()),
                    "{kind:?} on {}",
                    skip.server()
                );
            }
        }
    }

    #[test]
    fn the_fanout_agrees_with_plan_user_data_sync() {
        let a = server(GUID_A);
        let b = server(GUID_B);
        let c = server(GUID_C);
        let mut links = linked(&[
            (&a, ServerConnection::Online),
            (&b, ServerConnection::Online),
            (&c, ServerConnection::Online),
        ]);
        let mut boundary = ScopeBoundary::new();
        for server in [&a, &b, &c] {
            boundary.signed_in(profile(), (*server).clone());
        }
        boundary.switch_server(a.clone()).expect("a is signed in");
        let group = merged_group(&links, &boundary);
        let source = item(&a, "item-0");

        agreement(
            &PersistedSyncSettings::default(),
            &links,
            &boundary,
            &group,
            &source,
        );

        let mut off = PersistedSyncSettings::default();
        off.set_watched(false);
        agreement(&off, &links, &boundary, &group, &source);

        links
            .set_connection(&b, ServerConnection::Offline)
            .expect("linked");
        agreement(
            &PersistedSyncSettings::default(),
            &links,
            &boundary,
            &group,
            &source,
        );

        links
            .set_connection(&b, ServerConnection::SignInRequired)
            .expect("linked");
        let mut favorites = PersistedSyncSettings::default();
        favorites.set_watched(false);
        favorites.set_favorites(true);
        agreement(&favorites, &links, &boundary, &group, &source);
    }
}
