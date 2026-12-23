//! Pure state and row model for the Profiles & Servers page (FM-02).
//!
//! No egui, filesystem, or app types: the page module turns widget presses into
//! these decisions, and the app performs them through the existing
//! `ProfileStore` and saved-sign-in commands.

use kattri_client_core::linked_scope::UserDataKind;
use kattri_settings::SyncSettings;

/// Longest accepted profile name, matching `kattri_settings::profile`.
pub(crate) const PROFILE_NAME_MAX_LEN: usize = 32;
/// Longest accepted server display name, matching `client-core` `servers`.
pub(crate) const SERVER_NAME_MAX_LEN: usize = 64;
/// Rows drawn per list; the stores themselves may hold more.
pub(crate) const MAX_LISTED_PROFILES: usize = 64;
/// Rows drawn per list; matches `servers::MAX_SERVERS`.
pub(crate) const MAX_LISTED_SERVERS: usize = 32;

/// What the page knows about a server's connection right now.
///
/// Only the server this run is pointed at has live state; every other saved
/// server is `Saved` until the user makes it current.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum ServerState {
    #[default]
    Saved,
    Connecting,
    Online,
    Offline,
    SignInRequired,
}

impl ServerState {
    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::Saved => "Saved",
            Self::Connecting => "Connecting...",
            Self::Online => "Online",
            Self::Offline => "Offline",
            Self::SignInRequired => "Sign in again",
        }
    }

    /// Whether a Retry press can change anything for this state.
    pub(crate) const fn retryable(self) -> bool {
        matches!(self, Self::Saved | Self::Offline)
    }
}

/// One profile row, in display order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ProfileRow {
    pub(crate) name: String,
    /// The index's active profile: what the next launch loads by default.
    pub(crate) active: bool,
    /// The profile this run is using (may differ from `active` after `--profile`).
    pub(crate) running: bool,
    pub(crate) is_default: bool,
}

impl ProfileRow {
    /// Why Delete would be refused, in the order the store checks it. `None`
    /// means the button may call the store, which stays the authority.
    pub(crate) fn delete_blocked(&self) -> Option<&'static str> {
        if self.running {
            Some("This profile is in use. Restart with another profile before deleting it.")
        } else if self.active {
            Some("Switch to another profile before deleting this one.")
        } else if self.is_default {
            Some("The default profile cannot be deleted.")
        } else {
            None
        }
    }
}

/// Build the profile list: the running profile first, then the active one,
/// then the store's creation order, without duplicates and bounded.
pub(crate) fn profile_rows(
    names: &[String],
    active: &str,
    default: &str,
    running: Option<&str>,
) -> Vec<ProfileRow> {
    let mut ordered: Vec<&str> = Vec::new();
    for name in running.into_iter().chain(std::iter::once(active)) {
        if names.iter().any(|listed| listed == name) && !ordered.contains(&name) {
            ordered.push(name);
        }
    }
    for name in names {
        if !ordered.contains(&name.as_str()) {
            ordered.push(name);
        }
    }
    ordered
        .into_iter()
        .take(MAX_LISTED_PROFILES)
        .map(|name| ProfileRow {
            name: name.to_owned(),
            active: name == active,
            running: running == Some(name),
            is_default: name == default,
        })
        .collect()
}

/// Cheap pre-check so the page can explain a bad name before touching the
/// store. The store repeats every rule and adds the reserved-name and
/// duplicate checks, and its error stays the one shown.
pub(crate) fn validate_new_profile_name(name: &str) -> Result<(), &'static str> {
    if name.is_empty() || name.chars().count() > PROFILE_NAME_MAX_LEN {
        return Err("Profile names are 1 to 32 characters.");
    }
    if name.contains(['/', '\\']) {
        return Err("Profile names cannot contain a path separator.");
    }
    if !name
        .bytes()
        .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
    {
        return Err("Use lowercase letters, digits, and hyphens only.");
    }
    Ok(())
}

/// Notice shown after a successful switch. The switch only persists the
/// pointer; this process keeps the old profile until it restarts.
pub(crate) fn switch_notice(name: &str) -> String {
    format!("Active profile is now `{name}`. Restart Jetfin to load it.")
}

