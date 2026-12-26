//! Linked-server scope integration scenarios (FM-01, FM-02, FM-03, FM-20).
//!
//! Model-level only: the model is pure, so no network, server, credential, display,
//! or device is needed.
//!
//! - `original` is the delivering harness scenario set, reconciled with the corrected
//!   contract: provider ids are namespaced by media kind, every id is evidence,
//!   conflicting ids are refused, a corrected response is re-grouped, cached copies
//!   are valid only for their session, results are checked per target, and pending
//!   work is dropped when either its source or its target scope ends.
//! - `adversarial` is the review's counterexample set. Each scenario asserted the
//!   unsafe behavior of the first model; here the same steps assert the corrected one.

mod original {
    use kattri_client_core::linked_scope::*;

    const GUID_A: &str = "11111111-2222-4333-8444-555555555555";
    const GUID_B: &str = "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee";
    const GUID_C: &str = "01234567-89ab-4def-8123-456789abcdef";

    fn server(guid: &str) -> ServerKey {
        ServerKey::from_guid(guid).expect("valid server guid")
    }

    fn profile(name: &str) -> ProfileKey {
        ProfileKey::parse(name).expect("valid profile")
    }

    fn item(server: &ServerKey, id: &str) -> ScopedItemId {
        ScopedItemId::new(server.clone(), id).expect("valid item id")
    }

    fn providers(tmdb: Option<&str>, imdb: Option<&str>) -> ProviderIds {
        ProviderIds::new(tmdb, imdb, None).expect("valid provider ids")
    }

    fn copy_titled(
        server: &ServerKey,
        id: &str,
        tmdb: Option<&str>,
        imdb: Option<&str>,
        title: &str,
        played: bool,
        favorite: bool,
    ) -> MediaCopy {
        MediaCopy::new(
            item(server, id),
            providers(tmdb, imdb),
            title,
            UserDataSnapshot::new(played, favorite),
        )
        .expect("valid copy")
    }

    fn copy(server: &ServerKey, id: &str, tmdb: Option<&str>, played: bool) -> MediaCopy {
        copy_titled(server, id, tmdb, None, id, played, false)
    }

    fn linked(profile: &ProfileKey, servers: &[&ServerKey]) -> LinkedServers {
        let mut links = LinkedServers::new(profile.clone());
        for (index, server) in servers.iter().enumerate() {
            let name = format!("Server {}", index + 1);
            let mut entry = LinkedServer::new((*server).clone(), &name, None).expect("linked");
            entry.set_connection(ServerConnection::Online);
            links.link(entry).expect("link");
        }
        links
    }

    /// Sign in to every server in order. The last one is active.
    fn session(profile: &ProfileKey, servers: &[&ServerKey]) -> ScopeBoundary {
        let mut boundary = ScopeBoundary::new();
        for server in servers {
            boundary.signed_in(profile.clone(), (*server).clone());
        }
        boundary
    }

    fn group_of(index: &MergeIndex, source: &ScopedItemId) -> MergedGroup {
        index.group_for(source).expect("group present").clone()
    }

    #[test]
    fn same_raw_item_id_on_two_servers_is_two_scopes_and_a_crossed_response_is_refused() {
        let a = server(GUID_A);
        let b = server(GUID_B);
        let profile = profile("main");
        let links = linked(&profile, &[&a, &b]);
        let mut boundary = session(&profile, &[&a, &b]);
        boundary.switch_server(a.clone()).expect("a is signed in");
        let tag_a = boundary.tag_for(&a).expect("tag a");
        let tag_b = boundary.tag_for(&b).expect("tag b");
        let mut index = MergeIndex::new(profile.clone());

        assert_ne!(
            item(&a, "same-id"),
            item(&b, "same-id"),
            "a raw id alone must not identify an item"
        );
        assert!(matches!(
            index.ingest(&tag_a, &boundary, &links, copy(&a, "same-id", None, false)),
            IngestOutcome::NewGroup(0)
        ));
        // A response tagged A that carries a B-scoped item is a crossed response.
        assert_eq!(
            index.ingest(&tag_a, &boundary, &links, copy(&b, "same-id", None, false)),
            IngestOutcome::Rejected(IngestRejection::ItemServerMismatch)
        );
        assert!(matches!(
            index.ingest(&tag_b, &boundary, &links, copy(&b, "same-id", None, false)),
            IngestOutcome::NewGroup(1)
        ));
        assert_eq!(index.len(), 2);
        assert_eq!(index.copy_count(), 2);
    }

    #[test]
    fn provider_ids_group_the_same_media_across_servers_and_titles_never_do() {
        let a = server(GUID_A);
        let b = server(GUID_B);
        let profile = profile("main");
        let links = linked(&profile, &[&a, &b]);
        let boundary = session(&profile, &[&a, &b]);
        let tag_a = boundary.tag_for(&a).expect("tag a");
        let tag_b = boundary.tag_for(&b).expect("tag b");
        let mut index = MergeIndex::new(profile.clone());

        assert!(matches!(
            index.ingest(
                &tag_a,
                &boundary,
                &links,
                copy_titled(&a, "a-1", Some("42"), Some("tt1"), "Dune", false, false)
            ),
            IngestOutcome::NewGroup(0)
        ));
        assert!(matches!(
            index.ingest(
                &tag_b,
                &boundary,
                &links,
                copy_titled(
                    &b,
                    "b-1",
                    Some("42"),
                    Some("tt1"),
                    "Dune Part One",
                    false,
                    false
                )
            ),
            IngestOutcome::JoinedGroup(0)
        ));
        let merged = group_of(&index, &item(&a, "a-1"));
        assert_eq!(merged.servers(), vec![&a, &b]);
        assert_eq!(merged.copies().len(), 2);

        // Same title, different provider id: a different card.
        assert!(matches!(
            index.ingest(
                &tag_b,
                &boundary,
                &links,
                copy_titled(&b, "b-2", Some("99"), None, "Dune", false, false)
            ),
            IngestOutcome::NewGroup(1)
        ));
        // No provider ids: only the scoped id groups.
        assert!(matches!(
            index.ingest(&tag_a, &boundary, &links, copy(&a, "a-3", None, false)),
            IngestOutcome::NewGroup(2)
        ));
        assert!(matches!(
            index.ingest(&tag_b, &boundary, &links, copy(&b, "b-3", None, false)),
            IngestOutcome::NewGroup(3)
        ));
    }

    #[test]
    fn provider_priority_is_tmdb_then_imdb_then_tvdb() {
        let a = server(GUID_A);
        let b = server(GUID_B);
        let profile = profile("main");
        let links = linked(&profile, &[&a, &b]);
        let boundary = session(&profile, &[&a, &b]);
        let tag_a = boundary.tag_for(&a).expect("tag a");
        let tag_b = boundary.tag_for(&b).expect("tag b");
        let mut index = MergeIndex::new(profile);

        // A new group is keyed by the highest-priority id the copy carries.
        assert!(matches!(
            index.ingest(
                &tag_a,
                &boundary,
                &links,
                copy_titled(&a, "a-1", Some("42"), Some("tt1"), "x", false, false)
            ),
            IngestOutcome::NewGroup(0)
        ));
        assert!(matches!(
            group_of(&index, &item(&a, "a-1")).key(),
            GroupKey::Provider { provider, .. } if provider.kind() == ProviderKind::Tmdb
        ));

        // Every id is evidence: a copy with only the shared IMDb id joins.
        assert!(matches!(
            index.ingest(
                &tag_b,
                &boundary,
                &links,
                copy_titled(&b, "b-1", None, Some("tt1"), "x", false, false)
            ),
            IngestOutcome::JoinedGroup(0)
        ));

        // No TMDB: IMDb is the next key.
        index.ingest(
            &tag_a,
            &boundary,
            &links,
            copy_titled(&a, "a-2", None, Some("tt9"), "y", false, false),
        );
        assert!(matches!(
            group_of(&index, &item(&a, "a-2")).key(),
            GroupKey::Provider { provider, .. } if provider.kind() == ProviderKind::Imdb
        ));
        assert!(matches!(
            index.ingest(
                &tag_b,
                &boundary,
                &links,
                copy_titled(&b, "b-2", None, Some("tt9"), "y", false, false)
            ),
            IngestOutcome::JoinedGroup(1)
        ));

        // TVDB is the last fallback.
        assert!(matches!(
            index.ingest(
                &tag_a,
                &boundary,
                &links,
                MediaCopy::new(
                    item(&a, "a-3"),
                    ProviderIds::new(None, None, Some("tv7")).expect("ids"),
                    "z",
                    UserDataSnapshot::new(false, false),
                )
                .expect("copy")
            ),
            IngestOutcome::NewGroup(2)
        ));
        assert!(matches!(
            group_of(&index, &item(&a, "a-3")).key(),
            GroupKey::Provider { provider, .. } if provider.kind() == ProviderKind::Tvdb
        ));
    }

