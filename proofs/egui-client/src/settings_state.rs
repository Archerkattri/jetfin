//! Typed settings for the client, bound to the active profile's settings file.
//!
//! Profiles live under the user's config directory. The settings load when the app starts,
//! and the settings page reloads them each time a category opens. Each change is written
//! back through the profile store. The settings crate refuses credential-like keys on load
//! and save, so no token or password reaches this module.

use std::{
    path::{Path, PathBuf},
    sync::{
        Arc, Condvar, Mutex,
        mpsc::{self, Receiver, TryRecvError},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

/// A save that has not completed within this window is reported as failed and the writer is
/// detached so a blocked filesystem call cannot hang the UI or application shutdown.
const SAVE_TIMEOUT: Duration = Duration::from_secs(30);

/// What happened to a settings snapshot handed to the writer. A caller that needs to know
/// whether its own change reached disk keeps this and asks [`SettingsState::save_outcome`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SaveTicket {
    /// The values already matched the snapshot; nothing was queued.
    Unchanged,
    /// Queued as this writer revision.
    Queued(u64),
    /// The writer refused it; the settings page shows the notice.
    Failed,
}

use kattri_client_core::{
    queue::Queue,
    queue_store::{QueueStoreError, StoredLoadOutcome},
};
use kattri_input::input_store::input_maps_dir;
use kattri_settings::{LoadWarning, ProfileStore, Settings};

use crate::ui::profile_picker::plan_launch;

const PROFILES_DIR_NAME: &str = "profiles";
const QUEUE_FILE_NAME: &str = "queue.json";
const LOCAL_PLAYLIST_FILE_NAME: &str = "local-playlist.txt";
const UPDATE_RESUME_FILE_NAME: &str = "update-resume.json";

/// Folder that holds the profile index and each profile's settings file, or `None` when
/// no per-user config folder is known.
pub(crate) fn default_profiles_dir() -> Option<PathBuf> {
    kattri_platform::app_dirs::AppDirs::get().map(|dirs| dirs.config_dir().join(PROFILES_DIR_NAME))
}

pub(crate) struct SettingsState {
    store: Option<ProfileStore>,
    /// The profile this run reads and writes. It is the index's active profile unless
    /// `--profile` chose another one for this run only.
    profile: Option<String>,
    launch_notice: Option<String>,
    writer: Option<SettingsWriter>,
    settings: Settings,
    notice: Option<String>,
    save_failure_logged: bool,
    save_failed: bool,
    dirty: bool,
    /// The profile file exists but could not be understood. Saves are refused so a single
    /// bad value cannot turn into a whole-file overwrite with defaults.
    load_failed: bool,
}

struct SaveRequest {
    revision: u64,
    settings: Settings,
}

struct SettingsWriter {
    queue: Arc<(Mutex<WriterQueue>, Condvar)>,
    results: Receiver<(u64, Result<(), String>)>,
    thread: Option<JoinHandle<()>>,
    next_revision: u64,
    /// The most recent save result received, so a switch can tell whether the latest
    /// snapshot reached disk.
    latest: Option<(u64, Result<(), String>)>,
    persisted_revision: u64,
    pending_since: Option<Instant>,
    abandoned: bool,
}

#[derive(Default)]
struct WriterQueue {
    pending: Option<SaveRequest>,
    shutting_down: bool,
}

impl SettingsWriter {
    fn spawn(store: &ProfileStore, profile: &str) -> std::io::Result<Self> {
        let worker_store = store.clone();
        let profile = profile.to_owned();
        let queue = Arc::new((Mutex::new(WriterQueue::default()), Condvar::new()));
        let worker_queue = Arc::clone(&queue);
        let (result_tx, results) = mpsc::channel();
        let worker = thread::Builder::new()
            .name("kattri-settings-writer".to_owned())
            .spawn(move || {
                loop {
                    let request = {
                        let (queue_lock, changed) = &*worker_queue;
                        let mut state = queue_lock
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        while state.pending.is_none() && !state.shutting_down {
                            state = changed
                                .wait(state)
                                .unwrap_or_else(std::sync::PoisonError::into_inner);
                        }
                        match state.pending.take() {
                            Some(request) => Some(request),
                            None if state.shutting_down => None,
                            None => continue,
                        }
                    };
                    let Some(request) = request else {
                        break;
                    };
                    let result = worker_store
                        .save_settings(&profile, &request.settings)
                        .map_err(|error| error.to_string());
                    let _ = result_tx.send((request.revision, result));
                }
            })?;

        Ok(Self {
            queue,
            results,
            thread: Some(worker),
            next_revision: 0,
            latest: None,
            persisted_revision: 0,
            pending_since: None,
            abandoned: false,
        })
    }

    fn enqueue(&mut self, settings: Settings) -> Result<u64, &'static str> {
        let revision = self
            .next_revision
            .checked_add(1)
            .ok_or("Settings save revision limit reached.")?;
        self.next_revision = revision;
        if self.abandoned || self.thread.as_ref().is_none_or(JoinHandle::is_finished) {
            return Err("Settings writer is unavailable.");
        }
        let (queue_lock, changed) = &*self.queue;
        let mut queue = queue_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        queue.pending = Some(SaveRequest { revision, settings });
        if self.pending_since.is_none() {
            self.pending_since = Some(Instant::now());
        }
        changed.notify_one();
        Ok(revision)
    }

    fn drain_results(&mut self) -> Vec<(u64, Result<(), String>)> {
        let mut results = Vec::new();
        let mut disconnected = false;
        loop {
            match self.results.try_recv() {
                Ok(result) => results.push(result),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    disconnected = true;
                    break;
                }
            }
        }
        for (revision, result) in &results {
            self.record_result(*revision, result.clone());
        }
        if results
            .iter()
            .any(|(revision, _)| *revision >= self.next_revision)
        {
            self.pending_since = None;
        }
        let writer_finished = self.thread.as_ref().is_some_and(JoinHandle::is_finished);
        if self.in_flight()
            && (disconnected
                || writer_finished
                || self
                    .pending_since
                    .is_some_and(|since| since.elapsed() >= SAVE_TIMEOUT))
        {
            let revision = self.next_revision;
            let reason = if writer_finished || disconnected {
                "The settings writer stopped before the save finished."
            } else {
                "Saving settings took too long and was stopped."
            };
            let result = Err(reason.to_owned());
            self.record_result(revision, result.clone());
            self.pending_since = None;
            results.push((revision, result));
            if !self.abandoned {
                self.abandoned = true;
                // A hung worker may still be inside a blocking filesystem call; detach it so
                // shutdown cannot block waiting to join it. A panic exits on its own.
                if !writer_finished {
                    self.thread.take();
                }
            }
        }
        results
    }

    fn record_result(&mut self, revision: u64, result: Result<(), String>) {
        if result.is_ok() {
            self.persisted_revision = revision;
        }
        self.latest = Some((revision, result));
    }

    #[cfg(test)]
    fn receive_result(&self) -> Result<(u64, Result<(), String>), mpsc::RecvTimeoutError> {
        self.results.recv_timeout(std::time::Duration::from_secs(2))
    }

    /// True until the newest queued snapshot has an acknowledged result.
    fn in_flight(&self) -> bool {
        let acknowledged = self.latest.as_ref().map_or(0, |(revision, _)| *revision);
        self.next_revision > acknowledged
    }
}

