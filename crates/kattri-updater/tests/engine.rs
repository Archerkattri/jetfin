//! Managed media engine staging, activation, rollback and provenance.
//!
//! Every signing key here is derived at test time from a label. No release key,
//! real engine build, network endpoint or owner folder is used: payloads are
//! synthetic strings and the store lives in a temporary directory.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use ed25519_dalek::{Signer, SigningKey};
use kattri_updater::engine::{
    EngineError, EngineHost, EngineOperation, EngineRecovery, EngineVerification, FsEngineStore,
    MAX_ENGINE_STATE_BYTES, open_engine_envelope, source_host,
};
use kattri_updater::{KeyState, Keyring, UpdateError};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

const HOST: EngineHost = EngineHost {
    platform: "windows",
    arch: "x64",
};
const KID: &str = "test-engine-2026";
const LIBRARY: &str = "libmpv-2.dll";
const SOURCE: &str = "https://updates.example.org/engine/libmpv-2.dll";

static TEST_SEQUENCE: AtomicU64 = AtomicU64::new(0);

struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        let sequence = TEST_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "kattri-engine-test-{}-{sequence}",
            std::process::id()
        ));
        fs::create_dir_all(&path).expect("create test directory");
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// A test-only signing key derived from a label. Never a release key.
fn test_key(label: &str) -> SigningKey {
    let seed: [u8; 32] =
        Sha256::digest(format!("kattri engine TEST KEY, never a release key: {label}").as_bytes())
            .into();
    SigningKey::from_bytes(&seed)
}

fn keyring(key: &SigningKey) -> Keyring {
    Keyring::new(vec![(
        KID.to_owned(),
        key.verifying_key().to_bytes(),
        KeyState::Active,
    )])
    .expect("valid synthetic keyring")
}

fn empty_keyring() -> Keyring {
    Keyring::new(Vec::new()).expect("empty keyring")
}

fn hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn library_bytes(version: &str) -> Vec<u8> {
    format!("synthetic libmpv library for {version}").into_bytes()
}

fn manifest(version: &str, bytes: &[u8]) -> Value {
    json!({
        "schema_version": 1,
        "engine": "libmpv",
        "version": version,
        "platform": "windows",
        "arch": "x64",
        "file_name": LIBRARY,
        "url": SOURCE,
        "sha256": hex(bytes),
        "size_bytes": bytes.len(),
        "published": "2026-12-19"
    })
}

fn envelope(key: &SigningKey, manifest: &Value) -> String {
    envelope_with_kid(key, manifest, KID)
}

fn envelope_with_kid(key: &SigningKey, manifest: &Value, kid: &str) -> String {
    let payload = manifest.to_string();
    json!({
        "envelope_version": 1,
        "alg": "ed25519",
        "kid": kid,
        "payload": STANDARD.encode(payload.as_bytes()),
        "sig": STANDARD.encode(key.sign(payload.as_bytes()).to_bytes())
    })
    .to_string()
}

fn record(version: &str, bytes: &[u8]) -> Value {
    json!({
        "version": version,
        "platform": "windows",
        "arch": "x64",
        "file_name": LIBRARY,
        "sha256": hex(bytes),
        "size_bytes": bytes.len(),
        "source_url": SOURCE,
        "kid": KID
    })
}

fn open(dir: &TempDir) -> FsEngineStore {
    FsEngineStore::open(dir.path().join("engine")).expect("open engine store")
}

/// Install `version` as the active engine and return its verified record.
fn install(store: &mut FsEngineStore, key: &SigningKey, version: &str, bytes: &[u8]) {
    let envelope = envelope(key, &manifest(version, bytes));
    store
        .stage(&keyring(key), &envelope, HOST, bytes)
        .expect("stage engine");
    store
        .activate(&keyring(key), HOST)
        .expect("activate engine");
}