    #[test]
    fn profile_switch_rejects_a_delayed_result_for_the_same_server_and_item() {
        let a = server(GUID_A);
        let adult = profile("adult");
        let kids = profile("kids");
        let links = linked(&adult, &[&a]);
        let mut boundary = session(&adult, &[&a]);
        let tag = boundary.tag_for(&a).expect("tag");
        let mut index = MergeIndex::new(adult.clone());
        assert!(matches!(
            index.ingest(&tag, &boundary, &links, copy(&a, "shared", None, false)),
            IngestOutcome::NewGroup(0)
        ));

        assert!(boundary.switch_profile(kids.clone()));
        assert_eq!(
            boundary.check(&tag),
            Err(ScopeRejection::Profile {
                issued: adult.clone(),
                current: Some(kids.clone()),
            })
        );
        assert_eq!(
            index.ingest(&tag, &boundary, &links, copy(&a, "shared", None, true)),
            IngestOutcome::Rejected(IngestRejection::StaleScope),
            "a delayed result for the same server and item cannot enter the new profile"
        );
        assert!(
            index.retain_profile(&boundary),
            "the cached rows are cleared on a profile change"
        );
        assert!(index.is_empty());

        // Switching back does not revive the old tag: the server's epoch moved on.
        boundary.switch_profile(adult.clone());
        boundary.signed_in(adult.clone(), a.clone());
        assert!(matches!(
            boundary.check(&tag),
            Err(ScopeRejection::Epoch { .. })
        ));
    }

    #[test]
    fn sign_out_rejects_delayed_results_and_resigning_in_does_not_revive_them() {
        let a = server(GUID_A);
        let profile = profile("main");
        let links = linked(&profile, &[&a]);
        let mut boundary = session(&profile, &[&a]);
        let tag = boundary.tag_for(&a).expect("tag");
        let mut index = MergeIndex::new(profile.clone());
        index.ingest(&tag, &boundary, &links, copy(&a, "x", None, false));

        boundary.sign_out();
        assert_eq!(boundary.check(&tag), Err(ScopeRejection::SignedOut));
        assert_eq!(
            index.ingest(&tag, &boundary, &links, copy(&a, "x", None, true)),
            IngestOutcome::Rejected(IngestRejection::StaleScope)
        );
        assert!(index.retain_profile(&boundary));

        boundary.signed_in(profile.clone(), a.clone());
        assert!(matches!(
            boundary.check(&tag),
            Err(ScopeRejection::Epoch { .. })
        ));
    }

    #[test]
    fn token_expiry_on_one_server_keeps_the_other_server_valid() {
        let a = server(GUID_A);
        let b = server(GUID_B);
        let profile = profile("main");
        let mut boundary = session(&profile, &[&a, &b]);
        let tag_a = boundary.tag_for(&a).expect("tag a");
        let tag_b = boundary.tag_for(&b).expect("tag b");

        assert_eq!(boundary.server_signed_out(&b), Some(tag_b.epoch()));
        assert!(boundary.accepts(&tag_a));
        assert_eq!(
            boundary.check(&tag_b),
            Err(ScopeRejection::Server { issued: b.clone() })
        );

        // A re-sign-in gets a newer epoch; the old tag stays stale.
        boundary.signed_in(profile, b.clone());
        assert!(matches!(
            boundary.check(&tag_b),
            Err(ScopeRejection::Epoch { .. })
        ));
    }

    #[test]
    fn switching_the_active_server_keeps_every_other_session_valid() {
        let a = server(GUID_A);
        let b = server(GUID_B);
        let profile = profile("main");
        let mut boundary = session(&profile, &[&a, &b]);
        let tag_b = boundary.tag_for(&b).expect("tag b");
        boundary.switch_server(a.clone()).expect("a is signed in");
        assert!(
            boundary.accepts(&tag_b),
            "routing to A must not invalidate B's session"
        );
    }

    #[test]
    fn sync_switches_are_independent_and_off_touches_only_the_source() {
        let a = server(GUID_A);
        let b = server(GUID_B);
        let profile = profile("main");
        let links = linked(&profile, &[&a, &b]);
        let mut boundary = session(&profile, &[&a, &b]);
        boundary.switch_server(a.clone()).expect("a signed in");
        let tag_a = boundary.tag_for(&a).expect("tag a");
        let tag_b = boundary.tag_for(&b).expect("tag b");
        let mut index = MergeIndex::new(profile);
        index.ingest(
            &tag_a,
            &boundary,
            &links,
            copy(&a, "a-1", Some("42"), false),
        );
        index.ingest(
            &tag_b,
            &boundary,
            &links,
            copy(&b, "b-1", Some("42"), false),
        );
        let group = group_of(&index, &item(&a, "a-1"));

        let mut policy = SyncPolicy::new();
        assert!(
            policy.settings().watched_effective(links.len()),
            "two linked servers default the switch on"
        );
        policy.settings_mut().set_watched(false);

        let watched = plan_user_data_sync(
            &boundary,
            &links,
            &policy,
            &group,
            &UserDataIntent::new(UserDataKind::Watched, item(&a, "a-1"), true),
            false,
        );
        assert_eq!(watched.mutations().len(), 1);
        assert_eq!(watched.mutations()[0].server(), &a);
        assert!(
            watched
                .skipped()
                .iter()
                .any(|skip| { skip.server() == &b && skip.reason() == SkipReason::SyncDisabled })
        );

        // Favorite sync is a separate switch and stays on by default.
        let favorites = plan_user_data_sync(
            &boundary,
            &links,
            &policy,
            &group,
            &UserDataIntent::new(UserDataKind::Favorite, item(&a, "a-1"), true),
            false,
        );
        assert_eq!(favorites.mutations().len(), 2);
    }

    #[test]
    fn a_single_linked_server_defaults_the_switches_off() {
        let settings = SyncSettings::new();
        assert!(!settings.watched_effective(1));
        assert!(!settings.favorites_effective(1));
        assert!(settings.watched_effective(2));
    }

    #[test]
    fn offline_target_is_skipped_unless_deferred_and_sign_in_is_never_deferred() {
        let a = server(GUID_A);
        let b = server(GUID_B);
        let profile = profile("main");
        let mut links = linked(&profile, &[&a, &b]);
        let mut boundary = session(&profile, &[&a, &b]);
        boundary.switch_server(a.clone()).expect("a signed in");
        let tag_a = boundary.tag_for(&a).expect("tag a");
        let tag_b = boundary.tag_for(&b).expect("tag b");
        let mut index = MergeIndex::new(profile);
        index.ingest(
            &tag_a,
            &boundary,
            &links,
            copy(&a, "a-1", Some("42"), false),
        );
        index.ingest(
            &tag_b,
            &boundary,
            &links,
            copy(&b, "b-1", Some("42"), false),
        );
        let group = group_of(&index, &item(&a, "a-1"));
        let intent = UserDataIntent::new(UserDataKind::Watched, item(&a, "a-1"), true);
        let policy = SyncPolicy::new();

        links
            .set_connection(&b, ServerConnection::Offline)
            .expect("linked");
        let immediate = plan_user_data_sync(&boundary, &links, &policy, &group, &intent, false);
        assert_eq!(immediate.mutations().len(), 1);
        assert!(
            immediate
                .skipped()
                .iter()
                .any(|skip| skip.server() == &b && skip.reason() == SkipReason::Offline)
        );

        let deferred = plan_user_data_sync(&boundary, &links, &policy, &group, &intent, true);
        assert_eq!(deferred.mutations().len(), 2);
        assert!(
            deferred
                .mutations()
                .iter()
                .find(|planned| planned.server() == &b)
                .is_some_and(PlannedMutation::deferred)
        );

        links
            .set_connection(&b, ServerConnection::SignInRequired)
            .expect("linked");
        let signed_out = plan_user_data_sync(&boundary, &links, &policy, &group, &intent, true);
        assert_eq!(signed_out.mutations().len(), 1);
        assert!(
            signed_out
                .skipped()
                .iter()
                .any(|skip| skip.server() == &b && skip.reason() == SkipReason::SignInRequired)
        );
    }