/// Cheap pre-check for a server display name. The saved-server list repeats
/// every rule and adds the URL and secret checks, and its error is shown.
pub(crate) fn validate_server_name(name: &str) -> Result<(), &'static str> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > SERVER_NAME_MAX_LEN {
        return Err("Server names are 1 to 64 characters.");
    }
    if name.chars().any(char::is_control) {
        return Err("Server names cannot contain control characters.");
    }
    Ok(())
}

/// Why removing a saved server is refused, if it is. Removing the server this
/// run is connected to would leave a live session with no saved entry.
pub(crate) fn remove_blocked(current: bool, connected: bool) -> Option<&'static str> {
    (current && connected).then_some("Sign out before removing the server you are using.")
}

/// One saved server row, in saved order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ServerRow {
    pub(crate) display_name: String,
    pub(crate) base_url: String,
    /// Saved Jellyfin users for this address, as shown on the sign-in card.
    pub(crate) users: Vec<String>,
    pub(crate) current: bool,
    pub(crate) state: ServerState,
}

/// Build the server list. Only the address this run is pointed at carries the
/// live state; every other row stays `Saved`.
pub(crate) fn server_rows<F>(
    entries: &[(String, String)],
    users_for: F,
    current_url: &str,
    current_state: ServerState,
) -> Vec<ServerRow>
where
    F: Fn(&str) -> Vec<String>,
{
    entries
        .iter()
        .take(MAX_LISTED_SERVERS)
        .map(|(display_name, base_url)| {
            let current = same_server(base_url, current_url);
            ServerRow {
                display_name: display_name.clone(),
                base_url: base_url.clone(),
                users: users_for(base_url),
                current,
                state: if current {
                    current_state
                } else {
                    ServerState::Saved
                },
            }
        })
        .collect()
}

/// Compare two server addresses for display purposes: surrounding space and
/// trailing slashes are ignored, and ASCII case is ignored because Jellyfin
/// addresses are scheme/host based. The saved list's own canonicalizer stays
/// the authority for what is stored; this only decides which row is "current".
pub(crate) fn same_server(left: &str, right: &str) -> bool {
    let normalize = |url: &str| url.trim().trim_end_matches('/').to_ascii_lowercase();
    !left.trim().is_empty() && normalize(left) == normalize(right)
}

/// Effective link state for one saved address, from `(base_url, linked)`
/// pairs. `None` means the address is not in the list.
pub(crate) fn linked_state(rows: &[(String, bool)], base_url: &str) -> Option<bool> {
    rows.iter()
        .find(|(url, _)| same_server(url, base_url))
        .map(|(_, linked)| *linked)
}

/// Two-step delete: the first press arms one name, the second press on the
/// same name confirms. Pressing another name re-arms instead of deleting.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ConfirmDelete {
    armed: Option<String>,
}

impl ConfirmDelete {
    pub(crate) fn armed_for(&self) -> Option<&str> {
        self.armed.as_deref()
    }

    /// Returns `true` only when this press confirms the armed name.
    pub(crate) fn press(&mut self, name: &str) -> bool {
        if self.armed.as_deref() == Some(name) {
            self.armed = None;
            true
        } else {
            self.armed = Some(name.to_owned());
            false
        }
    }

    pub(crate) fn cancel(&mut self) {
        self.armed = None;
    }
}

/// The two user-data switches on the Profiles & Servers page (FM-03).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SyncKind {
    Watched,
    Favorite,
}

impl SyncKind {
    /// The linked-scope action this switch controls.
    pub(crate) fn user_data_kind(self) -> UserDataKind {
        match self {
            Self::Watched => UserDataKind::Watched,
            Self::Favorite => UserDataKind::Favorite,
        }
    }

    /// Store an explicit choice, overriding the linked-server default.
    pub(crate) fn set(self, sync: &mut SyncSettings, enabled: bool) {
        match self {
            Self::Watched => sync.set_watched(enabled),
            Self::Favorite => sync.set_favorites(enabled),
        }
    }

    /// Return this switch to the linked-server default; the other switch is untouched.
    pub(crate) fn clear(self, sync: &mut SyncSettings) {
        match self {
            Self::Watched => sync.clear_watched(),
            Self::Favorite => sync.clear_favorites(),
        }
    }

    /// Resolve this row through the persisted type, so the page and the sync planner
    /// cannot disagree about the default rule.
    pub(crate) fn resolve(self, sync: &SyncSettings, linked_servers: usize) -> SyncSwitch {
        match self {
            Self::Watched => SyncSwitch {
                stored: sync.watched(),
                effective: sync.watched_effective(linked_servers),
            },
            Self::Favorite => SyncSwitch {
                stored: sync.favorites(),
                effective: sync.favorites_effective(linked_servers),
            },
        }
    }
}