impl Drop for SettingsWriter {
    fn drop(&mut self) {
        let (queue_lock, changed) = &*self.queue;
        queue_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .shutting_down = true;
        changed.notify_one();
        if self.abandoned {
            // The worker was reported hung and detached; do not block shutdown joining it.
            return;
        }
        if let Some(worker) = self.thread.take()
            && worker.join().is_err()
        {
            tracing::warn!("settings writer thread panicked during shutdown");
        }
    }
}

impl SettingsState {
    /// Open the profiles in `dir` and load the profile this run uses: `requested` when it is
    /// given, otherwise the index's active profile (see `plan_launch`). When the folder is
    /// unknown or cannot be opened, the defaults are used in memory and `notice` says so.
    pub(crate) fn open(dir: Option<&Path>, requested: Option<&str>) -> Self {
        let Some(dir) = dir else {
            return Self::unavailable("No settings folder is available; settings are not saved.");
        };
        match ProfileStore::open(dir) {
            Ok(store) => {
                let plan = plan_launch(
                    store.names(),
                    store.active_profile(),
                    store.default_profile(),
                    requested,
                    |name| store.profile_dir(name).is_ok_and(|path| path.is_dir()),
                );
                let mut state = Self {
                    writer: None,
                    store: Some(store),
                    profile: Some(plan.profile),
                    launch_notice: plan.notice,
                    settings: Settings::default(),
                    notice: None,
                    save_failure_logged: false,
                    save_failed: false,
                    dirty: false,
                    load_failed: false,
                };
                state.writer = state.spawn_writer();
                let writer_unavailable = state.writer.is_none();
                state.reload();
                if writer_unavailable && state.notice.is_none() {
                    state.notice = Some(
                        "Settings could not be saved. Check the settings folder and try again."
                            .to_owned(),
                    );
                }
                state
            }
            Err(error) => {
                tracing::warn!(%error, "profile store could not be opened");
                Self::unavailable("Settings could not be opened; defaults are in use.")
            }
        }
    }

