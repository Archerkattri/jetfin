//! Explicit linked-server choices per profile, kept beside the saved servers.
//!
//! The record holds profile names and server identity keys only: no token,
//! password, user id or base URL. A missing file or profile entry means the
//! profile has made no choice, so nothing is linked until the user explicitly
//! links a server. An explicit empty list also means "link nothing".
//!
//! Writes re-read the file under a sidecar lock, change only this profile and
//! replace the file atomically. A record that cannot be decoded is never
//! overwritten: it is moved aside at startup, and a later write refuses while
//! the bad file is still there. A failed read is never treated as an empty
//! choice: `LinkedStore::load_failed` stays true until a new choice is saved
//! or the app restarts with a readable record.

use std::fs;
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use kattri_client_core::linked_links::{LinkedProfileLinks, MAX_LINKED_LINKS_BYTES};
use kattri_client_core::linked_scope::{ProfileKey, ServerKey};

/// File name of the linked-server record, beside `servers.json`.
pub(crate) const LINKED_SERVERS_FILE_NAME: &str = "linked_servers.json";
const NOT_STORED: &str = "Linked servers are not stored in this session.";

/// The linked-server record of this device, loaded once at startup.
pub(crate) struct LinkedStore {
    path: Option<PathBuf>,
    record: LinkedProfileLinks,
    notice: Option<String>,
    /// The startup read or decode failed and no new choice has been saved
    /// since. While true the empty record is unknown, not an empty choice.
    failed: bool,
}

impl LinkedStore {
    /// Open the record beside the saved-server file, so both live in the same
    /// per-user config folder (and the same disposable test root).
    pub(crate) fn open_beside(saved_servers_path: Option<&Path>) -> Self {
        let path = saved_servers_path
            .and_then(Path::parent)
            .filter(|parent| !parent.as_os_str().is_empty())
            .map(|parent| parent.join(LINKED_SERVERS_FILE_NAME));
        Self::open(path)
    }

    /// Read the record from `path`. A missing file is no record. A corrupt or
    /// unreadable file is moved aside and reported; it is never overwritten.
    pub(crate) fn open(path: Option<PathBuf>) -> Self {
        let mut notice = None;
        let mut record = LinkedProfileLinks::new();
        let mut failed = false;
        if let Some(file) = path.as_deref() {
            match read_bounded(file) {
                Ok(Some(text)) => match LinkedProfileLinks::decode(&text) {
                    Ok(decoded) => record = decoded,
                    Err(error) => {
                        failed = true;
                        tracing::warn!(%error, "linked-server record could not be decoded");
                        notice = Some(match move_corrupt_aside(file) {
                            Ok(_) => {
                                "Linked-server list was corrupt; a copy was kept aside.".to_owned()
                            }
                            Err(_) => {
                                "Linked-server list was corrupt and could not be moved aside."
                                    .to_owned()
                            }
                        });
                    }
                },
                Ok(None) => {}
                Err(error) => {
                    failed = true;
                    tracing::warn!(%error, "linked-server record could not be read");
                    notice = Some(match move_corrupt_aside(file) {
                        Ok(_) => "Linked-server list could not be read; a copy was kept aside."
                            .to_owned(),
                        Err(_) => "Linked servers could not be read.".to_owned(),
                    });
                }
            }
        }
        Self {
            path,
            record,
            notice,
            failed,
        }
    }

    /// Whether the startup read failed. Callers must treat this as "no linked
    /// servers", never as "no stored choice" that could expand to every saved
    /// server.
    pub(crate) fn load_failed(&self) -> bool {
        self.failed
    }

    /// The explicit links of one profile, or `None` when it has no stored
    /// choice. Check `load_failed` first: a failed read also has none.
    pub(crate) fn links_for(&self, profile: &ProfileKey) -> Option<&[ServerKey]> {
        self.record.links_for(profile)
    }