    #[test]
    fn one_failed_server_does_not_roll_back_the_other() {
        let a = server(GUID_A);
        let b = server(GUID_B);
        let profile = profile("main");
        let links = linked(&profile, &[&a, &b]);
        let mut boundary = session(&profile, &[&a, &b]);
        boundary.switch_server(a.clone()).expect("a signed in");
        let tag_a = boundary.tag_for(&a).expect("tag a");
        let tag_b = boundary.tag_for(&b).expect("tag b");
        let mut index = MergeIndex::new(profile);
        index.ingest(
            &tag_a,
            &boundary,
            &links,
            copy(&a, "a-1", Some("42"), false),
        );
        index.ingest(
            &tag_b,
            &boundary,
            &links,
            copy(&b, "b-1", Some("42"), false),
        );
        let group = group_of(&index, &item(&a, "a-1"));
        let plan = plan_user_data_sync(
            &boundary,
            &links,
            &SyncPolicy::new(),
            &group,
            &UserDataIntent::new(UserDataKind::Watched, item(&a, "a-1"), true),
            false,
        );
        assert_eq!(plan.mutations().len(), 2);
        let planned_a = plan
            .mutations()
            .iter()
            .find(|planned| planned.server() == &a)
            .expect("a planned");
        let planned_b = plan
            .mutations()
            .iter()
            .find(|planned| planned.server() == &b)
            .expect("b planned");

        let result_a = resolve_mutation(
            planned_a,
            UserDataSnapshot::new(false, false),
            MutationAttempt::Applied(UserDataSnapshot::new(true, false)),
        );
        let result_b = resolve_mutation(
            planned_b,
            UserDataSnapshot::new(false, false),
            MutationAttempt::Refused(MutationErrorCode::ServerError),
        );
        let mut report = SyncReport::new(plan.tag().expect("plan tag").clone());
        assert_eq!(report.record(result_a), RecordOutcome::Stored);
        assert_eq!(report.record(result_b), RecordOutcome::Stored);

        let mut ledger = UserDataLedger::new();
        ledger.seed(&copy(&a, "a-1", Some("42"), false));
        ledger.seed(&copy(&b, "b-1", Some("42"), false));
        let summary = ledger
            .apply_report(&boundary, &report)
            .expect("report is current");
        assert_eq!(summary.applied, 1);
        assert_eq!(summary.failed, 1);
        assert!(
            ledger.get(&item(&a, "a-1")).expect("a entry").played,
            "the successful server keeps its new state"
        );
        assert!(
            !ledger.get(&item(&b, "b-1")).expect("b entry").played,
            "the failed server keeps its old state"
        );
        let chips = report.chips();
        assert_eq!(chips.len(), 2);
        assert_eq!(chips[0].server(), &a);
        assert_eq!(chips[0].applied(), 1);
        assert_eq!(chips[1].failed(), 1);
    }

    #[test]
    fn a_conflict_never_overwrites_the_newer_server_state() {
        let a = server(GUID_A);
        let profile = profile("main");
        let links = linked(&profile, &[&a]);
        let mut boundary = session(&profile, &[&a]);
        boundary.switch_server(a.clone()).expect("a signed in");
        let tag_a = boundary.tag_for(&a).expect("tag a");
        let mut index = MergeIndex::new(profile);
        index.ingest(&tag_a, &boundary, &links, copy(&a, "a-1", None, false));
        let group = group_of(&index, &item(&a, "a-1"));
        let plan = plan_user_data_sync(
            &boundary,
            &links,
            &SyncPolicy::new(),
            &group,
            &UserDataIntent::new(UserDataKind::Watched, item(&a, "a-1"), true),
            false,
        );
        let planned = plan.mutations().first().expect("one planned");

        // Someone else marked it played after the user saw it.
        let newer = UserDataSnapshot::new(true, false);
        let result = resolve_mutation(planned, newer, MutationAttempt::Applied(newer));
        assert!(matches!(
            result.outcome(),
            MutationOutcome::Failed {
                failure: MutationFailure::Conflict { server_state },
                ..
            } if *server_state == newer
        ));

        let mut report = SyncReport::new(plan.tag().expect("plan tag").clone());
        report.record(result);
        let mut ledger = UserDataLedger::new();
        ledger.seed(&copy(&a, "a-1", None, false));
        let summary = ledger.apply_report(&boundary, &report).expect("current");
        assert_eq!(summary.conflicts, 1);
        assert!(
            !ledger.get(&item(&a, "a-1")).expect("entry").played,
            "a conflict leaves the ledger untouched for the UI to reconcile"
        );
    }

    #[test]
    fn a_delayed_sync_result_cannot_enter_a_new_profile_ledger() {
        let a = server(GUID_A);
        let main = profile("main");
        let links = linked(&main, &[&a]);
        let mut boundary = session(&main, &[&a]);
        let tag_a = boundary.tag_for(&a).expect("tag a");
        let mut index = MergeIndex::new(main.clone());
        index.ingest(&tag_a, &boundary, &links, copy(&a, "a-1", None, false));
        let group = group_of(&index, &item(&a, "a-1"));
        let plan = plan_user_data_sync(
            &boundary,
            &links,
            &SyncPolicy::new(),
            &group,
            &UserDataIntent::new(UserDataKind::Watched, item(&a, "a-1"), true),
            false,
        );
        let planned = plan.mutations().first().expect("one planned").clone();
        let result = resolve_mutation(
            &planned,
            UserDataSnapshot::new(false, false),
            MutationAttempt::Applied(UserDataSnapshot::new(true, false)),
        );
        let mut report = SyncReport::new(plan.tag().expect("plan tag").clone());
        report.record(result);

        boundary.switch_profile(profile("kids"));
        let mut ledger = UserDataLedger::new();
        ledger.seed(&copy(&a, "a-1", None, false));
        assert!(matches!(
            ledger.apply_report(&boundary, &report),
            Err(ScopeRejection::Profile { .. })
        ));
        assert!(!ledger.get(&item(&a, "a-1")).expect("entry").played);

        // A result from another scope is refused by the report itself.
        let foreign = MutationResult::new(
            tag_a,
            MutationOutcome::Skipped {
                server: a.clone(),
                item: item(&a, "a-1"),
                kind: UserDataKind::Watched,
                reason: SkipReason::Offline,
            },
        );
        boundary.switch_profile(main.clone());
        boundary.signed_in(main, a.clone());
        let current_tag = boundary.tag_for(&a).expect("fresh tag");
        let mut current_report = SyncReport::new(current_tag);
        assert_eq!(current_report.record(foreign), RecordOutcome::WrongScope);
    }

    #[test]
    fn pending_mutations_are_bounded_and_dropped_on_scope_change() {
        let a = server(GUID_A);
        let profile = profile("main");
        let links = linked(&profile, &[&a]);
        let mut boundary = session(&profile, &[&a]);
        let tag = boundary.tag_for(&a).expect("tag");
        let mut index = MergeIndex::new(profile.clone());
        index.ingest(&tag, &boundary, &links, copy(&a, "a-1", None, false));
        let group = group_of(&index, &item(&a, "a-1"));
        let plan = plan_user_data_sync(
            &boundary,
            &links,
            &SyncPolicy::new(),
            &group,
            &UserDataIntent::new(UserDataKind::Watched, item(&a, "a-1"), true),
            false,
        );
        let planned = plan.mutations().first().expect("one planned").clone();

        let mut pending = PendingMutations::new();
        for _ in 0..MAX_PENDING_MUTATIONS {
            assert_eq!(pending.enqueue(planned.clone()), EnqueueOutcome::Accepted);
        }
        assert_eq!(
            pending.enqueue(planned.clone()),
            EnqueueOutcome::ReplacedOldest
        );
        assert_eq!(pending.len(), MAX_PENDING_MUTATIONS);

        assert_eq!(pending.take_current(&boundary).len(), MAX_PENDING_MUTATIONS);
        assert!(pending.is_empty());

        pending.enqueue(planned);
        boundary.sign_out();
        assert!(
            pending.take_current(&boundary).is_empty(),
            "pending work is never replayed after sign-out"
        );
        assert!(pending.is_empty());
    }

    #[test]
    fn legacy_records_migrate_only_with_an_active_server_and_retry_later() {
        let a = server(GUID_A);
        let b = server(GUID_B);
        let migrated = ScopedRecord::migrate(LegacyRecord::new("raw-id", "payload"), Some(&a))
            .expect("active server scopes the record");
        assert_eq!(migrated.version(), SCOPED_RECORD_VERSION);
        assert_eq!(migrated.item(), &item(&a, "raw-id"));
        assert_eq!(migrated.value(), &"payload");

        let quarantined = ScopedRecord::migrate(LegacyRecord::new("raw-id", "payload"), None)
            .expect_err("no active server");
        assert_eq!(quarantined.issue(), MigrationIssue::NoActiveServer);
        assert_eq!(quarantined.raw_item_id(), "raw-id");
        assert_eq!(quarantined.value(), &"payload");

        let retried = ScopedRecord::migrate(quarantined.into_legacy(), Some(&b))
            .expect("retry after sign-in");
        assert_eq!(retried.item(), &item(&b, "raw-id"));
    }

    #[test]
    fn merge_is_bounded_per_group_and_per_index() {
        let a = server(GUID_A);
        let b = server(GUID_B);
        let profile = profile("main");
        let links = linked(&profile, &[&a, &b]);
        let boundary = session(&profile, &[&a, &b]);
        let tag = boundary.tag_for(&a).expect("tag a");
        let mut index = MergeIndex::new(profile);

        for copy_index in 0..MAX_COPIES_PER_GROUP {
            let id = format!("copy-{copy_index}");
            assert!(matches!(
                index.ingest(&tag, &boundary, &links, copy(&a, &id, Some("42"), false)),
                IngestOutcome::NewGroup(0) | IngestOutcome::JoinedGroup(0)
            ));
        }
        assert_eq!(
            index.ingest(
                &tag,
                &boundary,
                &links,
                copy(&a, "overflow", Some("42"), false)
            ),
            IngestOutcome::CopyOverflow(0)
        );
        let group = index.groups().first().expect("group");
        assert_eq!(group.copies().len(), MAX_COPIES_PER_GROUP);
        assert_eq!(group.dropped_copies(), 1);
    }