#[test]
fn a_fresh_store_reports_no_engine_and_creates_nothing_on_inspect() {
    let dir = TempDir::new();
    let missing = dir.path().join("engine");
    let inspected = FsEngineStore::inspect(&missing);
    assert!(!missing.exists());
    assert_eq!(inspected.active_library_path(), None);
    let provenance = inspected.provenance(&empty_keyring());
    assert_eq!(provenance.active, None);
    assert_eq!(provenance.verification, EngineVerification::NoEngine);

    let opened = FsEngineStore::open(&missing).expect("open");
    assert!(missing.join("active").is_dir());
    assert!(missing.join("previous").is_dir());
    assert!(missing.join("staging").is_dir());
    assert_eq!(opened.state().expect("state"), Default::default());
}

#[test]
fn an_empty_keyring_fails_closed_before_parsing_the_envelope() {
    let key = test_key("empty-ring");
    let bytes = library_bytes("1.0.0");
    let envelope = envelope(&key, &manifest("1.0.0", &bytes));
    assert!(matches!(
        open_engine_envelope(&empty_keyring(), &envelope, HOST),
        Err(EngineError::Trust(UpdateError::NoTrustedKeys))
    ));
}

#[test]
fn a_valid_envelope_is_accepted_and_records_its_signing_key() {
    let key = test_key("valid");
    let bytes = library_bytes("1.0.0");
    let envelope = envelope(&key, &manifest("1.0.0", &bytes));
    let verified =
        open_engine_envelope(&keyring(&key), &envelope, HOST).expect("accept valid envelope");
    assert_eq!(verified.manifest().version, "1.0.0");
    assert_eq!(verified.kid(), KID);
}

#[test]
fn tampered_payload_wrong_key_and_unknown_kid_are_refused() {
    let key = test_key("trusted");
    let other = test_key("other");
    let bytes = library_bytes("1.0.0");
    let manifest = manifest("1.0.0", &bytes);

    let mut tampered: Value = serde_json::from_str(&envelope(&key, &manifest)).expect("envelope");
    let payload = STANDARD
        .decode(tampered["payload"].as_str().expect("payload"))
        .expect("base64");
    let changed = String::from_utf8(payload)
        .expect("utf8")
        .replace("\"1.0.0\"", "\"1.0.1\"");
    tampered["payload"] = Value::String(STANDARD.encode(changed.as_bytes()));
    assert!(matches!(
        open_engine_envelope(&keyring(&key), &tampered.to_string(), HOST),
        Err(EngineError::Trust(UpdateError::VerificationFailed(_)))
    ));

    assert!(matches!(
        open_engine_envelope(&keyring(&key), &envelope(&other, &manifest), HOST),
        Err(EngineError::Trust(UpdateError::VerificationFailed(_)))
    ));

    assert!(matches!(
        open_engine_envelope(
            &keyring(&key),
            &envelope_with_kid(&key, &manifest, "unknown-key"),
            HOST
        ),
        Err(EngineError::Trust(UpdateError::UnknownKey { .. }))
    ));
}

#[test]
fn a_manifest_for_another_platform_is_refused() {
    let key = test_key("platform");
    let bytes = library_bytes("1.0.0");
    let mut manifest = manifest("1.0.0", &bytes);
    manifest["platform"] = Value::String("linux".to_owned());
    manifest["file_name"] = Value::String("libmpv.so.2".to_owned());
    assert!(matches!(
        open_engine_envelope(&keyring(&key), &envelope(&key, &manifest), HOST),
        Err(EngineError::PlatformMismatch { .. })
    ));
}

#[test]
fn staging_refuses_bytes_that_do_not_match_the_manifest() {
    let dir = TempDir::new();
    let mut store = open(&dir);
    let key = test_key("tampered-bytes");
    let bytes = library_bytes("1.0.0");
    let envelope = envelope(&key, &manifest("1.0.0", &bytes));

    let result = store.stage(&keyring(&key), &envelope, HOST, b"different".as_slice());
    assert!(matches!(
        result,
        Err(EngineError::SizeMismatch { .. }) | Err(EngineError::DigestMismatch)
    ));
    assert!(store.active_library_path().is_none());
}