    /// Store one profile's explicit set. The change is merged into the latest
    /// on-disk record under a sidecar lock, then written atomically.
    pub(crate) fn set_links(
        &mut self,
        profile: ProfileKey,
        servers: Vec<ServerKey>,
    ) -> Result<(), String> {
        self.update_record(move |record| {
            record
                .set_links(profile, servers)
                .map_err(|error| error.to_string())?;
            Ok(true)
        })
    }

    /// Move one profile's choice to its new name after a rename. The stored
    /// set, including its exclusions, moves unchanged.
    pub(crate) fn rename_profile(
        &mut self,
        old: &ProfileKey,
        new: &ProfileKey,
    ) -> Result<(), String> {
        self.require_loaded()?;
        self.update_record(|record| Ok(record.rename_profile(old, new)))
    }

    /// Forget a deleted profile's choice, so reusing its name starts with no
    /// linked servers instead of the old selection.
    pub(crate) fn remove_profile(&mut self, profile: &ProfileKey) -> Result<(), String> {
        self.require_loaded()?;
        self.update_record(|record| Ok(record.remove_profile(profile)))
    }

    /// A failed startup read leaves the record unknown. A rename or delete may
    /// not guess at the entry it would move or retire.
    fn require_loaded(&self) -> Result<(), String> {
        if self.failed {
            return Err("Linked servers could not be read; the stored list was kept.".to_owned());
        }
        Ok(())
    }

    /// Re-read the record under the sidecar lock, apply `change`, and write it
    /// atomically when something changed. A decode error never overwrites.
    fn update_record(
        &mut self,
        change: impl FnOnce(&mut LinkedProfileLinks) -> Result<bool, String>,
    ) -> Result<(), String> {
        let Some(path) = self.path.clone() else {
            return Err(NOT_STORED.to_owned());
        };
        let _lock =
            lock_record(&path).map_err(|_| "Linked servers could not be written.".to_owned())?;
        let mut record = match read_bounded(&path) {
            Ok(Some(text)) => LinkedProfileLinks::decode(&text)
                .map_err(|_| "Linked servers could not be read; the file was kept.".to_owned())?,
            Ok(None) => self.record.clone(),
            Err(_) => return Err("Linked servers could not be read; the file was kept.".to_owned()),
        };
        if change(&mut record)? {
            let text = record.encode().map_err(|error| error.to_string())?;
            kattri_settings::profile::write_atomic(&path, text.as_bytes())
                .map_err(|_| "Linked servers could not be written.".to_owned())?;
            self.notice = None;
            self.failed = false;
        }
        self.record = record;
        Ok(())
    }

    /// A startup read or corrupt-file message for the Profiles & Servers page.
    pub(crate) fn notice(&self) -> Option<&str> {
        self.notice.as_deref()
    }
}

fn lock_record(path: &Path) -> std::io::Result<fs::File> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(LINKED_SERVERS_FILE_NAME);
    let lock = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path.with_file_name(format!("{name}.lock")))?;
    lock.lock()?;
    Ok(lock)
}

fn read_bounded(path: &Path) -> std::io::Result<Option<String>> {
    let file = match fs::File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let mut bytes = Vec::new();
    file.take((MAX_LINKED_LINKS_BYTES + 1) as u64)
        .read_to_end(&mut bytes)?;
    if bytes.len() > MAX_LINKED_LINKS_BYTES {
        return Err(std::io::Error::new(
            ErrorKind::InvalidData,
            "linked-server record is too large",
        ));
    }
    String::from_utf8(bytes).map(Some).map_err(|_| {
        std::io::Error::new(ErrorKind::InvalidData, "linked-server record is not UTF-8")
    })
}