    #[test]
    fn a_repeated_copy_refreshes_its_own_scope_only() {
        let a = server(GUID_A);
        let b = server(GUID_B);
        let profile = profile("main");
        let links = linked(&profile, &[&a, &b]);
        let boundary = session(&profile, &[&a, &b]);
        let tag_a = boundary.tag_for(&a).expect("tag a");
        let mut index = MergeIndex::new(profile);

        index.ingest(&tag_a, &boundary, &links, copy(&a, "same", None, false));
        assert_eq!(
            index.ingest(&tag_a, &boundary, &links, copy(&a, "same", None, true)),
            IngestOutcome::UpdatedCopy(0)
        );
        assert!(
            index
                .group_for(&item(&a, "same"))
                .and_then(MergedGroup::primary)
                .is_some_and(|copy| copy.user_data().played)
        );
        assert!(
            index.group_for(&item(&b, "same")).is_none(),
            "refreshing A never creates a B entry"
        );
    }

    #[test]
    fn unlinked_server_results_are_refused_and_unlinking_drops_only_its_rows() {
        let a = server(GUID_A);
        let b = server(GUID_B);
        let profile = profile("main");
        let mut links = linked(&profile, &[&a, &b]);
        let boundary = session(&profile, &[&a, &b]);
        let tag_a = boundary.tag_for(&a).expect("tag a");
        let tag_b = boundary.tag_for(&b).expect("tag b");
        let mut index = MergeIndex::new(profile);
        index.ingest(&tag_a, &boundary, &links, copy(&a, "a-1", None, false));
        index.ingest(&tag_b, &boundary, &links, copy(&b, "b-1", None, false));
        assert_eq!(index.len(), 2);

        links.unlink(&b).expect("unlink b");
        assert_eq!(
            index.ingest(&tag_b, &boundary, &links, copy(&b, "b-2", None, false)),
            IngestOutcome::Rejected(IngestRejection::ServerNotLinked)
        );
        assert_eq!(index.retain_linked(&links), 1);
        assert_eq!(index.len(), 1);
        assert!(index.group_for(&item(&a, "a-1")).is_some());
        assert!(index.group_for(&item(&b, "b-1")).is_none());
    }

    #[test]
    fn url_fallback_keys_are_stable_opaque_and_distinct_from_guids() {
        let guid = server(GUID_A);
        let first = ServerKey::from_base_url("https://media.example/jellyfin/").expect("url");
        let second = ServerKey::from_base_url("HTTPS://MEDIA.EXAMPLE/jellyfin").expect("url");
        assert_eq!(first, second);
        assert!(first.is_url_fallback());
        assert!(!guid.is_url_fallback());
        assert_ne!(first, guid);
        assert!(!first.as_str().contains("media.example"));
        assert_ne!(
            first,
            ServerKey::from_base_url("https://other.example").expect("other")
        );
        assert_ne!(
            ServerKey::from_base_url("https://media.example/Library").expect("upper path"),
            ServerKey::from_base_url("https://media.example/library").expect("lower path"),
            "path case is significant for a deployment"
        );
        assert!(ServerKey::from_guid("not-a-guid").is_err());
        assert!(ServerKey::from_base_url("ftp://media.example").is_err());
        assert!(ProfileKey::parse("Main").is_err());
        assert!(ProfileKey::parse("").is_err());
        assert!(ProfileKey::parse(&"x".repeat(33)).is_err());
    }

    #[test]
    fn linked_servers_are_bounded_and_active_falls_back_on_removal() {
        let profile = profile("main");
        let mut links = LinkedServers::new(profile);
        for index in 0..MAX_LINKED_SERVERS {
            let guid = format!("00000000-0000-4000-8000-{index:012x}");
            let server = server(&guid);
            let entry = LinkedServer::new(server, "Server", None).expect("linked");
            links.link(entry).expect("link");
        }
        let extra = server(GUID_C);
        let entry = LinkedServer::new(extra, "Extra", None).expect("linked");
        assert_eq!(links.link(entry), Err(ScopeError::LinkedServerLimit));

        let first = links.entries()[0].server().clone();
        let active_before = links.active().cloned().expect("active");
        links.unlink(&first).expect("unlink");
        if active_before == first {
            assert_eq!(links.active(), Some(links.entries()[0].server()));
        }
        let mut saved = std::collections::BTreeSet::new();
        saved.insert(links.entries()[0].server().clone());
        let before = links.len();
        assert_eq!(links.retain_saved(&saved), before - 1);
        assert_eq!(links.len(), 1);
    }

    #[test]
    fn an_epoch_is_bound_to_one_server_and_cannot_be_replayed_on_another() {
        let a = server(GUID_A);
        let b = server(GUID_B);
        let profile = profile("main");
        let mut boundary = session(&profile, &[&a]);
        let tag_a = boundary.tag_for(&a).expect("tag a");
        boundary.signed_in(profile, b.clone());
        // The forged tag carries A's epoch but names B. B has a newer epoch.
        let forged = ScopeTag::new(tag_a.profile().clone(), b.clone(), tag_a.epoch());
        assert!(matches!(
            boundary.check(&forged),
            Err(ScopeRejection::Epoch { server, .. }) if server == b
        ));
        assert!(boundary.accepts(&tag_a), "A's own session is untouched");
    }

    #[test]
    fn a_delayed_result_after_one_server_signs_out_is_rejected_while_the_other_stays() {
        let a = server(GUID_A);
        let b = server(GUID_B);
        let profile = profile("main");
        let links = linked(&profile, &[&a, &b]);
        let mut boundary = session(&profile, &[&a, &b]);
        let tag_a = boundary.tag_for(&a).expect("tag a");
        let tag_b = boundary.tag_for(&b).expect("tag b");
        let mut index = MergeIndex::new(profile);
        index.ingest(&tag_b, &boundary, &links, copy(&b, "b-1", None, false));
        boundary.server_signed_out(&a);
        assert_eq!(
            index.ingest(&tag_a, &boundary, &links, copy(&a, "a-1", None, false)),
            IngestOutcome::Rejected(IngestRejection::StaleScope)
        );
        assert!(matches!(
            index.ingest(&tag_b, &boundary, &links, copy(&b, "b-2", None, false)),
            IngestOutcome::NewGroup(1)
        ));
        assert_eq!(index.len(), 2);
    }

    #[test]
    fn a_plan_from_another_source_server_or_profile_is_refused() {
        let a = server(GUID_A);
        let b = server(GUID_B);
        let main = profile("main");
        let links = linked(&main, &[&a, &b]);
        let mut boundary = session(&main, &[&a, &b]);
        boundary.switch_server(b.clone()).expect("b signed in");
        let tag_a = boundary.tag_for(&a).expect("tag a");
        let tag_b = boundary.tag_for(&b).expect("tag b");
        let mut index = MergeIndex::new(main);
        index.ingest(
            &tag_a,
            &boundary,
            &links,
            copy(&a, "a-1", Some("42"), false),
        );
        index.ingest(
            &tag_b,
            &boundary,
            &links,
            copy(&b, "b-1", Some("42"), false),
        );
        let group = group_of(&index, &item(&a, "a-1"));
        let intent = UserDataIntent::new(UserDataKind::Watched, item(&a, "a-1"), true);

        let plan = plan_user_data_sync(
            &boundary,
            &links,
            &SyncPolicy::new(),
            &group,
            &intent,
            false,
        );
        assert_eq!(plan.rejection(), Some(&SyncRejection::SourceServerMismatch));

        let missing = UserDataIntent::new(UserDataKind::Watched, item(&a, "missing"), true);
        let plan = plan_user_data_sync(
            &boundary,
            &links,
            &SyncPolicy::new(),
            &group,
            &missing,
            false,
        );
        assert_eq!(plan.rejection(), Some(&SyncRejection::SourceNotInGroup));

        boundary.sign_out();
        let plan = plan_user_data_sync(
            &boundary,
            &links,
            &SyncPolicy::new(),
            &group,
            &intent,
            false,
        );
        assert_eq!(plan.rejection(), Some(&SyncRejection::SignedOut));
    }