    fn unavailable(notice: &str) -> Self {
        Self {
            store: None,
            profile: None,
            launch_notice: None,
            writer: None,
            settings: Settings::default(),
            notice: Some(notice.to_owned()),
            save_failure_logged: false,
            save_failed: false,
            dirty: false,
            load_failed: false,
        }
    }

    /// Start the writer thread for this run's profile. `None` when the thread cannot start.
    fn spawn_writer(&self) -> Option<SettingsWriter> {
        let store = self.store.as_ref()?;
        let profile = self.profile.as_deref()?;
        match SettingsWriter::spawn(store, profile) {
            Ok(writer) => Some(writer),
            Err(error) => {
                tracing::warn!(%error, "settings writer could not be started");
                None
            }
        }
    }

    pub(crate) fn settings(&self) -> &Settings {
        &self.settings
    }

    pub(crate) fn settings_mut(&mut self) -> &mut Settings {
        &mut self.settings
    }

    /// Notice for the settings page, such as a failed save. `None` when all is well.
    pub(crate) fn notice(&self) -> Option<&str> {
        self.notice.as_deref()
    }

    pub(crate) fn can_retry_save(&self) -> bool {
        self.dirty && self.save_failed
    }

    /// Notice from launch, such as a missing profile folder. The app shows it once.
    pub(crate) fn launch_notice(&self) -> Option<&str> {
        self.launch_notice.as_deref()
    }

    /// Name of the profile this run uses, or `None` when no profile store is open.
    pub(crate) fn running_name(&self) -> Option<&str> {
        self.profile.as_deref()
    }

    /// The profile store, for the picker. `None` when no profile store is open.
    pub(crate) fn profile_store_mut(&mut self) -> Option<&mut ProfileStore> {
        self.store.as_mut()
    }

    /// The running profile's `inputmaps` folder (M2-17), or `None` when no profile store is open.
    pub(crate) fn keymap_dir(&self) -> Option<PathBuf> {
        let store = self.store.as_ref()?;
        let name = self.profile.as_deref()?;
        store.profile_dir(name).ok().map(|dir| input_maps_dir(&dir))
    }

    /// Path to the running profile's persisted queue, or `None` when no profile store is open.
    pub(crate) fn queue_path(&self) -> Option<PathBuf> {
        let store = self.store.as_ref()?;
        let name = self.profile.as_deref()?;
        store
            .profile_dir(name)
            .ok()
            .map(|dir| dir.join(QUEUE_FILE_NAME))
    }

    /// Path to the one-shot route snapshot saved right before an in-app update restarts Jetfin.
    pub(crate) fn update_resume_path(&self) -> Option<PathBuf> {
        let store = self.store.as_ref()?;
        let name = self.profile.as_deref()?;
        store
            .profile_dir(name)
            .ok()
            .map(|dir| dir.join(UPDATE_RESUME_FILE_NAME))
    }

    /// Path to the running profile's persisted local playlist, or `None` when no profile store
    /// is open. The record sits beside the queue so a profile owns both.
    pub(crate) fn local_playlist_path(&self) -> Option<PathBuf> {
        let store = self.store.as_ref()?;
        let name = self.profile.as_deref()?;
        store
            .profile_dir(name)
            .ok()
            .map(|dir| dir.join(LOCAL_PLAYLIST_FILE_NAME))
    }