#[test]
fn staging_is_bounded_by_the_manifest_size() {
    let dir = TempDir::new();
    let mut store = open(&dir);
    let key = test_key("bounded");
    let bytes = library_bytes("1.0.0");
    let envelope = envelope(&key, &manifest("1.0.0", &bytes));
    let mut longer = bytes.clone();
    longer.extend_from_slice(b"extra");

    assert!(matches!(
        store.stage(&keyring(&key), &envelope, HOST, longer.as_slice()),
        Err(EngineError::SizeMismatch { .. })
    ));
    assert!(store.active_library_path().is_none());
}

#[test]
fn activation_switches_slots_and_rollback_restores_the_previous_engine() {
    let dir = TempDir::new();
    let mut store = open(&dir);
    let key = test_key("lifecycle");
    let ring = keyring(&key);
    let v1 = library_bytes("1.0.0");
    let v2 = library_bytes("2.0.0");

    install(&mut store, &key, "1.0.0", &v1);
    let state = store.state().expect("state");
    assert_eq!(
        state.active.as_ref().map(|r| r.version.as_str()),
        Some("1.0.0")
    );
    assert!(state.previous.is_none());

    install(&mut store, &key, "2.0.0", &v2);
    let state = store.state().expect("state");
    assert_eq!(
        state.active.as_ref().map(|r| r.version.as_str()),
        Some("2.0.0")
    );
    assert_eq!(
        state.previous.as_ref().map(|r| r.version.as_str()),
        Some("1.0.0")
    );
    let active_path = store.active_library_path().expect("active library");
    assert_eq!(fs::read(active_path).expect("read active"), v2);

    let rolled_back = store.rollback(&ring, HOST).expect("rollback");
    assert_eq!(rolled_back.restored, "1.0.0");
    assert_eq!(rolled_back.replaced, "2.0.0");
    let state = store.state().expect("state");
    assert_eq!(
        state.active.as_ref().map(|r| r.version.as_str()),
        Some("1.0.0")
    );
    assert!(state.previous.is_none());
    assert!(state.failed_targets.contains(&"2.0.0".to_owned()));
    let active_path = store.active_library_path().expect("active library");
    assert_eq!(fs::read(active_path).expect("read active"), v1);
}

#[test]
fn activation_refuses_a_downgrade_and_a_previously_failed_version() {
    let dir = TempDir::new();
    let mut store = open(&dir);
    let key = test_key("no-downgrade");
    let ring = keyring(&key);
    let v1 = library_bytes("1.0.0");
    let v2 = library_bytes("2.0.0");

    install(&mut store, &key, "1.0.0", &v1);
    install(&mut store, &key, "2.0.0", &v2);

    let lower = envelope(&key, &manifest("1.0.0", &v1));
    assert!(matches!(
        store.stage(&ring, &lower, HOST, v1.as_slice()),
        Err(EngineError::NotNewer { .. })
    ));

    store.rollback(&ring, HOST).expect("rollback to 1.0.0");
    let again = envelope(&key, &manifest("2.0.0", &v2));
    assert!(matches!(
        store.stage(&ring, &again, HOST, v2.as_slice()),
        Err(EngineError::PreviouslyFailed { .. })
    ));
}

#[test]
fn rollback_requires_a_verified_previous_envelope() {
    let dir = TempDir::new();
    let mut store = open(&dir);
    let key = test_key("rollback-trust");
    let ring = keyring(&key);
    install(&mut store, &key, "1.0.0", &library_bytes("1.0.0"));
    install(&mut store, &key, "2.0.0", &library_bytes("2.0.0"));

    // No trusted key: rollback fails closed instead of restoring bytes.
    assert!(matches!(
        store.rollback(&empty_keyring(), HOST),
        Err(EngineError::Trust(UpdateError::NoTrustedKeys))
    ));

    let kept = dir.path().join("engine/previous/engine-manifest.json");
    let saved = fs::read(&kept).expect("kept envelope");
    fs::write(&kept, b"{\"envelope_version\":1}").expect("damage kept envelope");
    assert!(matches!(
        store.rollback(&ring, HOST),
        Err(EngineError::Trust(UpdateError::Envelope(_)))
    ));
    fs::write(&kept, saved).expect("restore kept envelope");
    store.rollback(&ring, HOST).expect("rollback after restore");
}