    #[test]
    fn an_explicit_target_set_excludes_a_linked_server() {
        let a = server(GUID_A);
        let b = server(GUID_B);
        let profile = profile("main");
        let links = linked(&profile, &[&a, &b]);
        let mut boundary = session(&profile, &[&a, &b]);
        boundary.switch_server(a.clone()).expect("a signed in");
        let tag_a = boundary.tag_for(&a).expect("tag a");
        let tag_b = boundary.tag_for(&b).expect("tag b");
        let mut index = MergeIndex::new(profile);
        index.ingest(
            &tag_a,
            &boundary,
            &links,
            copy(&a, "a-1", Some("42"), false),
        );
        index.ingest(
            &tag_b,
            &boundary,
            &links,
            copy(&b, "b-1", Some("42"), false),
        );
        let group = group_of(&index, &item(&a, "a-1"));

        let mut policy = SyncPolicy::new();
        policy.targets_mut().set_all_linked(false);
        policy
            .targets_mut()
            .include(a.clone())
            .expect("target fits");
        let plan = plan_user_data_sync(
            &boundary,
            &links,
            &policy,
            &group,
            &UserDataIntent::new(UserDataKind::Watched, item(&a, "a-1"), true),
            false,
        );
        assert_eq!(plan.mutations().len(), 1);
        assert!(
            plan.skipped()
                .iter()
                .any(|skip| skip.server() == &b && skip.reason() == SkipReason::NotTargeted)
        );
    }

    #[test]
    fn scoped_copy_survives_rejected_rekey_and_index_shifts() {
        let a = server(GUID_A);
        let profile = profile("main");
        let links = linked(&profile, &[&a]);
        let boundary = session(&profile, &[&a]);
        let tag = boundary.tag_for(&a).expect("tag");
        let mut index = MergeIndex::new(profile);
        let scoped = copy(&a, "local", None, false);
        let known = copy_titled(&a, "known", Some("42"), Some("tt1"), "Known", false, false);
        let conflict = copy_titled(&a, "local", Some("42"), Some("tt2"), "Local", false, false);
        assert_eq!(
            index.ingest(&tag, &boundary, &links, scoped.clone()),
            IngestOutcome::NewGroup(0)
        );
        assert_eq!(
            index.ingest(&tag, &boundary, &links, known.clone()),
            IngestOutcome::NewGroup(1)
        );
        assert_eq!(
            index.ingest(&tag, &boundary, &links, conflict),
            IngestOutcome::Rejected(IngestRejection::ConflictingProviderIds)
        );
        // Removal shifted the known group, then rollback appended the scoped copy.
        assert_eq!(
            index.ingest(&tag, &boundary, &links, known),
            IngestOutcome::UpdatedCopy(0)
        );
        assert_eq!(
            index.ingest(&tag, &boundary, &links, scoped.clone()),
            IngestOutcome::UpdatedCopy(1)
        );
        assert_eq!(
            index.ingest(
                &tag,
                &boundary,
                &links,
                copy(&a, "local", Some("42"), false)
            ),
            IngestOutcome::UpdatedCopy(0)
        );
        assert_eq!(index.len(), 1);
        assert_eq!(
            index.ingest(&tag, &boundary, &links, scoped),
            IngestOutcome::UpdatedCopy(1)
        );
        let local = item(&a, "local");
        let group = index.group_for(&local).expect("restored scoped group");
        assert_eq!(group.key(), &GroupKey::Scoped(local));
        assert_eq!(group.copies().len(), 1);
        assert_eq!(index.copy_count(), 2);
    }

    /// cargo test -p kattri-client-core --release --test linked_scope bench_ingest -- --ignored --nocapture
    #[test]
    #[ignore = "manual timing of linked-library ingest"]
    fn bench_ingest() {
        let a = server(GUID_A);
        let profile = profile("main");
        let links = linked(&profile, &[&a]);
        let mut offline = links.clone();
        offline
            .set_connection(&a, ServerConnection::Offline)
            .expect("linked");
        let boundary = session(&profile, &[&a]);
        let tag = boundary.tag_for(&a).expect("tag");
        let mut signed_out = boundary.clone();
        signed_out.server_signed_out(&a);

        for (count, case) in [
            (100, "scoped"),
            (1_000, "scoped"),
            (5_000, "scoped"),
            (5_000, "mixed"),
            (5_000, "provider"),
            (5_000, "offline"),
            (5_000, "stale"),
        ] {
            let rows: Vec<_> = (1..=count)
                .map(|i| {
                    let provider = case == "provider" || (case == "mixed" && i % 2 == 0);
                    let tmdb = provider.then(|| i.to_string());
                    copy(&a, &format!("{i:032x}"), tmdb.as_deref(), false)
                })
                .collect();
            let mut index = MergeIndex::new(profile.clone());
            let (scope, servers) = match case {
                "offline" => (&boundary, &offline),
                "stale" => (&signed_out, &links),
                _ => (&boundary, &links),
            };
            let input = rows.clone();
            let start = std::time::Instant::now();
            for row in input {
                std::hint::black_box(index.ingest(&tag, scope, servers, row));
            }
            let elapsed = start.elapsed();
            let expected = if case == "stale" { 0 } else { count };
            assert_eq!(index.len(), expected);
            assert_eq!(index.copy_count(), expected);
            println!("{case} {count} {} ns", elapsed.as_nanos());
        }
    }

    #[test]
    fn group_and_report_bounds_hold() {
        let a = server(GUID_A);
        let profile = profile("main");
        let links = linked(&profile, &[&a]);
        let boundary = session(&profile, &[&a]);
        let tag = boundary.tag_for(&a).expect("tag");
        let mut index = MergeIndex::new(profile);
        for item_index in 0..MAX_MERGED_GROUPS {
            let id = format!("item-{item_index}");
            assert!(matches!(
                index.ingest(&tag, &boundary, &links, copy(&a, &id, None, false)),
                IngestOutcome::NewGroup(_)
            ));
        }
        assert_eq!(
            index.ingest(&tag, &boundary, &links, copy(&a, "one-more", None, false)),
            IngestOutcome::GroupLimit
        );
        assert_eq!(index.len(), MAX_MERGED_GROUPS);

        let mut report = SyncReport::new(tag);
        for _ in 0..MAX_SYNC_RESULTS {
            let result = MutationResult::new(
                report.tag().clone(),
                MutationOutcome::Skipped {
                    server: a.clone(),
                    item: item(&a, "x"),
                    kind: UserDataKind::Watched,
                    reason: SkipReason::Offline,
                },
            );
            assert_eq!(report.record(result), RecordOutcome::Stored);
        }
        let overflow = MutationResult::new(
            report.tag().clone(),
            MutationOutcome::Skipped {
                server: a.clone(),
                item: item(&a, "x"),
                kind: UserDataKind::Watched,
                reason: SkipReason::Offline,
            },
        );
        assert_eq!(report.record(overflow), RecordOutcome::Overflow);
        assert_eq!(report.dropped(), 1);
    }

    #[test]
    fn plan_skips_become_per_server_chips() {
        let a = server(GUID_A);
        let b = server(GUID_B);
        let profile = profile("main");
        let mut links = linked(&profile, &[&a, &b]);
        let mut boundary = session(&profile, &[&a, &b]);
        boundary.switch_server(a.clone()).expect("a signed in");
        let tag_a = boundary.tag_for(&a).expect("tag a");
        let tag_b = boundary.tag_for(&b).expect("tag b");
        let mut index = MergeIndex::new(profile);
        index.ingest(
            &tag_a,
            &boundary,
            &links,
            copy(&a, "a-1", Some("42"), false),
        );
        index.ingest(
            &tag_b,
            &boundary,
            &links,
            copy(&b, "b-1", Some("42"), false),
        );
        let group = group_of(&index, &item(&a, "a-1"));
        links
            .set_connection(&b, ServerConnection::SignInRequired)
            .expect("linked");
        let policy = SyncPolicy::new();
        let plan = plan_user_data_sync(
            &boundary,
            &links,
            &policy,
            &group,
            &UserDataIntent::new(UserDataKind::Watched, item(&a, "a-1"), true),
            false,
        );
        let mut report = SyncReport::new(plan.tag().expect("tag").clone());
        assert_eq!(report.record_plan_skips(&plan), 1);
        let chips = report.chips();
        assert_eq!(chips.len(), 1);
        assert_eq!(chips[0].server(), &b);
        assert_eq!(chips[0].skipped(), 1);
    }
}

mod adversarial {
    use kattri_client_core::linked_scope::*;

    const GUID_A: &str = "11111111-2222-4333-8444-555555555555";
    const GUID_B: &str = "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee";
    const GUID_C: &str = "01234567-89ab-4def-8123-456789abcdef";

    fn server(guid: &str) -> ServerKey {
        ServerKey::from_guid(guid).expect("valid server guid")
    }

    fn profile(name: &str) -> ProfileKey {
        ProfileKey::parse(name).expect("valid profile")
    }

    fn item(server: &ServerKey, id: &str) -> ScopedItemId {
        ScopedItemId::new(server.clone(), id).expect("valid item id")
    }

    fn providers(tmdb: Option<&str>, imdb: Option<&str>) -> ProviderIds {
        ProviderIds::new(tmdb, imdb, None).expect("valid provider ids")
    }