    /// Load the active profile's local playlist. `None` means there is no profile store; the
    /// missing/moved-aside outcomes stay explicit in the returned store result.
    pub(crate) fn load_local_playlist(
        &self,
    ) -> Option<
        Result<
            kattri_client_core::playlist_store::PlaylistLoadOutcome,
            kattri_client_core::playlist_store::PlaylistStoreError,
        >,
    > {
        let path = self.local_playlist_path()?;
        Some(kattri_client_core::playlist_store::load_playlist(&path))
    }

    /// Save the local playlist for the active profile.
    // Reached only through `KattriApp::persist_local_playlist` until the playlist UI slice lands.
    #[allow(dead_code)]
    pub(crate) fn save_local_playlist(
        &self,
        model: &kattri_client_core::playlist::PlaylistModel,
    ) -> Option<Result<(), kattri_client_core::playlist_store::PlaylistStoreError>> {
        let path = self.local_playlist_path()?;
        Some(kattri_client_core::playlist_store::save_playlist(
            &path, model,
        ))
    }

    /// Load the active profile's queue snapshot. `None` means there is no profile store;
    /// file and codec outcomes remain explicit in the returned queue-store result.
    pub(crate) fn load_queue(&self) -> Option<Result<StoredLoadOutcome, QueueStoreError>> {
        let path = self.queue_path()?;
        Some(kattri_client_core::queue_store::load_queue_with_position(
            &path,
        ))
    }

    /// Save only the queue-store contract for the active profile. `None` means there is no
    /// profile store, while I/O and encoding failures are returned without being hidden.
    pub(crate) fn save_queue(
        &self,
        queue: &Queue,
        position_ms: u64,
    ) -> Option<Result<(), QueueStoreError>> {
        let path = self.queue_path()?;
        Some(kattri_client_core::queue_store::save_queue_with_position(
            &path,
            queue,
            position_ms,
        ))
    }

    /// Read the active profile from disk. A file that cannot be read keeps the current
    /// values and sets a notice, so a bad file never blanks the page.
    pub(crate) fn reload(&mut self) {
        let (Some(store), Some(name)) = (self.store.as_ref(), self.profile.as_deref()) else {
            return;
        };
        // A finished save may have failed; only a successful save makes reload safe.
        if self.dirty
            || self.writer.as_ref().is_some_and(|writer| {
                writer.in_flight() || writer.persisted_revision < writer.next_revision
            })
        {
            return;
        }
        match store.load_settings(name) {
            Ok((settings, warnings)) => {
                let mut future_schema = false;
                for warning in warnings {
                    match warning {
                        LoadWarning::CorruptFile(file) => {
                            tracing::warn!(file = %file, "malformed settings file moved aside; defaults loaded");
                        }
                        LoadWarning::ClampedField(field) => {
                            tracing::warn!(field, "out-of-range settings value was clamped");
                        }
                        LoadWarning::SecretLikeValue(field) => {
                            tracing::warn!(field = %field, "credential-like settings value was dropped");
                        }
                        LoadWarning::FutureSchema(version) => {
                            future_schema = true;
                            tracing::warn!(
                                version,
                                "settings schema is newer; using read-only defaults"
                            );
                        }
                    }
                }
                self.settings = settings;
                self.load_failed = false;
                self.notice = future_schema.then(|| {
                    "Settings were written by a newer version and are read-only until Kattri is updated."
                        .to_owned()
                });
            }
            Err(error) => {
                tracing::warn!(%error, "active profile settings could not be read");
                self.load_failed = true;
                self.notice = Some(
                    "The saved settings could not be read. They are kept on disk and not overwritten; fix the file or reset it from this page."
                        .to_owned(),
                );
            }
        }
    }

    /// Save only when the values differ from `before`, the copy taken before the controls
    /// were drawn. Disk I/O is queued to the dedicated writer thread.
    pub(crate) fn save_if_changed(&mut self, before: &Settings) -> SaveTicket {
        if self.settings == *before {
            return SaveTicket::Unchanged;
        }
        self.dirty = true;
        self.queue_save()
    }