/// Apply one press from the page: `Some(enabled)` stores it, `None` uses the default again.
pub(crate) fn apply_sync_choice(sync: &mut SyncSettings, kind: SyncKind, choice: Option<bool>) {
    match choice {
        Some(enabled) => kind.set(sync, enabled),
        None => kind.clear(sync),
    }
}

/// What one watched/favorite row shows: the stored choice and what is in force now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SyncSwitch {
    stored: Option<bool>,
    effective: bool,
}

impl SyncSwitch {
    /// Whether the user has not chosen and the linked-server default applies.
    pub(crate) fn is_default(self) -> bool {
        self.stored.is_none()
    }

    /// Whether syncing is in force with the current linked-server count.
    pub(crate) fn effective(self) -> bool {
        self.effective
    }

    /// Short state word beside the checkbox, so a default-on is never mistaken for a choice.
    pub(crate) fn state_label(self) -> &'static str {
        match (self.stored, self.effective) {
            (Some(true), _) => "On",
            (Some(false), _) => "Off",
            (None, true) => "Default: on with 2+ linked servers",
            (None, false) => "Default: off",
        }
    }
}

/// Whether a notice reports success or failure.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NoticeKind {
    Info,
    Error,
}

/// One line of feedback under the page controls.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Notice {
    pub(crate) kind: NoticeKind,
    pub(crate) text: String,
}

impl Notice {
    pub(crate) fn info(text: impl Into<String>) -> Self {
        Self {
            kind: NoticeKind::Info,
            text: text.into(),
        }
    }