    fn media_copy(
        server: &ServerKey,
        id: &str,
        tmdb: Option<&str>,
        imdb: Option<&str>,
        played: bool,
    ) -> MediaCopy {
        MediaCopy::new(
            item(server, id),
            providers(tmdb, imdb),
            id,
            UserDataSnapshot::new(played, false),
        )
        .expect("valid copy")
    }

    fn movie_copy(
        server: &ServerKey,
        id: &str,
        tmdb: Option<&str>,
        imdb: Option<&str>,
        played: bool,
    ) -> MediaCopy {
        media_copy(server, id, tmdb, imdb, played).with_media(MediaKind::Movie)
    }

    fn series_copy(
        server: &ServerKey,
        id: &str,
        tmdb: Option<&str>,
        imdb: Option<&str>,
        played: bool,
    ) -> MediaCopy {
        media_copy(server, id, tmdb, imdb, played).with_media(MediaKind::Series)
    }

    fn linked(profile: &ProfileKey, servers: &[&ServerKey]) -> LinkedServers {
        let mut links = LinkedServers::new(profile.clone());
        for (index, server) in servers.iter().enumerate() {
            let name = format!("Server {}", index + 1);
            let mut entry = LinkedServer::new((*server).clone(), &name, None).expect("linked");
            entry.set_connection(ServerConnection::Online);
            links.link(entry).expect("link");
        }
        links
    }

    /// Sign in to every server in order. The last one is active.
    fn session(profile: &ProfileKey, servers: &[&ServerKey]) -> ScopeBoundary {
        let mut boundary = ScopeBoundary::new();
        for server in servers {
            boundary.signed_in(profile.clone(), (*server).clone());
        }
        boundary
    }

    fn group_of(index: &MergeIndex, source: &ScopedItemId) -> MergedGroup {
        index.group_for(source).expect("group present").clone()
    }

    fn watched_plan(
        boundary: &ScopeBoundary,
        links: &LinkedServers,
        group: &MergedGroup,
        source: &ScopedItemId,
        desired: bool,
    ) -> SyncPlan {
        plan_user_data_sync(
            boundary,
            links,
            &SyncPolicy::new(),
            group,
            &UserDataIntent::new(UserDataKind::Watched, source.clone(), desired),
            false,
        )
    }

    // ---------------------------------------------------------------------------
    // Preserved isolation: these pass in both models.
    // ---------------------------------------------------------------------------

    #[test]
    fn same_raw_item_id_on_two_servers_stays_two_scopes() {
        let a = server(GUID_A);
        let b = server(GUID_B);
        let p = profile("main");
        let links = linked(&p, &[&a, &b]);
        let mut boundary = session(&p, &[&a, &b]);
        boundary.switch_server(a.clone()).expect("a is signed in");
        let tag_a = boundary.tag_for(&a).expect("tag a");
        let tag_b = boundary.tag_for(&b).expect("tag b");
        let mut index = MergeIndex::new(p);

        assert!(matches!(
            index.ingest(
                &tag_a,
                &boundary,
                &links,
                media_copy(&a, "same", None, None, false)
            ),
            IngestOutcome::NewGroup(0)
        ));
        assert!(matches!(
            index.ingest(
                &tag_b,
                &boundary,
                &links,
                media_copy(&b, "same", None, None, false)
            ),
            IngestOutcome::NewGroup(1)
        ));

        let group = group_of(&index, &item(&a, "same"));
        let plan = watched_plan(&boundary, &links, &group, &item(&a, "same"), true);
        assert_eq!(plan.mutations().len(), 1);
        assert_eq!(plan.mutations()[0].server(), &a);
    }

    #[test]
    fn a_crossed_response_is_refused() {
        let a = server(GUID_A);
        let b = server(GUID_B);
        let p = profile("main");
        let links = linked(&p, &[&a, &b]);
        let boundary = session(&p, &[&a, &b]);
        let tag_a = boundary.tag_for(&a).expect("tag a");
        let mut index = MergeIndex::new(p);

        assert_eq!(
            index.ingest(
                &tag_a,
                &boundary,
                &links,
                media_copy(&b, "b-1", None, None, false)
            ),
            IngestOutcome::Rejected(IngestRejection::ItemServerMismatch)
        );
        assert!(index.is_empty());
    }

    #[test]
    fn missing_provider_ids_never_merge_by_title() {
        let a = server(GUID_A);
        let b = server(GUID_B);
        let p = profile("main");
        let links = linked(&p, &[&a, &b]);
        let mut boundary = session(&p, &[&a, &b]);
        boundary.switch_server(a.clone()).expect("a is signed in");
        let tag_a = boundary.tag_for(&a).expect("tag a");
        let tag_b = boundary.tag_for(&b).expect("tag b");
        let mut index = MergeIndex::new(p);

        let dune_a = MediaCopy::new(
            item(&a, "a-1"),
            ProviderIds::default(),
            "Dune",
            UserDataSnapshot::new(false, false),
        )
        .expect("copy");
        let dune_b = MediaCopy::new(
            item(&b, "b-1"),
            ProviderIds::default(),
            "Dune",
            UserDataSnapshot::new(false, false),
        )
        .expect("copy");
        assert!(matches!(
            index.ingest(&tag_a, &boundary, &links, dune_a),
            IngestOutcome::NewGroup(0)
        ));
        assert!(matches!(
            index.ingest(&tag_b, &boundary, &links, dune_b),
            IngestOutcome::NewGroup(1)
        ));

        let group = group_of(&index, &item(&a, "a-1"));
        let plan = watched_plan(&boundary, &links, &group, &item(&a, "a-1"), true);
        assert_eq!(plan.mutations().len(), 1);
    }

    #[test]
    fn the_same_number_in_different_provider_kinds_is_different() {
        let a = server(GUID_A);
        let b = server(GUID_B);
        let p = profile("main");
        let links = linked(&p, &[&a, &b]);
        let boundary = session(&p, &[&a, &b]);
        let tag_a = boundary.tag_for(&a).expect("tag a");
        let tag_b = boundary.tag_for(&b).expect("tag b");
        let mut index = MergeIndex::new(p);

        assert!(matches!(
            index.ingest(
                &tag_a,
                &boundary,
                &links,
                movie_copy(&a, "a-1", Some("100"), None, false)
            ),
            IngestOutcome::NewGroup(0)
        ));
        assert!(matches!(
            index.ingest(
                &tag_b,
                &boundary,
                &links,
                movie_copy(&b, "b-1", None, Some("100"), false)
            ),
            IngestOutcome::NewGroup(1)
        ));
    }

    #[test]
    fn refreshing_the_same_copy_updates_in_place() {
        let a = server(GUID_A);
        let p = profile("main");
        let links = linked(&p, &[&a]);
        let boundary = session(&p, &[&a]);
        let tag = boundary.tag_for(&a).expect("tag");
        let mut index = MergeIndex::new(p);

        assert!(matches!(
            index.ingest(
                &tag,
                &boundary,
                &links,
                movie_copy(&a, "a-1", Some("5"), None, false)
            ),
            IngestOutcome::NewGroup(0)
        ));
        assert_eq!(
            index.ingest(
                &tag,
                &boundary,
                &links,
                movie_copy(&a, "a-1", Some("5"), None, true)
            ),
            IngestOutcome::UpdatedCopy(0)
        );
        let group = group_of(&index, &item(&a, "a-1"));
        assert_eq!(group.copies().len(), 1);
        assert!(group.primary().is_some_and(|copy| copy.user_data().played));
    }

    // ---------------------------------------------------------------------------
    // F1: equal numeric TMDB id, different media type.
    // ---------------------------------------------------------------------------

    #[test]
    fn bug_equal_tmdb_on_a_movie_and_a_series_must_not_merge_or_fan_out() {
        let a = server(GUID_A);
        let b = server(GUID_B);
        let p = profile("main");
        let links = linked(&p, &[&a, &b]);
        let mut boundary = session(&p, &[&a, &b]);
        boundary.switch_server(a.clone()).expect("a is signed in");
        let tag_a = boundary.tag_for(&a).expect("tag a");
        let tag_b = boundary.tag_for(&b).expect("tag b");
        let mut index = MergeIndex::new(p);

        assert!(matches!(
            index.ingest(
                &tag_a,
                &boundary,
                &links,
                movie_copy(&a, "movie", Some("100"), None, false)
            ),
            IngestOutcome::NewGroup(0)
        ));
        let outcome = index.ingest(
            &tag_b,
            &boundary,
            &links,
            series_copy(&b, "series", Some("100"), None, false),
        );

        assert!(
            matches!(outcome, IngestOutcome::NewGroup(1)),
            "a movie TMDB id must not identify a series"
        );
        let group = group_of(&index, &item(&a, "movie"));
        let plan = watched_plan(&boundary, &links, &group, &item(&a, "movie"), true);
        assert_eq!(plan.mutations().len(), 1);
        assert_eq!(plan.mutations()[0].server(), &a);
    }