#[test]
fn activation_without_an_active_manifest_drops_a_stale_previous_manifest() {
    let dir = TempDir::new();
    let mut store = open(&dir);
    let key = test_key("stale-previous");
    let ring = keyring(&key);
    let v1 = library_bytes("1.0.0");
    let v2 = library_bytes("2.0.0");
    let v3 = library_bytes("3.0.0");
    install(&mut store, &key, "1.0.0", &v1);
    install(&mut store, &key, "2.0.0", &v2);

    // The signed manifest for the active engine is lost.
    fs::remove_file(dir.path().join("engine/engine-manifest.json"))
        .expect("remove active manifest");

    install(&mut store, &key, "3.0.0", &v3);
    let state = store.state().expect("state");
    assert_eq!(
        state.active.as_ref().map(|record| record.version.as_str()),
        Some("3.0.0")
    );
    assert_eq!(
        state
            .previous
            .as_ref()
            .map(|record| record.version.as_str()),
        Some("2.0.0")
    );
    // The kept manifest must not still describe the older 1.0.0 engine.
    assert!(
        !dir.path()
            .join("engine/previous/engine-manifest.json")
            .exists()
    );
    // Rollback stays fail-closed and leaves the active engine in place.
    assert!(matches!(
        store.rollback(&ring, HOST),
        Err(EngineError::PreviousMismatch)
    ));
    let state = store.state().expect("state");
    assert_eq!(
        state.active.as_ref().map(|record| record.version.as_str()),
        Some("3.0.0")
    );
    assert_eq!(
        fs::read(dir.path().join("engine/active").join(LIBRARY)).expect("active"),
        v3
    );
}

#[test]
fn a_tampered_previous_payload_is_not_restored() {
    let dir = TempDir::new();
    let mut store = open(&dir);
    let key = test_key("previous-tamper");
    let ring = keyring(&key);
    install(&mut store, &key, "1.0.0", &library_bytes("1.0.0"));
    install(&mut store, &key, "2.0.0", &library_bytes("2.0.0"));

    fs::write(
        dir.path().join("engine/previous").join(LIBRARY),
        b"tampered previous",
    )
    .expect("tamper previous payload");
    assert!(matches!(
        store.rollback(&ring, HOST),
        Err(EngineError::PreviousMismatch)
    ));
    let state = store.state().expect("state");
    assert_eq!(
        state.active.as_ref().map(|r| r.version.as_str()),
        Some("2.0.0")
    );
}

#[test]
fn rollback_without_a_previous_engine_is_refused() {
    let dir = TempDir::new();
    let mut store = open(&dir);
    let key = test_key("no-previous");
    install(&mut store, &key, "1.0.0", &library_bytes("1.0.0"));
    assert!(matches!(
        store.rollback(&keyring(&key), HOST),
        Err(EngineError::NoPrevious)
    ));
}

