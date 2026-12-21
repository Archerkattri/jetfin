//! Managed media engine provenance for the About page.
//!
//! Read-only. The engine installer and rollback live in
//! `kattri-updater::engine`; no button is wired here yet because the release
//! keyring is empty until the owner provisions a key, so an install or rollback
//! would fail closed. The page shows what is installed, where it came from and
//! whether its signed manifest still verifies.

use std::sync::Mutex;

use kattri_i18n::ids;
use kattri_updater::Keyring;
use kattri_updater::engine::{
    EngineProvenance, EngineRecord, EngineVerification, FsEngineStore, source_host,
};

use super::{ui_text, ui_text_args};

/// Engine facts shown on the About page.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct EngineProvenanceView {
    pub(crate) active: Option<EngineRecordView>,
    pub(crate) previous: Option<EngineRecordView>,
    pub(crate) signature: EngineSignatureView,
}

/// One installed engine, reduced to what is safe to show.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct EngineRecordView {
    pub(crate) version: String,
    /// Host of the signed source URL, never the full URL.
    pub(crate) source: String,
}

/// The trust status of the active engine.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum EngineSignatureView {
    #[default]
    NoEngine,
    NoTrustedKeys,
    Verified {
        kid: String,
    },
    NotVerified {
        reason: String,
    },
}

impl EngineProvenanceView {
    /// The current provenance, read once and kept for the process.
    pub(crate) fn current() -> Self {
        static CACHE: Mutex<Option<EngineProvenanceView>> = Mutex::new(None);
        let mut cached = match CACHE.lock() {
            Ok(cached) => cached,
            Err(_) => return Self::default(),
        };
        cached.get_or_insert_with(Self::read).clone()
    }

    fn read() -> Self {
        let Some(dirs) = kattri_platform::app_dirs::AppDirs::get() else {
            return Self::default();
        };
        let keyring = match Keyring::release() {
            Ok(keyring) => keyring,
            Err(_) => {
                return Self {
                    signature: EngineSignatureView::NotVerified {
                        reason: ui_text(ids::SETTINGS_ABOUT_ENGINE_KEYS_UNREADABLE).to_owned(),
                    },
                    ..Self::default()
                };
            }
        };
        let provenance = FsEngineStore::inspect(dirs.media_engine_dir()).provenance(&keyring);
        Self::from_provenance(&provenance)
    }

    pub(crate) fn from_provenance(provenance: &EngineProvenance) -> Self {
        Self {
            active: provenance.active.as_ref().map(record_view),
            previous: provenance.previous.as_ref().map(record_view),
            signature: match &provenance.verification {
                EngineVerification::NoEngine => EngineSignatureView::NoEngine,
                EngineVerification::NoTrustedKeys => EngineSignatureView::NoTrustedKeys,
                EngineVerification::Verified { kid } => {
                    EngineSignatureView::Verified { kid: kid.clone() }
                }
                EngineVerification::NotVerified { reason } => EngineSignatureView::NotVerified {
                    reason: reason.clone(),
                },
            },
        }
    }
}

fn record_view(record: &EngineRecord) -> EngineRecordView {
    EngineRecordView {
        version: record.version.clone(),
        source: source_host(&record.source_url),
    }
}

/// Label and value rows for an engine view, in display order.
pub(crate) fn engine_rows(view: &EngineProvenanceView) -> Vec<(&'static str, String)> {
    let mut rows = Vec::new();
    let version = view
        .active
        .as_ref()
        .map(|record| record.version.clone())
        .unwrap_or_else(|| ui_text(ids::SETTINGS_ABOUT_ENGINE_NONE).to_owned());
    rows.push((ui_text(ids::SETTINGS_ABOUT_ENGINE), version));
    if let Some(active) = &view.active {
        rows.push((
            ui_text(ids::SETTINGS_ABOUT_ENGINE_SOURCE),
            active.source.clone(),
        ));
    }
    let signature = match &view.signature {
        EngineSignatureView::NoEngine => None,
        EngineSignatureView::NoTrustedKeys => {
            Some(ui_text(ids::SETTINGS_ABOUT_ENGINE_SIGNATURE_NO_KEYS).to_owned())
        }
        EngineSignatureView::Verified { kid } => Some(ui_text_args(
            ids::SETTINGS_ABOUT_ENGINE_SIGNATURE_VERIFIED,
            &[("kid", kid.as_str())],
        )),
        EngineSignatureView::NotVerified { reason } => Some(ui_text_args(
            ids::SETTINGS_ABOUT_ENGINE_SIGNATURE_UNVERIFIED,
            &[("reason", reason.as_str())],
        )),
    };
    if let Some(signature) = signature {
        rows.push((ui_text(ids::SETTINGS_ABOUT_ENGINE_SIGNATURE), signature));
    }
    if let Some(previous) = &view.previous {
        rows.push((
            ui_text(ids::SETTINGS_ABOUT_ENGINE_PREVIOUS),
            previous.version.clone(),
        ));
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(version: &str) -> EngineRecord {
        EngineRecord {
            version: version.to_owned(),
            platform: "windows".to_owned(),
            arch: "x64".to_owned(),
            file_name: "libmpv-2.dll".to_owned(),
            sha256: "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef".to_owned(),
            size_bytes: 10,
            source_url: "https://updates.example.org/engine/libmpv-2.dll?token=x".to_owned(),
            kid: "test-key".to_owned(),
        }
    }

    fn view(version: &str) -> EngineRecordView {
        EngineRecordView {
            version: version.to_owned(),
            source: "updates.example.org".to_owned(),
        }
    }

    #[test]
    fn no_engine_shows_one_fallback_row() {
        let rows = engine_rows(&EngineProvenanceView::default());
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].1, "System library (no managed engine)");
    }

    #[test]
    fn a_verified_engine_shows_version_source_signature_and_previous() {
        let view = EngineProvenanceView {
            active: Some(view("2.0.0")),
            previous: Some(view("1.0.0")),
            signature: EngineSignatureView::Verified {
                kid: "test-key".to_owned(),
            },
        };
        let rows = engine_rows(&view);
        let labels: Vec<&str> = rows.iter().map(|(label, _)| *label).collect();
        assert_eq!(
            labels,
            [
                "Media engine",
                "Engine source",
                "Engine signature",
                "Previous engine"
            ]
        );
        assert_eq!(rows[0].1, "2.0.0");
        assert_eq!(rows[1].1, "updates.example.org");
        assert!(rows[2].1.contains("test-key"));
        assert_eq!(rows[3].1, "1.0.0");
    }

    #[test]
    fn an_engine_without_a_trusted_key_is_not_called_verified() {
        let view = EngineProvenanceView {
            active: Some(view("2.0.0")),
            previous: None,
            signature: EngineSignatureView::NoTrustedKeys,
        };
        let rows = engine_rows(&view);
        assert!(rows[2].1.contains("no trusted signing key"));
    }

    #[test]
    fn provenance_maps_the_source_host_and_unverified_reason() {
        let provenance = EngineProvenance {
            active: Some(record("2.0.0")),
            previous: None,
            verification: EngineVerification::NotVerified {
                reason: "the active engine file does not match its record".to_owned(),
            },
            library_path: None,
        };
        let view = EngineProvenanceView::from_provenance(&provenance);
        assert_eq!(view.active.expect("active").source, "updates.example.org");
        assert!(matches!(
            view.signature,
            EngineSignatureView::NotVerified { reason }
                if reason.contains("does not match")
        ));
    }
}
