//! Launch-time profile selection.
//!
//! The desktop app has no local profile switcher: viewers sign in as a Jellyfin user on the
//! server. This module only keeps the settings folder selection (`--profile`) and its notices.

use super::ui_text_args;
use kattri_i18n::ids;

/// The settings profile this run opens, and a notice when it is not the one asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LaunchPlan {
    pub(crate) profile: String,
    pub(crate) notice: Option<String>,
}

/// Choose the profile for this launch.
///
/// - No `--profile`: the index's active profile, opened as-is. No switcher or picker is shown.
/// - `--profile <name>` for a listed profile: that profile, with no picker and no index change.
/// - An unknown name falls back to the active profile with a notice, so a typo never blocks
///   startup.
/// - A chosen profile whose folder is missing falls back to `default` with a notice (M2-13).
pub(crate) fn plan_launch(
    names: &[String],
    active: &str,
    default: &str,
    requested: Option<&str>,
    folder_exists: impl Fn(&str) -> bool,
) -> LaunchPlan {
    let (mut profile, mut notice) = match requested {
        None => (active.to_owned(), None),
        Some(name) if names.iter().any(|listed| listed == name) => (name.to_owned(), None),
        Some(name) => (
            active.to_owned(),
            Some(ui_text_args(
                ids::PROFILE_NOTICE_MISSING,
                &[("name", name), ("active", active)],
            )),
        ),
    };
    if !folder_exists(&profile) {
        notice = Some(ui_text_args(
            ids::PROFILE_NOTICE_NO_FOLDER,
            &[("profile", profile.as_str()), ("default", default)],
        ));
        profile = default.to_owned();
    }
    LaunchPlan { profile, notice }
}

/// A restart into another settings profile, requested by the Profiles &
/// Servers page. The native host closes this process cleanly and starts a new
/// one with [`RestartRequest::args`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RestartRequest {
    args: Vec<String>,
}

impl RestartRequest {
    /// A request for `profile`, or `None` when the name is blank. The name is
    /// one argument value, never shell text.
    pub fn for_profile(profile: &str) -> Option<Self> {
        let profile = profile.trim();
        if profile.is_empty() {
            return None;
        }
        Some(Self {
            args: restart_args(profile),
        })
    }

    /// Arguments for the replacement process: `--profile` and the name only.
    /// Launch paths, media and deep links from this run are not replayed.
    pub fn args(&self) -> &[String] {
        &self.args
    }

    /// The profile the replacement process opens.
    pub fn profile(&self) -> Option<&str> {
        self.args.get(1).map(String::as_str)
    }
}

/// Arguments for the restarted process. The profile name is the only value passed on.
pub(crate) fn restart_args(profile: &str) -> Vec<String> {
    vec!["--profile".to_owned(), profile.to_owned()]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_restart_carries_only_the_profile_as_one_argument() {
        let request = RestartRequest::for_profile(" kids ").expect("a name makes a request");
        assert_eq!(
            request
                .args()
                .iter()
                .map(String::as_str)
                .collect::<Vec<_>>(),
            ["--profile", "kids"]
        );
        assert_eq!(request.profile(), Some("kids"));
        assert!(RestartRequest::for_profile("   ").is_none());
    }
}