#[test]
fn provenance_reports_verified_source_or_fails_closed() {
    let dir = TempDir::new();
    let mut store = open(&dir);
    let key = test_key("provenance");
    let ring = keyring(&key);
    let host = EngineHost::current().expect("supported CI host");
    let file_name = if host.platform == "windows" {
        LIBRARY
    } else if host.platform == "macos" {
        "libmpv.2.dylib"
    } else {
        "libmpv.so.2"
    };
    for version in ["1.0.0", "2.0.0"] {
        let bytes = library_bytes(version);
        let mut m = manifest(version, &bytes);
        m["platform"] = json!(host.platform);
        m["arch"] = json!(host.arch);
        m["file_name"] = json!(file_name);
        let env = envelope(&key, &m);
        store
            .stage(&ring, &env, host, bytes.as_slice())
            .expect("stage engine");
        store.activate(&ring, host).expect("activate engine");
    }

    let provenance = store.provenance(&ring);
    assert_eq!(
        provenance.active.as_ref().map(|r| r.version.as_str()),
        Some("2.0.0")
    );
    assert_eq!(
        provenance.previous.as_ref().map(|r| r.version.as_str()),
        Some("1.0.0")
    );
    assert_eq!(
        provenance.verification,
        EngineVerification::Verified {
            kid: KID.to_owned()
        }
    );
    assert_eq!(source_host(SOURCE), "updates.example.org");
    assert!(provenance.library_path.is_some());

    assert_eq!(
        store.provenance(&empty_keyring()).verification,
        EngineVerification::NoTrustedKeys
    );

    let active = dir.path().join("engine/active").join(file_name);
    fs::write(&active, b"local tamper").expect("tamper active payload");
    let provenance = store.provenance(&ring);
    assert!(matches!(
        provenance.verification,
        EngineVerification::NotVerified { .. }
    ));
    assert!(provenance.library_path.is_none());
}

#[test]
fn activation_refuses_staged_bytes_changed_after_staging() {
    let dir = TempDir::new();
    let mut store = open(&dir);
    let key = test_key("staged-tamper");
    let ring = keyring(&key);
    install(&mut store, &key, "1.0.0", &library_bytes("1.0.0"));
    let v2 = library_bytes("2.0.0");
    let envelope = envelope(&key, &manifest("2.0.0", &v2));
    store
        .stage(&ring, &envelope, HOST, v2.as_slice())
        .expect("stage v2");
    fs::write(dir.path().join("engine/staging").join(LIBRARY), b"changed")
        .expect("change staged payload");
    assert!(matches!(
        store.activate(&ring, HOST),
        Err(EngineError::StagedMismatch)
    ));
    let state = store.state().expect("state");
    assert_eq!(
        state.active.as_ref().map(|r| r.version.as_str()),
        Some("1.0.0")
    );
}

#[test]
fn a_pending_journal_blocks_new_operations_until_recovered() {
    let dir = TempDir::new();
    let mut store = open(&dir);
    let key = test_key("journal");
    let ring = keyring(&key);
    let v1 = library_bytes("1.0.0");
    install(&mut store, &key, "1.0.0", &v1);

    let journal = json!({
        "version": 1,
        "operation": {
            "kind": "activate",
            "target": record("2.0.0", &library_bytes("2.0.0")),
            "previous": record("1.0.0", &v1)
        }
    });
    fs::write(
        dir.path().join("engine/engine-journal.json"),
        serde_json::to_vec(&journal).expect("journal json"),
    )
    .expect("write journal");

    let v2 = library_bytes("2.0.0");
    let envelope = envelope(&key, &manifest("2.0.0", &v2));
    assert!(matches!(
        store.stage(&ring, &envelope, HOST, v2.as_slice()),
        Err(EngineError::PendingOperation)
    ));
    assert!(matches!(
        store.activate(&ring, HOST),
        Err(EngineError::PendingOperation)
    ));
    // The active engine is unchanged and the journal is still there.
    assert_eq!(
        fs::read(dir.path().join("engine/active").join(LIBRARY)).expect("active"),
        v1
    );
}