    /// Always queue the current settings snapshot to disk, even when unchanged
    /// from the in-memory copy (used to retry a previously failed disconnect).
    pub(crate) fn force_save(&mut self) -> SaveTicket {
        self.dirty = true;
        self.queue_save()
    }

    pub(crate) fn retry_save(&mut self) {
        if !self.dirty {
            return;
        }
        let _ = self.queue_save();
    }

    fn queue_save(&mut self) -> SaveTicket {
        if self.load_failed {
            self.notice = Some(
                "Settings are not saved because the file on disk could not be read. Fix or reset the file first."
                    .to_owned(),
            );
            return SaveTicket::Failed;
        }
        let Some(writer) = self.writer.as_mut() else {
            self.save_failed = true;
            self.notice = Some(
                "Settings could not be saved. Check the settings folder and try again.".to_owned(),
            );
            return SaveTicket::Failed;
        };
        match writer.enqueue(self.settings.clone()) {
            Ok(revision) => SaveTicket::Queued(revision),
            Err(_) => {
                self.save_failed = true;
                self.notice = Some(
                    "Settings could not be saved. Check the settings folder and try again."
                        .to_owned(),
                );
                SaveTicket::Failed
            }
        }
    }

    /// The outcome of one queued snapshot: `Some(true)` reached disk, `Some(false)` failed,
    /// `None` is still pending. Uses the writer's revision state, not the page notice.
    pub(crate) fn save_outcome(&self, ticket: SaveTicket) -> Option<bool> {
        match ticket {
            SaveTicket::Unchanged => Some(true),
            SaveTicket::Failed => Some(false),
            SaveTicket::Queued(revision) => {
                let writer = self.writer.as_ref()?;
                if writer.persisted_revision >= revision {
                    return Some(true);
                }
                match &writer.latest {
                    Some((latest, Err(_))) if *latest >= revision => Some(false),
                    _ => None,
                }
            }
        }
    }

    /// Block until the newest queued snapshot is acknowledged by the writer thread.
    #[cfg(test)]
    pub(crate) fn wait_for_pending_save(&mut self) {
        loop {
            let Some(writer) = self.writer.as_mut() else {
                return;
            };
            if !writer.in_flight() {
                return;
            }
            let Ok((revision, result)) = writer.receive_result() else {
                return;
            };
            writer.record_result(revision, result.clone());
            let latest_revision = writer.next_revision;
            self.apply_save_result(latest_revision, revision, result);
        }
    }

    /// Apply asynchronous save results to the settings-page notice. A stale result is ignored
    /// when a newer snapshot has already been queued.
    pub(crate) fn poll_save_results(&mut self) {
        let Some(writer) = self.writer.as_mut() else {
            return;
        };
        let latest_revision = writer.next_revision;
        for (revision, result) in writer.drain_results() {
            self.apply_save_result(latest_revision, revision, result);
        }
    }