    pub(crate) fn error(text: impl Into<String>) -> Self {
        Self {
            kind: NoticeKind::Error,
            text: text.into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).to_owned()).collect()
    }

    #[test]
    fn running_profile_is_first_then_active_then_creation_order() {
        let rows = profile_rows(
            &names(&["default", "kids", "family"]),
            "kids",
            "default",
            Some("family"),
        );
        let order: Vec<&str> = rows.iter().map(|row| row.name.as_str()).collect();
        assert_eq!(order, ["family", "kids", "default"]);
        assert!(rows[0].running);
        assert!(rows[1].active);
        assert!(rows[2].is_default);
    }

    #[test]
    fn a_name_that_is_both_running_and_active_is_listed_once() {
        let rows = profile_rows(
            &names(&["default", "kids"]),
            "kids",
            "default",
            Some("kids"),
        );
        let order: Vec<&str> = rows.iter().map(|row| row.name.as_str()).collect();
        assert_eq!(order, ["kids", "default"]);
        assert!(rows[0].running && rows[0].active);
    }

    #[test]
    fn unknown_running_or_active_names_do_not_add_rows() {
        let rows = profile_rows(&names(&["default"]), "missing", "default", Some("gone"));
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].name, "default");
        assert!(!rows[0].running && !rows[0].active);
    }

    #[test]
    fn profile_rows_are_bounded() {
        let many: Vec<String> = (0..MAX_LISTED_PROFILES + 10)
            .map(|index| format!("p{index}"))
            .collect();
        assert_eq!(
            profile_rows(&many, "p0", "p0", None).len(),
            MAX_LISTED_PROFILES
        );
    }

    #[test]
    fn delete_blockers_follow_running_then_active_then_default() {
        let rows = profile_rows(
            &names(&["default", "kids"]),
            "kids",
            "default",
            Some("kids"),
        );
        assert!(
            rows[0]
                .delete_blocked()
                .is_some_and(|why| why.contains("in use"))
        );
        assert!(
            rows[1]
                .delete_blocked()
                .is_some_and(|why| why.contains("default"))
        );
        let rows = profile_rows(
            &names(&["default", "kids"]),
            "kids",
            "default",
            Some("default"),
        );
        assert!(
            rows[0]
                .delete_blocked()
                .is_some_and(|why| why.contains("in use"))
        );
        assert!(
            rows[1]
                .delete_blocked()
                .is_some_and(|why| why.contains("Switch"))
        );
    }

    #[test]
    fn a_spare_profile_has_no_delete_blocker() {
        let rows = profile_rows(
            &names(&["default", "kids", "guest"]),
            "kids",
            "default",
            Some("kids"),
        );
        let guest = rows
            .iter()
            .find(|row| row.name == "guest")
            .expect("guest row");
        assert_eq!(guest.delete_blocked(), None);
    }

    #[test]
    fn profile_name_validation_matches_the_store_charset() {
        assert_eq!(validate_new_profile_name("kids-2"), Ok(()));
        assert!(validate_new_profile_name("").is_err());
        assert!(validate_new_profile_name("Kids").is_err());
        assert!(validate_new_profile_name("kids 2").is_err());
        assert!(validate_new_profile_name("kids/2").is_err());
        assert!(validate_new_profile_name(&"a".repeat(33)).is_err());
    }

    #[test]
    fn switch_notice_says_restart_is_needed() {
        let notice = switch_notice("kids");
        assert!(notice.contains("kids"));
        assert!(notice.contains("Restart"));
    }

    #[test]
    fn only_the_current_server_carries_live_state() {
        let entries = vec![
            (
                "Living room".to_owned(),
                "https://media.example/".to_owned(),
            ),
            ("Lab".to_owned(), "http://10.0.0.5:8096".to_owned()),
        ];
        let rows = server_rows(
            &entries,
            |url| {
                if url.contains("media.example") {
                    vec!["viewer".to_owned()]
                } else {
                    Vec::new()
                }
            },
            "https://media.example",
            ServerState::Online,
        );
        assert!(rows[0].current);
        assert_eq!(rows[0].state, ServerState::Online);
        assert_eq!(rows[0].users, ["viewer"]);
        assert!(!rows[1].current);
        assert_eq!(rows[1].state, ServerState::Saved);
    }

    #[test]
    fn server_address_comparison_ignores_space_slash_and_case() {
        assert!(same_server(
            " https://Media.Example/ ",
            "https://media.example"
        ));
        assert!(same_server("http://10.0.0.5:8096/", "http://10.0.0.5:8096"));
        assert!(!same_server("https://a.example", "https://b.example"));
        assert!(!same_server("", ""));
    }

    #[test]
    fn linked_state_matches_addresses_like_the_server_rows() {
        let rows = vec![
            ("https://media.example/".to_owned(), true),
            ("http://10.0.0.5:8096".to_owned(), false),
        ];
        assert_eq!(linked_state(&rows, "https://Media.Example"), Some(true));
        assert_eq!(linked_state(&rows, "http://10.0.0.5:8096/"), Some(false));
        assert_eq!(linked_state(&rows, "https://other.example"), None);
    }

    #[test]
    fn server_rows_are_bounded() {
        let entries: Vec<(String, String)> = (0..MAX_LISTED_SERVERS + 5)
            .map(|index| (format!("s{index}"), format!("https://s{index}.example")))
            .collect();
        let rows = server_rows(&entries, |_| Vec::new(), "", ServerState::Saved);
        assert_eq!(rows.len(), MAX_LISTED_SERVERS);
    }

    #[test]
    fn delete_needs_two_presses_on_the_same_name() {
        let mut confirm = ConfirmDelete::default();
        assert!(!confirm.press("kids"));
        assert_eq!(confirm.armed_for(), Some("kids"));
        assert!(confirm.press("kids"));
        assert_eq!(confirm.armed_for(), None);
    }

    #[test]
    fn pressing_another_name_rearms_instead_of_deleting() {
        let mut confirm = ConfirmDelete::default();
        assert!(!confirm.press("kids"));
        assert!(!confirm.press("guest"));
        assert_eq!(confirm.armed_for(), Some("guest"));
        assert!(!confirm.press("kids"));
        assert_eq!(confirm.armed_for(), Some("kids"));
    }

    #[test]
    fn cancelling_disarms_the_delete() {
        let mut confirm = ConfirmDelete::default();
        assert!(!confirm.press("kids"));
        confirm.cancel();
        assert!(!confirm.press("kids"));
    }

    #[test]
    fn server_state_labels_and_retry_are_explicit() {
        assert_eq!(ServerState::Online.label(), "Online");
        assert!(!ServerState::Online.retryable());
        assert!(ServerState::Offline.retryable());
        assert!(ServerState::Saved.retryable());
        assert!(!ServerState::SignInRequired.retryable());
    }

    #[test]
    fn server_name_validation_bounds_and_control_characters() {
        assert_eq!(validate_server_name(" Living room "), Ok(()));
        assert_eq!(
            validate_server_name(&"x".repeat(SERVER_NAME_MAX_LEN)),
            Ok(())
        );
        assert!(validate_server_name("   ").is_err());
        assert!(validate_server_name("bad\tname").is_err());
        assert!(validate_server_name(&"x".repeat(SERVER_NAME_MAX_LEN + 1)).is_err());
    }

    #[test]
    fn the_connected_server_must_be_signed_out_before_removal() {
        assert!(remove_blocked(true, true).is_some());
        assert_eq!(remove_blocked(true, false), None);
        assert_eq!(remove_blocked(false, true), None);
    }

    #[test]
    fn default_sync_switches_are_off_until_two_servers_are_linked() {
        let sync = SyncSettings::default();
        for linked in 0..=1 {
            let switch = SyncKind::Watched.resolve(&sync, linked);
            assert!(switch.is_default(), "{linked} linked servers");
            assert!(!switch.effective(), "{linked} linked servers");
            assert_eq!(switch.state_label(), "Default: off");
        }
        let switch = SyncKind::Watched.resolve(&sync, 2);
        assert!(switch.is_default());
        assert!(switch.effective());
        assert_eq!(switch.state_label(), "Default: on with 2+ linked servers");
    }

    #[test]
    fn explicit_sync_choices_win_and_stay_independent() {
        let mut sync = SyncSettings::default();
        apply_sync_choice(&mut sync, SyncKind::Watched, Some(false));
        apply_sync_choice(&mut sync, SyncKind::Favorite, Some(true));
        let watched = SyncKind::Watched.resolve(&sync, 8);
        let favorites = SyncKind::Favorite.resolve(&sync, 0);
        assert!(!watched.is_default() && !watched.effective());
        assert!(!favorites.is_default() && favorites.effective());
        assert_eq!(watched.state_label(), "Off");
        assert_eq!(favorites.state_label(), "On");
    }

    #[test]
    fn a_sync_toggle_round_trips_through_the_persisted_settings() {
        let mut sync = SyncSettings::default();
        let before = SyncKind::Watched.resolve(&sync, 3);
        assert!(
            before.effective(),
            "the default rule is on with three links"
        );

        apply_sync_choice(&mut sync, SyncKind::Watched, Some(!before.effective()));
        assert_eq!(sync.watched(), Some(false));
        assert_eq!(sync.favorites(), None, "the other switch is untouched");
        assert_eq!(
            SyncKind::Watched.resolve(&sync, 3),
            SyncSwitch {
                stored: Some(false),
                effective: false,
            }
        );

        apply_sync_choice(&mut sync, SyncKind::Watched, None);
        assert_eq!(
            SyncKind::Watched.resolve(&sync, 3),
            before,
            "clearing returns to the same default"
        );
    }

    #[test]
    fn every_sync_combination_survives_a_model_round_trip() {
        for watched in [None, Some(false), Some(true)] {
            for favorites in [None, Some(false), Some(true)] {
                let mut sync = SyncSettings::default();
                apply_sync_choice(&mut sync, SyncKind::Watched, watched);
                apply_sync_choice(&mut sync, SyncKind::Favorite, favorites);
                let expected = sync.clone();

                let rows = [
                    SyncKind::Watched.resolve(&sync, 4),
                    SyncKind::Favorite.resolve(&sync, 4),
                ];
                let mut rebuilt = SyncSettings::default();
                apply_sync_choice(&mut rebuilt, SyncKind::Watched, rows[0].stored);
                apply_sync_choice(&mut rebuilt, SyncKind::Favorite, rows[1].stored);
                assert_eq!(rebuilt, expected, "{watched:?}/{favorites:?}");
            }
        }
    }

    #[test]
    fn a_toggled_switch_survives_save_and_reload() {
        use kattri_settings::{Settings, load_from_str, to_toml_string};

        let mut settings = Settings::default();
        apply_sync_choice(&mut settings.sync, SyncKind::Favorite, Some(true));
        let text = to_toml_string(&settings).expect("save");
        let reloaded = load_from_str(&text).expect("reload");
        assert_eq!(reloaded.sync.favorites(), Some(true));
        assert_eq!(reloaded.sync.watched(), None);
        assert!(SyncKind::Favorite.resolve(&reloaded.sync, 1).effective());
    }
}