    // ---------------------------------------------------------------------------
    // F2: conflicting provider ids under one shared id.
    // ---------------------------------------------------------------------------

    #[test]
    fn bug_conflicting_ids_under_one_tmdb_id_must_not_merge() {
        let a = server(GUID_A);
        let b = server(GUID_B);
        let p = profile("main");
        let links = linked(&p, &[&a, &b]);
        let mut boundary = session(&p, &[&a, &b]);
        boundary.switch_server(a.clone()).expect("a is signed in");
        let tag_a = boundary.tag_for(&a).expect("tag a");
        let tag_b = boundary.tag_for(&b).expect("tag b");
        let mut index = MergeIndex::new(p);

        assert!(matches!(
            index.ingest(
                &tag_a,
                &boundary,
                &links,
                movie_copy(&a, "a-1", Some("100"), Some("tt111"), false)
            ),
            IngestOutcome::NewGroup(0)
        ));
        let outcome = index.ingest(
            &tag_b,
            &boundary,
            &links,
            movie_copy(&b, "b-1", Some("100"), Some("tt222"), false),
        );

        assert_eq!(
            outcome,
            IngestOutcome::Rejected(IngestRejection::ConflictingProviderIds)
        );
        let group = group_of(&index, &item(&a, "a-1"));
        let plan = watched_plan(&boundary, &links, &group, &item(&a, "a-1"), true);
        assert_eq!(plan.mutations().len(), 1);
    }

    #[test]
    fn partial_coverage_still_merges_when_the_shared_id_agrees() {
        let a = server(GUID_A);
        let b = server(GUID_B);
        let p = profile("main");
        let links = linked(&p, &[&a, &b]);
        let boundary = session(&p, &[&a, &b]);
        let tag_a = boundary.tag_for(&a).expect("tag a");
        let tag_b = boundary.tag_for(&b).expect("tag b");
        let mut index = MergeIndex::new(p);

        index.ingest(
            &tag_a,
            &boundary,
            &links,
            movie_copy(&a, "a-1", Some("100"), Some("tt111"), false),
        );
        assert!(matches!(
            index.ingest(
                &tag_b,
                &boundary,
                &links,
                movie_copy(&b, "b-1", Some("100"), None, false)
            ),
            IngestOutcome::JoinedGroup(0)
        ));
    }

    // ---------------------------------------------------------------------------
    // F3: mixed provider coverage.
    // ---------------------------------------------------------------------------

    #[test]
    fn bug_a_bridging_copy_should_link_mixed_provider_coverage() {
        let a = server(GUID_A);
        let b = server(GUID_B);
        let p = profile("main");
        let links = linked(&p, &[&a, &b]);
        let boundary = session(&p, &[&a, &b]);
        let tag_a = boundary.tag_for(&a).expect("tag a");
        let tag_b = boundary.tag_for(&b).expect("tag b");
        let mut index = MergeIndex::new(p);

        // A has TMDB and IMDb; B has only IMDb. The shared IMDb id is evidence.
        index.ingest(
            &tag_a,
            &boundary,
            &links,
            movie_copy(&a, "a-1", Some("100"), Some("tt9"), false),
        );
        let outcome = index.ingest(
            &tag_b,
            &boundary,
            &links,
            movie_copy(&b, "b-1", None, Some("tt9"), false),
        );

        assert!(
            matches!(outcome, IngestOutcome::JoinedGroup(0)),
            "every provider id is evidence, not only the first"
        );
    }

    #[test]
    fn no_shared_provider_id_stays_separate() {
        let a = server(GUID_A);
        let b = server(GUID_B);
        let p = profile("main");
        let links = linked(&p, &[&a, &b]);
        let boundary = session(&p, &[&a, &b]);
        let tag_a = boundary.tag_for(&a).expect("tag a");
        let tag_b = boundary.tag_for(&b).expect("tag b");
        let mut index = MergeIndex::new(p);

        assert!(matches!(
            index.ingest(
                &tag_a,
                &boundary,
                &links,
                movie_copy(&a, "a-1", Some("100"), None, false)
            ),
            IngestOutcome::NewGroup(0)
        ));
        assert!(matches!(
            index.ingest(
                &tag_b,
                &boundary,
                &links,
                movie_copy(&b, "b-1", None, Some("tt9"), false)
            ),
            IngestOutcome::NewGroup(1)
        ));
    }

    // ---------------------------------------------------------------------------
    // F4: duplicated items on one server, and refresh with corrected ids.
    // ---------------------------------------------------------------------------

    #[test]
    fn bug_a_refreshed_copy_with_new_ids_must_be_regrouped() {
        let a = server(GUID_A);
        let b = server(GUID_B);
        let p = profile("main");
        let links = linked(&p, &[&a, &b]);
        let mut boundary = session(&p, &[&a, &b]);
        boundary.switch_server(a.clone()).expect("a is signed in");
        let tag_a = boundary.tag_for(&a).expect("tag a");
        let tag_b = boundary.tag_for(&b).expect("tag b");
        let mut index = MergeIndex::new(p);

        index.ingest(
            &tag_a,
            &boundary,
            &links,
            movie_copy(&a, "a-1", Some("100"), None, false),
        );
        index.ingest(
            &tag_b,
            &boundary,
            &links,
            movie_copy(&b, "b-1", Some("100"), None, false),
        );
        assert_eq!(
            index.group_for(&item(&a, "a-1")).map(MergedGroup::key),
            index.group_for(&item(&b, "b-1")).map(MergedGroup::key)
        );

        // A corrected response says a-1 is TMDB 200, not 100.
        let refreshed = index.ingest(
            &tag_a,
            &boundary,
            &links,
            movie_copy(&a, "a-1", Some("200"), None, false),
        );

        assert!(matches!(refreshed, IngestOutcome::UpdatedCopy(1)));
        assert_ne!(
            index.group_for(&item(&a, "a-1")).map(MergedGroup::key),
            index.group_for(&item(&b, "b-1")).map(MergedGroup::key)
        );
        let group = group_of(&index, &item(&a, "a-1"));
        let plan = watched_plan(&boundary, &links, &group, &item(&a, "a-1"), true);
        assert_eq!(plan.mutations().len(), 1);

        // A copy first seen without provider ids leaves its scoped group when a
        // later response supplies them.
        index.ingest(
            &tag_a,
            &boundary,
            &links,
            media_copy(&a, "a-2", None, None, false),
        );
        index.ingest(
            &tag_a,
            &boundary,
            &links,
            movie_copy(&a, "a-2", Some("100"), None, false),
        );
        assert_eq!(
            index.group_for(&item(&a, "a-2")).map(MergedGroup::key),
            index.group_for(&item(&b, "b-1")).map(MergedGroup::key),
            "provider ids supplied later must join the provider group"
        );
    }

    #[test]
    fn duplicate_copies_on_one_server_are_each_planned() {
        let a = server(GUID_A);
        let p = profile("main");
        let links = linked(&p, &[&a]);
        let boundary = session(&p, &[&a]);
        let tag = boundary.tag_for(&a).expect("tag");
        let mut index = MergeIndex::new(p);

        // Two library entries of the same media on one server: Jellyfin user data is
        // per item, so both entries need the write. This is only safe while the
        // provider identity itself is correct (F1/F2).
        index.ingest(
            &tag,
            &boundary,
            &links,
            movie_copy(&a, "a-1", Some("5"), None, false),
        );
        assert!(matches!(
            index.ingest(
                &tag,
                &boundary,
                &links,
                movie_copy(&a, "a-2", Some("5"), None, false)
            ),
            IngestOutcome::JoinedGroup(0)
        ));
        let group = group_of(&index, &item(&a, "a-1"));
        let mut policy = SyncPolicy::new();
        policy.settings_mut().set_watched(true);
        let plan = plan_user_data_sync(
            &boundary,
            &links,
            &policy,
            &group,
            &UserDataIntent::new(UserDataKind::Watched, item(&a, "a-1"), true),
            false,
        );
        assert_eq!(plan.mutations().len(), 2);
        assert!(
            plan.mutations()
                .iter()
                .all(|mutation| mutation.server() == &a)
        );
    }

    // ---------------------------------------------------------------------------
    // F5: stale scope.
    // ---------------------------------------------------------------------------