    fn apply_save_result(
        &mut self,
        latest_revision: u64,
        revision: u64,
        result: Result<(), String>,
    ) {
        if revision != latest_revision {
            return;
        }
        match result {
            Ok(()) => {
                self.dirty = false;
                self.save_failed = false;
                self.notice = None;
            }
            Err(error) => {
                self.save_failed = true;
                if !self.save_failure_logged {
                    tracing::warn!(%error, "settings could not be saved");
                    self.save_failure_logged = true;
                }
                self.notice = Some(
                    "Settings could not be saved. Check the settings folder and try again."
                        .to_owned(),
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{SaveTicket, SettingsState};
    use jellyfin_api::session_reporting::{QueueItem, RepeatMode};
    use kattri_client_core::{queue::Queue, queue_store::StoredLoadOutcome};
    use kattri_settings::{ProfileStore, Settings};

    fn temp_profile_store(label: &str) -> (std::path::PathBuf, SettingsState) {
        let dir = std::env::temp_dir().join(format!(
            "kattri-settings-state-{label}-{}",
            uuid::Uuid::new_v4()
        ));
        let state = SettingsState::open(Some(&dir), None);
        (dir, state)
    }

    fn queue_with_state() -> Queue {
        let mut queue = Queue::with_seed(17);
        for id in ["a1", "b2", "c3"] {
            queue.add(QueueItem::new(id)).expect("queue item adds");
        }
        queue.set_repeat(RepeatMode::All);
        queue.set_shuffle(true);
        queue.next_track();
        queue
    }

    #[test]
    fn local_playlist_path_uses_the_default_active_profile() {
        let (dir, state) = temp_profile_store("playlist-path");
        assert_eq!(
            state.local_playlist_path(),
            Some(dir.join("default").join("local-playlist.txt"))
        );
        drop(state);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn two_profiles_keep_separate_local_playlist_records() {
        use kattri_client_core::playlist::{PlaylistEntry, PlaylistModel};

        let dir = std::env::temp_dir().join(format!(
            "kattri-settings-playlist-profiles-{}",
            uuid::Uuid::new_v4()
        ));
        let mut store = ProfileStore::open(&dir).expect("profile store opens");
        store.create("kids").expect("kids profile creates");
        drop(store);

        let default_state = SettingsState::open(Some(&dir), Some("default"));
        let kids_state = SettingsState::open(Some(&dir), Some("kids"));
        let default_path = default_state.local_playlist_path().expect("default path");
        let kids_path = kids_state.local_playlist_path().expect("kids path");
        assert_ne!(default_path, kids_path, "each profile owns its own record");
        assert!(default_path.ends_with("local-playlist.txt"));

        let entry = |n: usize, item: &str| {
            PlaylistEntry::new(&format!("{:032x}", 0x3000 + n), item).expect("valid entry")
        };
        let default_model =
            PlaylistModel::from_entries(vec![entry(0, "0000000000000000000000000000aaaa")])
                .expect("default model");
        let kids_model =
            PlaylistModel::from_entries(vec![entry(1, "0000000000000000000000000000bbbb")])
                .expect("kids model");
        default_state
            .save_local_playlist(&default_model)
            .expect("profile store")
            .expect("default save");
        kids_state
            .save_local_playlist(&kids_model)
            .expect("profile store")
            .expect("kids save");

        let reload = |state: &SettingsState| match state
            .load_local_playlist()
            .expect("profile store")
            .expect("load")
        {
            kattri_client_core::playlist_store::PlaylistLoadOutcome::Loaded(model) => model,
            other => panic!("expected a loaded record, got {other:?}"),
        };
        assert_eq!(reload(&default_state), default_model);
        assert_eq!(reload(&kids_state), kids_model, "profiles stay isolated");

        drop(default_state);
        drop(kids_state);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn queue_path_uses_the_default_active_profile() {
        let (dir, state) = temp_profile_store("queue-path");
        assert_eq!(
            state.queue_path(),
            Some(dir.join("default").join("queue.json"))
        );
        drop(state);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn queue_snapshot_round_trips_queue_state_and_position() {
        let (dir, state) = temp_profile_store("queue-round-trip");
        let queue = queue_with_state();
        let expected_queue = queue.encode().expect("queue encodes");

        assert!(
            state
                .save_queue(&queue, 123_456)
                .expect("profile path exists")
                .is_ok()
        );
        let stored = match state
            .load_queue()
            .expect("profile path exists")
            .expect("queue snapshot loads")
        {
            StoredLoadOutcome::Loaded(stored) => stored,
            other => panic!("expected loaded queue snapshot, got {other:?}"),
        };

        assert_eq!(stored.position_ms, 123_456);
        assert_eq!(
            stored.queue.encode().expect("restored queue encodes"),
            expected_queue
        );
        drop(state);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn missing_profile_store_has_no_queue_path_or_operations() {
        let state = SettingsState::open(None, None);
        assert!(state.queue_path().is_none());
        assert!(state.load_queue().is_none());
        assert!(state.save_queue(&Queue::new(), 0).is_none());
    }

    #[test]
    fn missing_folder_falls_back_to_defaults_with_a_notice() {
        let state = SettingsState::open(None, None);
        assert_eq!(state.settings(), &Settings::default());
        assert!(state.notice().is_some());
        assert!(state.running_name().is_none());
    }

    #[test]
    fn unsaved_state_surfaces_failure_when_a_setting_changes() {
        let mut state = SettingsState::open(None, None);
        let before = state.settings().clone();
        state.settings_mut().audio.normalize = !before.audio.normalize;
        state.save_if_changed(&before);
        assert!(
            state
                .notice()
                .is_some_and(|notice| notice.contains("could not be saved"))
        );
    }

    #[test]
    fn unchanged_values_do_not_produce_a_notice() {
        let mut state = SettingsState::open(None, None);
        let before = state.settings().clone();
        state.notice = None;
        state.save_if_changed(&before);
        assert!(state.notice().is_none());
    }

    #[test]
    fn a_change_is_written_to_the_active_profile_and_read_back() {
        let dir =
            std::env::temp_dir().join(format!("kattri-settings-state-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut state = SettingsState::open(Some(&dir), None);
        assert!(state.running_name().is_some());
        let before = state.settings().clone();
        state.settings_mut().audio.normalize = !before.audio.normalize;
        state.save_if_changed(&before);
        let (revision, result) = state
            .writer
            .as_ref()
            .expect("profile opens writer")
            .receive_result()
            .expect("save result arrives");
        assert_eq!(revision, 1);
        assert!(result.is_ok());
        state.poll_save_results();
        assert!(state.notice().is_none());

        let mut reopened = SettingsState::open(Some(&dir), None);
        assert_eq!(reopened.settings().audio.normalize, !before.audio.normalize);
        reopened.settings_mut().audio.normalize = before.audio.normalize;
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_save_ticket_reports_its_own_revision() {
        let (dir, mut state) = temp_profile_store("save-ticket");
        let before = state.settings().clone();
        assert_eq!(state.save_if_changed(&before), SaveTicket::Unchanged);

        state.settings_mut().audio.normalize = !before.audio.normalize;
        let ticket = state.save_if_changed(&before);
        assert_eq!(ticket, SaveTicket::Queued(1));
        assert_eq!(state.save_outcome(ticket), None, "not acknowledged yet");

        state.wait_for_pending_save();
        assert_eq!(state.save_outcome(ticket), Some(true));

        let mut missing = SettingsState::open(None, None);
        let snapshot = missing.settings().clone();
        missing.settings_mut().audio.normalize = !snapshot.audio.normalize;
        assert_eq!(
            missing.save_if_changed(&snapshot),
            SaveTicket::Failed,
            "no writer means an immediate failure"
        );
        assert_eq!(missing.save_outcome(SaveTicket::Failed), Some(false));

        drop(state);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn rapid_changes_coalesce_to_the_latest_settings_snapshot() {
        let dir =
            std::env::temp_dir().join(format!("kattri-settings-coalesce-{}", uuid::Uuid::new_v4()));
        let mut state = SettingsState::open(Some(&dir), None);
        let initial = state.settings().clone();
        state.settings_mut().audio.normalize = !initial.audio.normalize;
        state.save_if_changed(&initial);
        let before_latest = state.settings().clone();
        state.settings_mut().audio.normalize = initial.audio.normalize;
        state.settings_mut().audio.gapless = !initial.audio.gapless;
        assert_ne!(state.settings(), &before_latest);
        state.save_if_changed(&before_latest);

        let writer = state.writer.as_ref().expect("profile opens writer");
        let mut latest_result = None;
        for _ in 0..2 {
            let (revision, result) = writer.receive_result().expect("save result arrives");
            if revision == 2 {
                latest_result = Some(result);
                break;
            }
        }
        assert!(latest_result.expect("latest save completes").is_ok());
        let (saved, warnings) = state
            .store
            .as_ref()
            .expect("profile store remains available")
            .load_settings("default")
            .expect("saved settings load");
        assert!(warnings.is_empty());
        assert_eq!(saved.audio.normalize, initial.audio.normalize);
        assert_eq!(saved.audio.gapless, !initial.audio.gapless);
        drop(state);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn shutdown_flushes_the_latest_queued_settings_before_returning() {
        let dir =
            std::env::temp_dir().join(format!("kattri-settings-shutdown-{}", uuid::Uuid::new_v4()));
        {
            let mut state = SettingsState::open(Some(&dir), None);
            let before = state.settings().clone();
            state.settings_mut().audio.gapless = !before.audio.gapless;
            state.save_if_changed(&before);
        }

        let reopened = SettingsState::open(Some(&dir), None);
        assert_ne!(
            reopened.settings().audio.gapless,
            Settings::default().audio.gapless
        );
        drop(reopened);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn launch_flag_opens_that_profile_without_changing_the_index() {
        let dir = std::env::temp_dir().join(format!(
            "kattri-settings-launch-flag-{}",
            uuid::Uuid::new_v4()
        ));
        let mut store = ProfileStore::open(&dir).expect("profile store opens");
        store.create("kids").expect("kids profile creates");
        let mut kids = Settings::default();
        kids.audio.gapless = !Settings::default().audio.gapless;
        store
            .save_settings("kids", &kids)
            .expect("kids settings save");
        drop(store);

        let state = SettingsState::open(Some(&dir), Some("kids"));
        assert_eq!(state.running_name(), Some("kids"));
        assert_eq!(state.settings().audio.gapless, kids.audio.gapless);
        assert!(state.launch_notice().is_none());
        assert_eq!(
            ProfileStore::open(&dir)
                .expect("profile store reopens")
                .active_profile(),
            "default"
        );
        drop(state);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_active_profile_folder_falls_back_to_default_with_a_notice() {
        let dir = std::env::temp_dir().join(format!(
            "kattri-settings-missing-folder-{}",
            uuid::Uuid::new_v4()
        ));
        let mut store = ProfileStore::open(&dir).expect("profile store opens");
        store.create("kids").expect("kids profile creates");
        store.set_active("kids").expect("kids becomes active");
        let kids_dir = store.profile_dir("kids").expect("kids is listed");
        drop(store);
        std::fs::remove_dir_all(&kids_dir).expect("kids folder removes");

        let state = SettingsState::open(Some(&dir), None);
        assert_eq!(state.running_name(), Some("default"));
        assert!(
            state
                .launch_notice()
                .is_some_and(|notice| notice.contains("`kids`"))
        );
        drop(state);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn failed_save_survives_reload_until_successful_retry() {
        let (dir, mut state) = temp_profile_store("failed-reload");
        let file = dir.join("default").join("settings.toml");
        std::fs::remove_file(&file).expect("remove initial settings file");
        std::fs::create_dir(&file).expect("block settings file with a directory");
        let before = state.settings().clone();
        state.settings_mut().audio.gapless = !before.audio.gapless;
        let edited = state.settings().clone();
        state.save_if_changed(&before);
        state.wait_for_pending_save();
        let writer = state.writer.as_ref().expect("writer exists");
        assert!(!writer.in_flight());
        assert_eq!(writer.persisted_revision, 0);
        let error = state.notice().expect("failure is visible").to_owned();
        state.reload();
        assert_eq!(state.settings(), &edited);
        assert_eq!(state.notice(), Some(error.as_str()));

        std::fs::remove_dir(&file).expect("remove save obstruction");
        state.retry_save();
        assert_eq!(state.notice(), Some(error.as_str()));
        state.wait_for_pending_save();
        assert!(state.notice().is_none());
        let writer = state.writer.as_ref().expect("writer exists");
        assert_eq!(writer.persisted_revision, writer.next_revision);
        state.settings_mut().audio.gapless = before.audio.gapless;
        state.reload();
        assert_eq!(state.settings(), &edited);
        drop(state);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn failed_save_is_reported_without_rewriting_a_future_schema_file() {
        let dir = std::env::temp_dir().join(format!(
            "kattri-settings-future-save-{}",
            uuid::Uuid::new_v4()
        ));
        let store = ProfileStore::open(&dir).expect("profile store opens");
        let file = store
            .profile_dir("default")
            .expect("default profile exists")
            .join("settings.toml");
        std::fs::write(&file, "schema_version = 99\n").expect("future schema fixture writes");
        let original = std::fs::read(&file).expect("fixture bytes read");
        drop(store);

        let mut state = SettingsState::open(Some(&dir), None);
        let before = state.settings().clone();
        state.settings_mut().audio.gapless = !before.audio.gapless;
        state.save_if_changed(&before);
        let (revision, result) = state
            .writer
            .as_ref()
            .expect("profile opens writer")
            .receive_result()
            .expect("failure result arrives");
        assert!(result.is_err());
        state.apply_save_result(1, revision, result);
        assert!(
            state
                .notice()
                .is_some_and(|notice| notice.contains("could not be saved"))
        );
        assert_eq!(
            std::fs::read(&file).expect("fixture remains readable"),
            original
        );
        drop(state);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