/// Preserve a malformed record for recovery instead of overwriting it.
fn move_corrupt_aside(path: &Path) -> std::io::Result<PathBuf> {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_nanos());
    let stem = path
        .file_stem()
        .and_then(|name| name.to_str())
        .unwrap_or("linked_servers");
    let extension = path
        .extension()
        .and_then(|name| name.to_str())
        .unwrap_or("json");
    let pid = std::process::id();
    let aside = path.with_file_name(format!("{stem}.corrupt-{stamp}-{pid}.{extension}"));
    fs::rename(path, &aside)?;
    Ok(aside)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    const GUID_A: &str = "11111111-2222-4333-8444-555555555555";
    const GUID_B: &str = "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee";

    static NEXT: AtomicU64 = AtomicU64::new(0);

    fn temp_dir() -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "kattri-linked-store-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create test directory");
        dir
    }

    fn server(guid: &str) -> ServerKey {
        ServerKey::from_guid(guid).expect("valid server guid")
    }

    fn profile(name: &str) -> ProfileKey {
        ProfileKey::parse(name).expect("valid profile")
    }

    #[test]
    fn links_round_trip_through_the_file() {
        let dir = temp_dir();
        let path = dir.join(LINKED_SERVERS_FILE_NAME);
        let (a, b) = (server(GUID_A), server(GUID_B));
        let mut store = LinkedStore::open(Some(path.clone()));
        store
            .set_links(profile("default"), vec![a.clone(), b.clone()])
            .expect("save links");
        store
            .set_links(profile("kids"), vec![b.clone()])
            .expect("save kids links");

        let reopened = LinkedStore::open(Some(path));
        assert_eq!(reopened.links_for(&profile("default")), Some(&[a, b][..]));
        assert_eq!(
            reopened.links_for(&profile("kids")),
            Some(&[server(GUID_B)][..])
        );
        assert_eq!(reopened.links_for(&profile("guest")), None);
        assert!(reopened.notice().is_none());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn a_corrupt_file_is_moved_aside_and_not_overwritten() {
        let dir = temp_dir();
        let path = dir.join(LINKED_SERVERS_FILE_NAME);
        fs::write(&path, b"not a linked-server record").expect("write corrupt fixture");

        let mut store = LinkedStore::open(Some(path.clone()));

        assert!(store.load_failed());
        assert!(store.links_for(&profile("default")).is_none());
        assert!(
            store
                .notice()
                .is_some_and(|notice| notice.contains("copy was kept aside"))
        );
        assert!(!path.exists());
        let aside = fs::read_dir(&dir)
            .expect("read test directory")
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .find(|candidate| {
                candidate
                    .file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| {
                        name.starts_with("linked_servers.corrupt-") && name.ends_with(".json")
                    })
            })
            .expect("corrupt file is preserved with a timestamped name");
        assert_eq!(
            fs::read(aside).expect("read preserved fixture"),
            b"not a linked-server record"
        );

        // The preserved copy is the only copy; a new choice starts a new file.
        store
            .set_links(profile("default"), vec![server(GUID_A)])
            .expect("save after corrupt");
        assert!(path.exists());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn an_oversized_file_is_preserved() {
        let dir = temp_dir();
        let path = dir.join(LINKED_SERVERS_FILE_NAME);
        let oversized = vec![b'x'; MAX_LINKED_LINKS_BYTES + 1];
        fs::write(&path, &oversized).expect("write oversized fixture");

        let store = LinkedStore::open(Some(path.clone()));

        assert!(store.notice().is_some());
        assert!(!path.exists());
        let kept = fs::read_dir(&dir)
            .expect("read test directory")
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .find(|candidate| {
                candidate
                    .file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.starts_with("linked_servers.corrupt-"))
            })
            .expect("oversized file is preserved");
        assert_eq!(fs::read(kept).expect("read preserved"), oversized);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn a_save_keeps_other_profiles_and_unknown_fields() {
        let dir = temp_dir();
        let path = dir.join(LINKED_SERVERS_FILE_NAME);
        let seeded = "{\"version\":1,\"future\":{\"x\":1},\"profiles\":{\"default\":{\"servers\":[],\"tab\":\"home\"}}}";
        fs::write(&path, seeded).expect("seed record");

        let mut store = LinkedStore::open(Some(path.clone()));
        store
            .set_links(profile("kids"), vec![server(GUID_A)])
            .expect("save kids");

        let reopened = LinkedStore::open(Some(path.clone()));
        assert_eq!(
            reopened
                .links_for(&profile("default"))
                .map(<[ServerKey]>::len),
            Some(0)
        );
        assert_eq!(
            reopened.links_for(&profile("kids")),
            Some(&[server(GUID_A)][..])
        );
        let saved = fs::read_to_string(&path).expect("read saved record");
        assert!(saved.contains("\"future\""));
        assert!(saved.contains("\"tab\""));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn a_corrupt_file_blocks_a_later_save_until_it_is_moved() {
        let dir = temp_dir();
        let path = dir.join(LINKED_SERVERS_FILE_NAME);
        fs::write(&path, b"not a linked-server record").expect("write corrupt fixture");
        // Pretend the startup move failed: keep the path but open with a record.
        let mut store = LinkedStore {
            path: Some(path.clone()),
            record: LinkedProfileLinks::new(),
            notice: None,
            failed: false,
        };
        assert!(
            store
                .set_links(profile("default"), vec![server(GUID_A)])
                .is_err()
        );
        assert_eq!(
            fs::read(&path).expect("corrupt file stays"),
            b"not a linked-server record"
        );
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn a_corrupt_file_marks_the_store_failed_until_a_choice_is_saved() {
        let dir = temp_dir();
        let path = dir.join(LINKED_SERVERS_FILE_NAME);
        fs::write(&path, b"not a linked-server record").expect("write corrupt fixture");

        let mut store = LinkedStore::open(Some(path.clone()));
        assert!(store.load_failed());
        assert!(store.links_for(&profile("default")).is_none());
        // A rename or delete may not guess at entries it cannot read.
        assert!(
            store
                .rename_profile(&profile("default"), &profile("main"))
                .is_err()
        );
        assert!(store.remove_profile(&profile("kids")).is_err());

        // Saving an explicit choice replaces the unreadable record: the
        // recovery path the notice points at.
        store
            .set_links(profile("default"), vec![server(GUID_A)])
            .expect("save a new choice");
        assert!(!store.load_failed());
        let reopened = LinkedStore::open(Some(path));
        assert!(!reopened.load_failed());
        assert_eq!(
            reopened.links_for(&profile("default")),
            Some(&[server(GUID_A)][..])
        );
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn rename_migrates_a_choice_without_widening_it() {
        let dir = temp_dir();
        let path = dir.join(LINKED_SERVERS_FILE_NAME);
        let a = server(GUID_A);
        let mut store = LinkedStore::open(Some(path.clone()));
        // Only `a` is chosen; a rename must not turn that into another set.
        store
            .set_links(profile("default"), vec![a.clone()])
            .expect("save links");

        store
            .rename_profile(&profile("default"), &profile("main"))
            .expect("migrate links");

        assert_eq!(store.links_for(&profile("main")), Some(&[a.clone()][..]));
        assert!(store.links_for(&profile("default")).is_none());
        let reopened = LinkedStore::open(Some(path));
        assert_eq!(reopened.links_for(&profile("main")), Some(&[a][..]));
        assert!(reopened.links_for(&profile("default")).is_none());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn removing_a_profile_retires_its_choice_for_name_reuse() {
        let dir = temp_dir();
        let path = dir.join(LINKED_SERVERS_FILE_NAME);
        let mut store = LinkedStore::open(Some(path.clone()));
        store
            .set_links(profile("kids"), vec![server(GUID_A)])
            .expect("save kids links");

        store
            .remove_profile(&profile("kids"))
            .expect("retire links");

        assert!(store.links_for(&profile("kids")).is_none());
        let reopened = LinkedStore::open(Some(path));
        assert!(
            reopened.links_for(&profile("kids")).is_none(),
            "reusing the name starts with no choice"
        );
        let _ = fs::remove_dir_all(dir);
    }
}