#[test]
fn recovery_completes_an_activation_that_swapped_the_payload() {
    let dir = TempDir::new();
    let mut store = open(&dir);
    let key = test_key("recover-complete");
    let ring = keyring(&key);
    let v1 = library_bytes("1.0.0");
    let v2 = library_bytes("2.0.0");
    install(&mut store, &key, "1.0.0", &v1);

    let envelope = envelope(&key, &manifest("2.0.0", &v2));
    store
        .stage(&ring, &envelope, HOST, v2.as_slice())
        .expect("stage v2");

    // Simulate a crash after the payload/envelope swap and the previous copy,
    // but before the state write: state still says 1.0.0.
    let engine = dir.path().join("engine");
    fs::copy(
        engine.join("active").join(LIBRARY),
        engine.join("previous").join(format!("pending-{LIBRARY}")),
    )
    .expect("pending previous payload");
    fs::copy(
        engine.join("engine-manifest.json"),
        engine.join("previous").join("pending-engine-manifest.json"),
    )
    .expect("pending previous envelope");
    fs::copy(
        engine.join("staging").join(LIBRARY),
        engine.join("active").join(LIBRARY),
    )
    .expect("swap active payload");
    fs::copy(
        engine.join("staging/staged-envelope.json"),
        engine.join("engine-manifest.json"),
    )
    .expect("swap active envelope");
    let journal = json!({
        "version": 1,
        "operation": {
            "kind": "activate",
            "target": record("2.0.0", &v2),
            "previous": record("1.0.0", &v1)
        }
    });
    fs::write(
        engine.join("engine-journal.json"),
        serde_json::to_vec(&journal).expect("journal json"),
    )
    .expect("write journal");

    assert_eq!(
        store.recover().expect("recover"),
        EngineRecovery::CompletedActivation {
            version: "2.0.0".to_owned()
        }
    );
    let state = store.state().expect("state");
    assert_eq!(
        state.active.as_ref().map(|r| r.version.as_str()),
        Some("2.0.0")
    );
    assert_eq!(
        state.previous.as_ref().map(|r| r.version.as_str()),
        Some("1.0.0")
    );
    assert!(!engine.join("engine-journal.json").exists());
    // The kept previous engine is complete and rollback still works.
    store
        .rollback(&ring, HOST)
        .expect("rollback after recovery");
}

#[test]
fn recovery_abandons_an_activation_that_changed_no_slot() {
    let dir = TempDir::new();
    let mut store = open(&dir);
    let key = test_key("recover-abandon");
    let ring = keyring(&key);
    let v1 = library_bytes("1.0.0");
    install(&mut store, &key, "1.0.0", &v1);
    let v2 = library_bytes("2.0.0");
    store
        .stage(
            &ring,
            &envelope(&key, &manifest("2.0.0", &v2)),
            HOST,
            v2.as_slice(),
        )
        .expect("stage v2");

    let journal = json!({
        "version": 1,
        "operation": {
            "kind": "activate",
            "target": record("2.0.0", &v2),
            "previous": record("1.0.0", &v1)
        }
    });
    fs::write(
        dir.path().join("engine/engine-journal.json"),
        serde_json::to_vec(&journal).expect("journal json"),
    )
    .expect("write journal");

    assert_eq!(
        store.recover().expect("recover"),
        EngineRecovery::AbandonedActivation {
            version: "2.0.0".to_owned()
        }
    );
    let state = store.state().expect("state");
    assert_eq!(
        state.active.as_ref().map(|r| r.version.as_str()),
        Some("1.0.0")
    );
    assert!(
        !dir.path()
            .join("engine/staging/staged-engine.json")
            .exists()
    );
}

#[test]
fn recovery_refuses_an_unknown_slot_instead_of_guessing() {
    let dir = TempDir::new();
    let mut store = open(&dir);
    let key = test_key("recover-unknown");
    let v1 = library_bytes("1.0.0");
    install(&mut store, &key, "1.0.0", &v1);
    let journal = json!({
        "version": 1,
        "operation": {
            "kind": "activate",
            "target": record("2.0.0", &library_bytes("2.0.0")),
            "previous": record("1.0.0", &v1)
        }
    });
    fs::write(
        dir.path().join("engine/engine-journal.json"),
        serde_json::to_vec(&journal).expect("journal json"),
    )
    .expect("write journal");
    fs::write(
        dir.path().join("engine/active").join(LIBRARY),
        b"unknown bytes",
    )
    .expect("write unknown active payload");

    assert!(matches!(
        store.recover(),
        Err(EngineError::PendingOperation)
    ));
}

