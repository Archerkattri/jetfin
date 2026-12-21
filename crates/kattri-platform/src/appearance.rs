//! Host motion preference.
//!
//! Windows exposes the "Animation effects" accessibility toggle through
//! `SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION)`. Jetfin only reads it:
//! the viewer's settings toggle can reduce motion further, and the host
//! preference can too, but neither can turn motion back on for the other.

use std::sync::OnceLock;

/// Combine the viewer's toggle with the host preference.
///
/// `true` means animation should be suppressed.
pub const fn effective_reduce_motion(setting: bool, host: bool) -> bool {
    setting || host
}

/// Map the Windows animation flag to a reduced-motion request. `None` means the
/// value could not be read, which does not force reduction.
pub const fn reduce_motion_from_animations_enabled(enabled: Option<bool>) -> bool {
    matches!(enabled, Some(false))
}

/// The host's reduced-motion preference for this process, read once.
///
/// There is no portable change notification for this preference, so it is
/// cached; the settings toggle remains live. A failed read counts as "no
/// preference".
pub fn host_reduce_motion() -> bool {
    static CACHED: OnceLock<bool> = OnceLock::new();
    *CACHED.get_or_init(read_host_reduce_motion)
}

/// The effective reduced-motion flag for this process.
pub fn reduce_motion(setting: bool) -> bool {
    effective_reduce_motion(setting, host_reduce_motion())
}

/// Read the host preference without caching.
pub fn read_host_reduce_motion() -> bool {
    reduce_motion_from_animations_enabled(animations_enabled())
}

#[cfg(windows)]
fn animations_enabled() -> Option<bool> {
    // SPI_GETCLIENTAREAANIMATION reads the "Animation effects" toggle.
    const SPI_GETCLIENTAREAANIMATION: u32 = 0x1042;

    #[link(name = "user32")]
    unsafe extern "system" {
        fn SystemParametersInfoW(
            action: u32,
            param: u32,
            data: *mut core::ffi::c_void,
            update: u32,
        ) -> i32;
    }

    let mut enabled = 0i32;
    // SAFETY: SPI_GETCLIENTAREAANIMATION writes one BOOL through `data`; it
    // points to a live `i32` for the duration of the call, and `update` is 0
    // so no user profile or window is changed.
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            std::ptr::from_mut(&mut enabled).cast(),
            0,
        )
    };
    (ok != 0).then_some(enabled != 0)
}

#[cfg(not(windows))]
fn animations_enabled() -> Option<bool> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn either_source_can_request_reduced_motion() {
        assert!(!effective_reduce_motion(false, false));
        assert!(effective_reduce_motion(true, false));
        assert!(effective_reduce_motion(false, true));
        assert!(effective_reduce_motion(true, true));
    }

    #[test]
    fn disabled_animations_mean_reduced_motion() {
        assert!(reduce_motion_from_animations_enabled(Some(false)));
        assert!(!reduce_motion_from_animations_enabled(Some(true)));
        assert!(!reduce_motion_from_animations_enabled(None));
    }
}
