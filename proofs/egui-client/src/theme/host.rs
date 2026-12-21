//! Host color-scheme preference for the `System` theme.
//!
//! This module has no egui dependency on purpose: `theme.rs` converts the
//! windowing system's reported theme into [`HostScheme`], and this module
//! decides how the persisted preset composes with it. Isolating the mapping
//! keeps the follow-the-OS rules testable without a window or a renderer.

/// What the windowing system reports about its own color scheme.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HostScheme {
    /// No preference was reported (unsupported platform or no window yet).
    #[default]
    Unknown,
    Dark,
    Light,
}

impl HostScheme {
    /// Build from a tri-state "is light" report. `None` means the host did not
    /// report a preference.
    pub const fn from_light(light: Option<bool>) -> Self {
        match light {
            Some(true) => Self::Light,
            Some(false) => Self::Dark,
            None => Self::Unknown,
        }
    }
}

/// The persisted preset values that choose a palette.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Requested {
    JellyfinDark,
    WarmDark,
    Light,
    System,
}

/// A concrete palette after host resolution.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Resolved {
    JellyfinDark,
    WarmDark,
    Light,
}

/// Resolve a requested preset against the host scheme.
///
/// Only `System` follows the host. Explicit presets stay pinned, so a Light
/// choice wins on a dark host and vice versa. When the host preference is
/// unknown, `System` keeps `last` (the last resolved theme) instead of
/// flipping the interface; a fresh process starts from the dark default.
pub const fn resolve(requested: Requested, host: HostScheme, last: Resolved) -> Resolved {
    match requested {
        Requested::JellyfinDark => Resolved::JellyfinDark,
        Requested::WarmDark => Resolved::WarmDark,
        Requested::Light => Resolved::Light,
        Requested::System => match host {
            HostScheme::Light => Resolved::Light,
            HostScheme::Dark => Resolved::JellyfinDark,
            HostScheme::Unknown => last,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const EVERY_REQUESTED: [Requested; 4] = [
        Requested::JellyfinDark,
        Requested::WarmDark,
        Requested::Light,
        Requested::System,
    ];
    const EVERY_HOST: [HostScheme; 3] = [HostScheme::Unknown, HostScheme::Dark, HostScheme::Light];
    const EVERY_RESOLVED: [Resolved; 3] =
        [Resolved::JellyfinDark, Resolved::WarmDark, Resolved::Light];

    #[test]
    fn host_report_maps_light_dark_and_unknown() {
        assert_eq!(HostScheme::from_light(Some(true)), HostScheme::Light);
        assert_eq!(HostScheme::from_light(Some(false)), HostScheme::Dark);
        assert_eq!(HostScheme::from_light(None), HostScheme::Unknown);
        assert_eq!(HostScheme::default(), HostScheme::Unknown);
    }

    #[test]
    fn system_follows_a_known_host_scheme() {
        assert_eq!(
            resolve(Requested::System, HostScheme::Light, Resolved::JellyfinDark),
            Resolved::Light
        );
        assert_eq!(
            resolve(Requested::System, HostScheme::Dark, Resolved::Light),
            Resolved::JellyfinDark
        );
    }

    #[test]
    fn unknown_host_preference_keeps_the_last_theme() {
        for last in EVERY_RESOLVED {
            assert_eq!(resolve(Requested::System, HostScheme::Unknown, last), last);
        }
    }

    #[test]
    fn explicit_presets_ignore_the_host_scheme() {
        for host in EVERY_HOST {
            assert_eq!(
                resolve(Requested::JellyfinDark, host, Resolved::Light),
                Resolved::JellyfinDark
            );
            assert_eq!(
                resolve(Requested::WarmDark, host, Resolved::Light),
                Resolved::WarmDark
            );
            assert_eq!(
                resolve(Requested::Light, host, Resolved::JellyfinDark),
                Resolved::Light
            );
        }
    }

    #[test]
    fn resolution_is_deterministic_for_every_input() {
        for requested in EVERY_REQUESTED {
            for host in EVERY_HOST {
                for last in EVERY_RESOLVED {
                    assert_eq!(
                        resolve(requested, host, last),
                        resolve(requested, host, last),
                        "{requested:?} on {host:?} with {last:?}"
                    );
                }
            }
        }
    }
}