#[test]
fn corrupt_or_oversized_state_fails_closed() {
    let dir = TempDir::new();
    let store = open(&dir);
    let path = dir.path().join("engine/engine-state.json");

    fs::write(&path, b"not json").expect("write corrupt state");
    assert!(matches!(store.state(), Err(EngineError::CorruptState)));
    assert!(store.active_library_path().is_none());
    assert!(matches!(
        store.provenance(&empty_keyring()).verification,
        EngineVerification::NotVerified { .. }
    ));

    fs::write(&path, vec![b' '; MAX_ENGINE_STATE_BYTES as usize + 1])
        .expect("write oversized state");
    assert!(matches!(store.state(), Err(EngineError::TooLarge { .. })));
}

#[test]
fn a_state_file_cannot_point_outside_the_engine_folder() {
    let dir = TempDir::new();
    let store = open(&dir);
    let state = json!({
        "version": 1,
        "active": {
            "version": "1.0.0",
            "platform": "windows",
            "arch": "x64",
            "file_name": "../outside.dll",
            "sha256": hex(b"outside"),
            "size_bytes": 7,
            "source_url": SOURCE,
            "kid": KID
        },
        "previous": null,
        "failed_targets": [],
        "installed_at_unix": null
    });
    fs::write(
        dir.path().join("engine/engine-state.json"),
        serde_json::to_vec(&state).expect("state json"),
    )
    .expect("write state");
    assert!(matches!(store.state(), Err(EngineError::CorruptState)));
    assert!(store.active_library_path().is_none());
}

#[test]
fn unrelated_files_in_engine_folders_are_not_removed() {
    let dir = TempDir::new();
    let mut store = open(&dir);
    let key = test_key("owner-files");
    let engine = dir.path().join("engine");
    fs::write(engine.join("active/notes.txt"), b"keep me").expect("unrelated active file");
    fs::write(engine.join("staging/notes.txt"), b"keep me too").expect("unrelated staging file");

    install(&mut store, &key, "1.0.0", &library_bytes("1.0.0"));
    install(&mut store, &key, "2.0.0", &library_bytes("2.0.0"));

    assert_eq!(
        fs::read(engine.join("active/notes.txt")).expect("active note"),
        b"keep me"
    );
    assert_eq!(
        fs::read(engine.join("staging/notes.txt")).expect("staging note"),
        b"keep me too"
    );
}

#[test]
fn a_directory_in_place_of_the_active_library_is_not_loaded_or_trusted() {
    let dir = TempDir::new();
    let mut store = open(&dir);
    let key = test_key("active-directory");
    install(&mut store, &key, "1.0.0", &library_bytes("1.0.0"));
    let active = dir.path().join("engine/active").join(LIBRARY);
    fs::remove_file(&active).expect("remove active file");
    fs::create_dir(&active).expect("create directory in its place");

    assert!(store.active_library_path().is_none());
    assert!(matches!(
        store.provenance(&keyring(&key)).verification,
        EngineVerification::NotVerified { .. }
    ));
}

#[test]
fn the_journal_round_trips_its_operation() {
    // The public type is what recovery and tests write; keep its wire shape stable.
    let operation = EngineOperation::Rollback {
        target: serde_json::from_value(record("1.0.0", &library_bytes("1.0.0")))
            .expect("target record"),
        replaced: serde_json::from_value(record("2.0.0", &library_bytes("2.0.0")))
            .expect("replaced record"),
    };
    let text = serde_json::to_string(&operation).expect("serialize");
    assert!(text.contains("\"kind\":\"rollback\""));
    let parsed: EngineOperation = serde_json::from_str(&text).expect("deserialize");
    assert_eq!(parsed, operation);
}