    #[test]
    fn bug_a_copy_from_an_ended_session_must_not_be_a_target() {
        let a = server(GUID_A);
        let b = server(GUID_B);
        let p = profile("main");
        let links = linked(&p, &[&a, &b]);
        let mut boundary = session(&p, &[&a, &b]);
        boundary.switch_server(a.clone()).expect("a is signed in");
        let tag_a = boundary.tag_for(&a).expect("tag a");
        let tag_b = boundary.tag_for(&b).expect("tag b");
        let mut index = MergeIndex::new(p.clone());

        index.ingest(
            &tag_a,
            &boundary,
            &links,
            movie_copy(&a, "a-1", Some("42"), None, false),
        );
        index.ingest(
            &tag_b,
            &boundary,
            &links,
            movie_copy(&b, "b-1", Some("42"), None, false),
        );
        let group = group_of(&index, &item(&a, "a-1"));

        boundary.server_signed_out(&b);
        let plan = watched_plan(&boundary, &links, &group, &item(&a, "a-1"), true);
        assert_eq!(plan.mutations().len(), 1);
        assert!(
            plan.skipped()
                .iter()
                .any(|skip| { skip.server() == &b && skip.reason() == SkipReason::StaleSession })
        );

        // Re-sign-in gives B a newer epoch; the cached copy is from the old one.
        boundary.signed_in(p, b.clone());
        boundary.switch_server(a.clone()).expect("a is signed in");
        let plan = watched_plan(&boundary, &links, &group, &item(&a, "a-1"), true);
        assert_eq!(plan.mutations().len(), 1);
        assert!(
            plan.skipped()
                .iter()
                .any(|skip| { skip.server() == &b && skip.reason() == SkipReason::StaleSession })
        );
    }

    #[test]
    fn bug_a_source_from_an_ended_session_must_not_plan() {
        let a = server(GUID_A);
        let p = profile("main");
        let links = linked(&p, &[&a]);
        let mut boundary = session(&p, &[&a]);
        let tag = boundary.tag_for(&a).expect("tag");
        let mut index = MergeIndex::new(p.clone());
        index.ingest(
            &tag,
            &boundary,
            &links,
            movie_copy(&a, "a-1", Some("7"), None, false),
        );
        let group = group_of(&index, &item(&a, "a-1"));

        // Re-sign-in to the same server: the tag is current, the copy is not.
        boundary.signed_in(p, a.clone());
        let plan = watched_plan(&boundary, &links, &group, &item(&a, "a-1"), true);
        assert_eq!(plan.rejection(), Some(&SyncRejection::StaleSource));
        assert!(plan.mutations().is_empty());
    }

    #[test]
    fn bug_a_result_for_a_resigned_in_target_must_not_apply() {
        let a = server(GUID_A);
        let b = server(GUID_B);
        let p = profile("main");
        let links = linked(&p, &[&a, &b]);
        let mut boundary = session(&p, &[&a, &b]);
        boundary.switch_server(a.clone()).expect("a is signed in");
        let tag_a = boundary.tag_for(&a).expect("tag a");
        let tag_b = boundary.tag_for(&b).expect("tag b");
        let mut index = MergeIndex::new(p.clone());
        index.ingest(
            &tag_a,
            &boundary,
            &links,
            movie_copy(&a, "a-1", Some("42"), None, false),
        );
        index.ingest(
            &tag_b,
            &boundary,
            &links,
            movie_copy(&b, "b-1", Some("42"), None, false),
        );
        let group = group_of(&index, &item(&a, "a-1"));
        let plan = watched_plan(&boundary, &links, &group, &item(&a, "a-1"), true);
        let planned_b = plan
            .mutations()
            .iter()
            .find(|mutation| mutation.server() == &b)
            .expect("b planned")
            .clone();
        let result_b = resolve_mutation(
            &planned_b,
            UserDataSnapshot::new(false, false),
            MutationAttempt::Applied(UserDataSnapshot::new(true, false)),
        );
        let mut report = SyncReport::new(plan.tag().expect("plan tag").clone());
        assert_eq!(report.record(result_b), RecordOutcome::Stored);

        // B's session ends and a new one starts; A's session (the report tag) stays live.
        boundary.server_signed_out(&b);
        boundary.signed_in(p, b.clone());
        boundary.switch_server(a).expect("a is signed in");

        let mut ledger = UserDataLedger::new();
        ledger.seed(&movie_copy(&b, "b-1", Some("42"), None, false));
        let summary = ledger
            .apply_report(&boundary, &report)
            .expect("source scope is current");
        assert_eq!(summary.applied, 0);
        assert_eq!(summary.stale, 1);
        assert!(!ledger.get(&item(&b, "b-1")).expect("entry").played);
    }

    #[test]
    fn bug_pending_work_for_a_resigned_in_target_must_not_replay() {
        let a = server(GUID_A);
        let b = server(GUID_B);
        let p = profile("main");
        let links = linked(&p, &[&a, &b]);
        let mut boundary = session(&p, &[&a, &b]);
        boundary.switch_server(a.clone()).expect("a is signed in");
        let tag_a = boundary.tag_for(&a).expect("tag a");
        let tag_b = boundary.tag_for(&b).expect("tag b");
        let mut index = MergeIndex::new(p.clone());
        index.ingest(
            &tag_a,
            &boundary,
            &links,
            movie_copy(&a, "a-1", Some("42"), None, false),
        );
        index.ingest(
            &tag_b,
            &boundary,
            &links,
            movie_copy(&b, "b-1", Some("42"), None, false),
        );
        let group = group_of(&index, &item(&a, "a-1"));
        let plan = watched_plan(&boundary, &links, &group, &item(&a, "a-1"), true);
        let planned_b = plan
            .mutations()
            .iter()
            .find(|mutation| mutation.server() == &b)
            .expect("b planned")
            .clone();

        let mut pending = PendingMutations::new();
        pending.enqueue(planned_b);
        boundary.server_signed_out(&b);
        boundary.signed_in(p, b.clone());
        boundary.switch_server(a).expect("a is signed in");
        let taken = pending.take_current(&boundary);
        assert!(taken.is_empty());
    }

    #[test]
    fn retain_scope_drops_copies_from_ended_sessions() {
        let a = server(GUID_A);
        let b = server(GUID_B);
        let p = profile("main");
        let links = linked(&p, &[&a, &b]);
        let mut boundary = session(&p, &[&a, &b]);
        let tag_a = boundary.tag_for(&a).expect("tag a");
        let tag_b = boundary.tag_for(&b).expect("tag b");
        let mut index = MergeIndex::new(p);
        index.ingest(
            &tag_a,
            &boundary,
            &links,
            movie_copy(&a, "a-1", Some("42"), None, false),
        );
        index.ingest(
            &tag_b,
            &boundary,
            &links,
            movie_copy(&b, "b-1", Some("42"), None, false),
        );
        boundary.server_signed_out(&b);
        assert_eq!(index.retain_scope(&boundary), 1);
        assert!(index.group_for(&item(&b, "b-1")).is_none());
        assert!(index.group_for(&item(&a, "a-1")).is_some());
    }

    // ---------------------------------------------------------------------------
    // F6: profile isolation at the plan boundary.
    // ---------------------------------------------------------------------------

    #[test]
    fn bug_a_group_from_another_profile_must_not_plan() {
        let a = server(GUID_A);
        let main = profile("main");
        let kids = profile("kids");
        let mut boundary = ScopeBoundary::new();
        boundary.signed_in(main.clone(), a.clone());
        let links_main = linked(&main, &[&a]);
        let tag_main = boundary.tag_for(&a).expect("tag main");
        let mut index = MergeIndex::new(main);
        index.ingest(
            &tag_main,
            &boundary,
            &links_main,
            movie_copy(&a, "shared", Some("7"), None, false),
        );
        let group = group_of(&index, &item(&a, "shared"));

        boundary.switch_profile(kids.clone());
        boundary.signed_in(kids.clone(), a.clone());
        let links_kids = linked(&kids, &[&a]);
        let plan = watched_plan(&boundary, &links_kids, &group, &item(&a, "shared"), true);

        assert_eq!(plan.rejection(), Some(&SyncRejection::ProfileMismatch));
        assert!(plan.mutations().is_empty());
    }

    // ---------------------------------------------------------------------------
    // F7: a zero provider id is a missing id, not an identity.
    // ---------------------------------------------------------------------------

    #[test]
    fn bug_a_zero_provider_id_must_not_merge_unrelated_items() {
        let a = server(GUID_A);
        let b = server(GUID_B);
        let p = profile("main");
        let links = linked(&p, &[&a, &b]);
        let boundary = session(&p, &[&a, &b]);
        let tag_a = boundary.tag_for(&a).expect("tag a");
        let tag_b = boundary.tag_for(&b).expect("tag b");
        let mut index = MergeIndex::new(p);

        index.ingest(
            &tag_a,
            &boundary,
            &links,
            movie_copy(&a, "a-1", Some("0"), None, false),
        );
        let outcome = index.ingest(
            &tag_b,
            &boundary,
            &links,
            movie_copy(&b, "b-1", Some("0"), None, false),
        );

        assert!(matches!(outcome, IngestOutcome::NewGroup(1)));
    }

    // Keep GUID_C used so the constant set stays uniform with the delivering harness.
    #[test]
    fn server_keys_are_distinct() {
        assert_ne!(server(GUID_A), server(GUID_B));
        assert_ne!(server(GUID_B), server(GUID_C));
    }
}
