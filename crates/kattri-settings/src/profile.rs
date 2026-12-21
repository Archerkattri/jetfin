//! Named settings profiles (M2-13): one settings file per profile, a default profile,
//! an active-profile pointer, and a versioned, atomically written index.
//!
//! Layout under the profiles directory, which the caller passes to [`ProfileStore::open`]
//! (nothing here reads the platform config directory):
//! - `index.toml`: the versioned index (see [`ProfileIndex`]).
//! - `<profile>/settings.toml`: the profile's settings, read and written through [`crate::store`],
//!   so the same credential-key guard applies as to the main settings file.
//! - `deleted/<profile>-<unix-time>/`: profile folders moved aside by [`ProfileStore::delete`]
//!   or by a rollback. Nothing is hard-deleted.
//!
//! Rules:
//! - A profile name is 1 to 32 characters of lowercase ASCII letters, digits and hyphens. It
//!   must not be a Windows device name (`con`, `nul`, `com0`-`com9`, `lpt0`-`lpt9`, and so on)
//!   or `deleted`, which is reserved for the layout above.
//! - Names are unique case-insensitively. With the lowercase-only charset this is an extra
//!   guard; mixed-case names are refused by the charset rule first.
//! - The default profile cannot be deleted; it can be renamed (the default pointer follows).
//! - The last profile cannot be deleted, and the active profile cannot be deleted until a
//!   switch has made another profile active.
//! - Switching is restart-based (M2-13). [`ProfileStore::set_active`] only persists the pointer;
//!   the caller restarts the process with `--profile <name>`.
//! - Profile index mutations take an exclusive lock and reload the current index.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use toml::{Table, Value};

use crate::error::SettingsError;
use crate::migrate::SCHEMA_VERSION_KEY;
use crate::schema::Settings;
use crate::store::{self, LoadWarning, MAX_SETTINGS_BYTES};

/// Version of the profile index format written and accepted by this build.
pub const PROFILE_INDEX_VERSION: u32 = 1;
/// File name of the index inside the profiles directory.
pub const PROFILE_INDEX_FILE: &str = "index.toml";
const PROFILE_RENAME_FILE: &str = "rename.pending.toml";
const PROFILE_OPERATION_FILE: &str = "profile-operation.pending.toml";

#[derive(Serialize, Deserialize)]
struct PendingRename {
    old: String,
    new: String,
}

#[derive(Serialize, Deserialize)]
struct PendingProfileOperation {
    kind: String,
    name: String,
    #[serde(default)]
    deleted_entry: Option<String>,
}
/// File name of each profile's settings inside its folder.
pub const PROFILE_SETTINGS_FILE: &str = "settings.toml";
/// Folder inside the profiles directory that receives removed profile folders.
pub const PROFILE_DELETED_DIR: &str = "deleted";
/// Name of the profile created on first run.
pub const DEFAULT_PROFILE_NAME: &str = "default";
/// Longest allowed profile name, in characters.
pub const PROFILE_NAME_MAX_LEN: usize = 32;

static TEMP_SEQUENCE: AtomicU64 = AtomicU64::new(0);

#[cfg(test)]
static TEST_FAIL_WRITE_TARGET: std::sync::Mutex<Option<PathBuf>> = std::sync::Mutex::new(None);

/// Errors from profile names, the index and profile operations.
///
/// Settings-file failures (I/O, parse, the credential guard) arrive as [`ProfileError::Settings`]
/// or [`ProfileError::Io`].
#[derive(Debug, thiserror::Error)]
pub enum ProfileError {
    /// A settings file could not be read, parsed, validated or written.
    #[error(transparent)]
    Settings(#[from] SettingsError),

    /// The profiles directory or the index could not be read or written.
    #[error("profile storage I/O failed: {0}")]
    Io(#[from] io::Error),

    /// The profile name breaks a rule in [`validate_profile_name`].
    #[error("profile name `{name}` is not allowed: {reason}")]
    InvalidName { name: String, reason: &'static str },

    /// The index file is not UTF-8 or TOML, or does not match the index shape. The file is
    /// refused and left as it is, so the profile list is never silently replaced.
    #[error("profile index is corrupt and was left unchanged: {0}")]
    CorruptIndex(String),

    /// The index is structurally wrong (missing key, default or active not listed, duplicate).
    #[error("profile index is invalid: {reason}")]
    InvalidIndex { reason: &'static str },

    /// The index was written by a different format version. It is refused, never rewritten.
    #[error("profile index version {found} is not supported (expected {supported})")]
    UnsupportedIndexVersion { found: i64, supported: u32 },

    /// Another profile already uses this name (compared case-insensitively).
    #[error("a profile named `{name}` already exists")]
    Duplicate { name: String },

    /// No profile with this name is listed in the index.
    #[error("no profile named `{name}`")]
    NotFound { name: String },

    /// The last remaining profile cannot be deleted.
    #[error("the last profile cannot be deleted")]
    LastProfile,

    /// The default profile cannot be deleted. It can be renamed.
    #[error("profile `{name}` is the default profile and cannot be deleted")]
    DefaultProfile { name: String },

    /// The active profile cannot be deleted. Switch to another profile first.
    #[error("profile `{name}` is active; switch to another profile before deleting it")]
    ActiveProfile { name: String },

    /// A folder with the target name already exists on disk.
    #[error("a folder for profile `{name}` already exists on disk")]
    FolderExists { name: String },
}

/// The versioned index: which profiles exist, which one is the default, and which is active.
///
/// TOML example:
/// ```toml
/// schema_version = 1
/// default = "default"
/// active = "kids"
/// profiles = ["default", "kids"]
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProfileIndex {
    pub schema_version: u32,
    /// Name of the default profile. Always listed in `profiles`.
    pub default: String,
    /// Name of the active profile. Always listed in `profiles`.
    pub active: String,
    /// Profile names in creation order.
    pub profiles: Vec<String>,
}

/// Check a profile name against the rules in the module documentation.
///
/// The rules are checked in this order, so the first failing rule is the one reported:
/// length, path separators, charset, reserved names.
pub fn validate_profile_name(name: &str) -> Result<(), ProfileError> {
    let invalid = |reason: &'static str| ProfileError::InvalidName {
        name: name.to_owned(),
        reason,
    };
    if name.is_empty() || name.len() > PROFILE_NAME_MAX_LEN {
        return Err(invalid("must be 1 to 32 characters"));
    }
    if name.contains(['/', '\\']) {
        return Err(invalid("must not contain a path separator"));
    }
    if !name
        .bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    {
        return Err(invalid(
            "only lowercase letters, digits and hyphens are allowed",
        ));
    }
    if is_reserved_name(name) {
        return Err(invalid("is a reserved name"));
    }
    Ok(())
}

/// Windows device names and the folder name used for removed profiles.
fn is_reserved_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    if lower == PROFILE_DELETED_DIR || matches!(lower.as_str(), "con" | "prn" | "aux" | "nul") {
        return true;
    }
    ["com", "lpt"].iter().any(|prefix| {
        matches!(
            lower.strip_prefix(prefix),
            Some(digit) if digit.len() == 1 && digit.bytes().all(|b| b.is_ascii_digit())
        )
    })
}

/// Parse an index from TOML text. The version is checked before any field is read.
pub fn parse_index(text: &str) -> Result<ProfileIndex, ProfileError> {
    let table: Table = text
        .parse()
        .map_err(|err: toml::de::Error| ProfileError::CorruptIndex(err.message().to_owned()))?;
    match table.get(SCHEMA_VERSION_KEY) {
        None => {
            return Err(ProfileError::InvalidIndex {
                reason: "schema_version is missing",
            });
        }
        Some(Value::Integer(found)) if *found == i64::from(PROFILE_INDEX_VERSION) => {}
        Some(Value::Integer(found)) => {
            return Err(ProfileError::UnsupportedIndexVersion {
                found: *found,
                supported: PROFILE_INDEX_VERSION,
            });
        }
        Some(_) => {
            return Err(ProfileError::InvalidIndex {
                reason: "schema_version must be an integer",
            });
        }
    }
    let index: ProfileIndex = Value::Table(table)
        .try_into()
        .map_err(|err: toml::de::Error| ProfileError::CorruptIndex(err.message().to_owned()))?;
    validate_index(&index)?;
    Ok(index)
}

/// Serialize an index to pretty TOML. Validates first, so an invalid index is never written.
pub fn to_index_string(index: &ProfileIndex) -> Result<String, ProfileError> {
    validate_index(index)?;
    Ok(toml::to_string_pretty(index).map_err(SettingsError::Serialize)?)
}

fn validate_index(index: &ProfileIndex) -> Result<(), ProfileError> {
    if index.schema_version != PROFILE_INDEX_VERSION {
        return Err(ProfileError::UnsupportedIndexVersion {
            found: i64::from(index.schema_version),
            supported: PROFILE_INDEX_VERSION,
        });
    }
    if index.profiles.is_empty() {
        return Err(ProfileError::InvalidIndex {
            reason: "at least one profile must be listed",
        });
    }
    for (i, name) in index.profiles.iter().enumerate() {
        validate_profile_name(name)?;
        if index.profiles[..i]
            .iter()
            .any(|earlier| earlier.eq_ignore_ascii_case(name))
        {
            return Err(ProfileError::InvalidIndex {
                reason: "profile names must be unique",
            });
        }
    }
    if !index.profiles.contains(&index.default) {
        return Err(ProfileError::InvalidIndex {
            reason: "the default profile is not listed",
        });
    }
    if !index.profiles.contains(&index.active) {
        return Err(ProfileError::InvalidIndex {
            reason: "the active profile is not listed",
        });
    }
    Ok(())
}

/// Owns the profiles directory and its index. All changes go through its methods, which keep the
/// folders and the index in step and roll back the folder change if the index write fails.
#[derive(Debug, Clone)]
pub struct ProfileStore {
    dir: PathBuf,
    index: ProfileIndex,
}

impl ProfileStore {
    /// Open the profiles in `dir`. On first run (no index) the `default` profile is created with
    /// default settings and the index is written.
    ///
    /// A present index that fails to parse, has an unknown version, or is structurally wrong is
    /// refused with an error and is not overwritten.
    pub fn open(dir: impl Into<PathBuf>) -> Result<Self, ProfileError> {
        let dir = dir.into();
        let _lock = lock_profile_index(&dir)?;
        let index_path = dir.join(PROFILE_INDEX_FILE);
        match fs::read_to_string(&index_path) {
            Ok(text) => {
                let index = parse_index(&text)?;
                recover_rename(&dir, &index)?;
                recover_operation(&dir, &index)?;
                Ok(Self { dir, index })
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                if let Some(index) = rebuild_index_from_folders(&dir)? {
                    let text = to_index_string(&index)?;
                    write_atomic(&index_path, text.as_bytes())?;
                    return Ok(Self { dir, index });
                }
                let index = ProfileIndex {
                    schema_version: PROFILE_INDEX_VERSION,
                    default: DEFAULT_PROFILE_NAME.to_owned(),
                    active: DEFAULT_PROFILE_NAME.to_owned(),
                    profiles: vec![DEFAULT_PROFILE_NAME.to_owned()],
                };
                let settings_path = dir.join(DEFAULT_PROFILE_NAME).join(PROFILE_SETTINGS_FILE);
                if !settings_path.exists() {
                    store::save(&settings_path, &Settings::default())?;
                }
                let text = to_index_string(&index)?;
                write_atomic(&index_path, text.as_bytes())?;
                Ok(Self { dir, index })
            }
            // Non-UTF-8 bytes are a corrupt index, not an I/O failure (M2-01 rule 3).
            Err(err) if err.kind() == io::ErrorKind::InvalidData => Err(
                ProfileError::CorruptIndex("index is not valid UTF-8".to_owned()),
            ),
            Err(err) => Err(ProfileError::Io(err)),
        }
    }

    /// Profile names in creation order.
    pub fn names(&self) -> &[String] {
        &self.index.profiles
    }

    /// Name of the default profile.
    pub fn default_profile(&self) -> &str {
        &self.index.default
    }

    /// Name of the active profile.
    pub fn active_profile(&self) -> &str {
        &self.index.active
    }

    /// The profiles directory this store was opened on.
    pub fn profiles_dir(&self) -> &Path {
        &self.dir
    }

    /// Folder of a listed profile: `<profiles>/<name>`. Validates the name and requires that it
    /// is listed, so a name can never reach a path outside the profiles directory.
    pub fn profile_dir(&self, name: &str) -> Result<PathBuf, ProfileError> {
        validate_profile_name(name)?;
        self.position(name)?;
        Ok(self.dir.join(name))
    }

    /// Settings file of a listed profile: `<profiles>/<name>/settings.toml`.
    pub fn settings_path(&self, name: &str) -> Result<PathBuf, ProfileError> {
        Ok(self.profile_dir(name)?.join(PROFILE_SETTINGS_FILE))
    }

    /// Create a profile with default settings. The name must be valid, unique and not an
    /// existing folder on disk.
    pub fn create(&mut self, name: &str) -> Result<(), ProfileError> {
        let _lock = self.lock_current_index()?;
        validate_profile_name(name)?;
        self.ensure_unique(name, None)?;
        let dir = self.dir.join(name);
        if dir.exists() {
            return Err(ProfileError::FolderExists {
                name: name.to_owned(),
            });
        }
        let journal = self.dir.join(PROFILE_OPERATION_FILE);
        let pending = PendingProfileOperation {
            kind: "create".to_owned(),
            name: name.to_owned(),
            deleted_entry: None,
        };
        let journal_text = toml::to_string(&pending).map_err(io::Error::other)?;
        write_atomic(&journal, journal_text.as_bytes())?;
        let result = fs::create_dir_all(&dir)
            .map_err(ProfileError::from)
            .and_then(|()| {
                store::save(&dir.join(PROFILE_SETTINGS_FILE), &Settings::default())
                    .map_err(ProfileError::from)
            })
            .and_then(|()| {
                let mut next = self.index.clone();
                next.profiles.push(name.to_owned());
                self.commit(next)
            });
        if let Err(err) = result {
            // The new folder holds only defaults. Move it aside rather than delete it.
            if self.move_to_deleted(&dir, name).is_ok() {
                let _ = fs::remove_file(&journal);
            }
            return Err(err);
        }
        let _ = fs::remove_file(&journal);
        Ok(())
    }

    /// Rename a profile. Renaming the default or the active profile moves that pointer too.
    /// Renaming to the same name is a no-op.
    pub fn rename(&mut self, old: &str, new: &str) -> Result<(), ProfileError> {
        let _lock = self.lock_current_index()?;
        let pos = self.position(old)?;
        if old == new {
            return Ok(());
        }
        validate_profile_name(new)?;
        self.ensure_unique(new, Some(old))?;
        let from = self.dir.join(old);
        let to = self.dir.join(new);
        if to.exists() {
            return Err(ProfileError::FolderExists {
                name: new.to_owned(),
            });
        }
        let settings_path = from.join(PROFILE_SETTINGS_FILE);
        let settings_rebind = if from.exists() {
            prepare_home_suppression_rebind(&settings_path, old, new)?
        } else {
            None
        };
        let moved = from.exists();
        let journal = self.dir.join(PROFILE_RENAME_FILE);
        if moved {
            let pending = PendingRename {
                old: old.to_owned(),
                new: new.to_owned(),
            };
            let text = toml::to_string(&pending).map_err(io::Error::other)?;
            write_atomic(&journal, text.as_bytes())?;
            fs::rename(&from, &to)?;
        }
        if let Some(rebind) = &settings_rebind
            && let Err(err) = write_atomic(&to.join(PROFILE_SETTINGS_FILE), &rebind.rewritten)
        {
            if moved {
                let _ = fs::rename(&to, &from);
            }
            return Err(err.into());
        }
        let mut next = self.index.clone();
        next.profiles[pos] = new.to_owned();
        if next.default == old {
            next.default = new.to_owned();
        }
        if next.active == old {
            next.active = new.to_owned();
        }
        if let Err(err) = self.commit(next) {
            if let Some(rebind) = &settings_rebind {
                let _ = write_atomic(&to.join(PROFILE_SETTINGS_FILE), &rebind.original);
            }
            if moved {
                // Put the folder back so the index and the disk agree again.
                let _ = fs::rename(&to, &from);
            }
            return Err(err);
        }
        if moved {
            fs::remove_file(journal)?;
        }
        Ok(())
    }

    /// Remove a profile from the index and move its folder to `deleted/<name>-<unix-time>`.
    ///
    /// Refused for the last profile, the default profile, and the active profile.
    pub fn delete(&mut self, name: &str) -> Result<(), ProfileError> {
        let _lock = self.lock_current_index()?;
        let pos = self.position(name)?;
        if self.index.profiles.len() == 1 {
            return Err(ProfileError::LastProfile);
        }
        if self.index.default == name {
            return Err(ProfileError::DefaultProfile {
                name: name.to_owned(),
            });
        }
        if self.index.active == name {
            return Err(ProfileError::ActiveProfile {
                name: name.to_owned(),
            });
        }
        let from = self.dir.join(name);
        let journal = self.dir.join(PROFILE_OPERATION_FILE);
        let mut moved_to = None;
        if from.exists() {
            let (target, entry) = self.plan_deleted_target(name)?;
            let pending = PendingProfileOperation {
                kind: "delete".to_owned(),
                name: name.to_owned(),
                deleted_entry: Some(entry),
            };
            let journal_text = toml::to_string(&pending).map_err(io::Error::other)?;
            write_atomic(&journal, journal_text.as_bytes())?;
            if let Err(error) = fs::rename(&from, &target) {
                let _ = fs::remove_file(&journal);
                return Err(error.into());
            }
            moved_to = Some(target);
        }
        let mut next = self.index.clone();
        next.profiles.remove(pos);
        if let Err(err) = self.commit(next) {
            if let Some(to) = moved_to
                && fs::rename(&to, &from).is_ok()
            {
                let _ = fs::remove_file(&journal);
            }
            return Err(err);
        }
        if moved_to.is_some() {
            let _ = fs::remove_file(&journal);
        }
        Ok(())
    }

    /// Make `name` the active profile and persist the pointer. The caller restarts the process
    /// with `--profile <name>` (M2-13: restart-based switching).
    ///
    /// The target's settings file must pass the no-credential check, so a switch into a profile
    /// with a credential-like key is refused and the active pointer is unchanged.
    pub fn set_active(&mut self, name: &str) -> Result<(), ProfileError> {
        let _lock = self.lock_current_index()?;
        self.position(name)?;
        self.load_settings(name)?;
        if self.index.active == name {
            return Ok(());
        }
        let mut next = self.index.clone();
        next.active = name.to_owned();
        self.commit(next)
    }

    /// Load a profile's settings through the same guard as the main settings file. A missing
    /// file yields defaults. Returns the load report, as [`store::load_with_report`] does.
    pub fn load_settings(&self, name: &str) -> Result<(Settings, Vec<LoadWarning>), ProfileError> {
        let path = self.settings_path(name)?;
        Ok(store::load_with_report(&path)?)
    }

    /// Validate and atomically write a profile's settings.
    pub fn save_settings(&self, name: &str, settings: &Settings) -> Result<(), ProfileError> {
        let mut current = self.clone();
        let _lock = current.lock_current_index()?;
        let path = current.settings_path(name)?;
        store::save(&path, settings)?;
        Ok(())
    }

    fn position(&self, name: &str) -> Result<usize, ProfileError> {
        self.index
            .profiles
            .iter()
            .position(|listed| listed == name)
            .ok_or_else(|| ProfileError::NotFound {
                name: name.to_owned(),
            })
    }

    /// Refuse a name that matches a listed profile other than `ignore`, case-insensitively.
    fn ensure_unique(&self, name: &str, ignore: Option<&str>) -> Result<(), ProfileError> {
        let clash = self
            .index
            .profiles
            .iter()
            .any(|listed| Some(listed.as_str()) != ignore && listed.eq_ignore_ascii_case(name));
        if clash {
            return Err(ProfileError::Duplicate {
                name: name.to_owned(),
            });
        }
        Ok(())
    }

    fn lock_current_index(&mut self) -> Result<File, ProfileError> {
        let lock = lock_profile_index(&self.dir)?;
        let text = fs::read_to_string(self.dir.join(PROFILE_INDEX_FILE))?;
        let index = parse_index(&text)?;
        recover_rename(&self.dir, &index)?;
        recover_operation(&self.dir, &index)?;
        self.index = index;
        Ok(lock)
    }

    /// Write `next` to the index file atomically, then make it the in-memory index.
    fn commit(&mut self, next: ProfileIndex) -> Result<(), ProfileError> {
        let text = to_index_string(&next)?;
        write_atomic(&self.dir.join(PROFILE_INDEX_FILE), text.as_bytes())?;
        self.index = next;
        Ok(())
    }

    /// Move a profile folder into `deleted/` under a name that does not exist yet.
    fn move_to_deleted(&self, from: &Path, name: &str) -> Result<PathBuf, ProfileError> {
        let (target, _) = self.plan_deleted_target(name)?;
        if from.exists() {
            fs::rename(from, &target)?;
        }
        Ok(target)
    }

    fn plan_deleted_target(&self, name: &str) -> Result<(PathBuf, String), ProfileError> {
        let deleted = self.dir.join(PROFILE_DELETED_DIR);
        fs::create_dir_all(&deleted)?;
        let secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|elapsed| elapsed.as_secs())
            .unwrap_or(0);
        let mut entry = format!("{name}-{secs}");
        let mut suffix = 1_u32;
        while deleted.join(&entry).exists() {
            entry = format!("{name}-{secs}-{suffix}");
            suffix += 1;
        }
        Ok((deleted.join(&entry), entry))
    }
}

/// Prepare a bounded raw TOML edit without deserializing and reserializing `Settings`.
/// The original bytes are retained so a later index-write failure can roll the edit back.
struct HomeSuppressionRebind {
    original: Vec<u8>,
    rewritten: Vec<u8>,
}

/// Rewrites the profile binding of every Home suppression table in one bounded raw TOML edit.
fn prepare_home_suppression_rebind(
    path: &Path,
    old: &str,
    new: &str,
) -> Result<Option<HomeSuppressionRebind>, ProfileError> {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(err.into()),
    };
    let mut original = Vec::new();
    file.take((MAX_SETTINGS_BYTES + 1) as u64)
        .read_to_end(&mut original)?;
    if original.len() > MAX_SETTINGS_BYTES {
        return Err(SettingsError::TooLarge {
            max_bytes: MAX_SETTINGS_BYTES,
        }
        .into());
    }
    let text = std::str::from_utf8(&original)
        .map_err(|_| SettingsError::Syntax("settings file is not UTF-8".to_owned()))?;
    let mut table: Table = text
        .parse()
        .map_err(|error: toml::de::Error| SettingsError::Syntax(error.to_string()))?;
    let version = crate::migrate::read_version(&table)?;
    if version > crate::schema::CURRENT_SCHEMA_VERSION {
        return Err(SettingsError::FutureVersion {
            found: version,
            supported: crate::schema::CURRENT_SCHEMA_VERSION,
        }
        .into());
    }
    // Apply the same type and credential-key checks as normal settings loads before rewriting.
    store::load_from_str_with_report(text)?;

    // Every server/profile-scoped table stores the profile, so a rename must rebind all of them.
    let mut changed = false;
    for table_name in [
        "home_hidden_series",
        "home_hidden_items",
        "series_version_preferences",
        "series_skip_overrides",
        "play_on_devices",
    ] {
        let Some(Value::Array(records)) = table.get_mut(table_name) else {
            continue;
        };
        for record in records {
            let Some(record) = record.as_table_mut() else {
                continue;
            };
            if matches!(record.get("profile"), Some(Value::String(profile)) if profile == old) {
                record.insert("profile".to_owned(), Value::String(new.to_owned()));
                changed = true;
            }
        }
    }
    if !changed {
        return Ok(None);
    }
    let rewritten = toml::to_string(&Value::Table(table))
        .map_err(SettingsError::Serialize)?
        .into_bytes();
    if rewritten.len() > MAX_SETTINGS_BYTES {
        return Err(SettingsError::TooLarge {
            max_bytes: MAX_SETTINGS_BYTES,
        }
        .into());
    }
    let rewritten_text = std::str::from_utf8(&rewritten)
        .map_err(|_| SettingsError::Syntax("rewritten settings are not UTF-8".to_owned()))?;
    store::load_from_str_with_report(rewritten_text)?;
    Ok(Some(HomeSuppressionRebind {
        original,
        rewritten,
    }))
}

fn recover_rename(dir: &Path, index: &ProfileIndex) -> Result<(), ProfileError> {
    let journal = dir.join(PROFILE_RENAME_FILE);
    let text = match fs::read_to_string(&journal) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    let pending: PendingRename = toml::from_str(&text).map_err(io::Error::other)?;
    validate_profile_name(&pending.old)?;
    validate_profile_name(&pending.new)?;
    let from = dir.join(&pending.old);
    let to = dir.join(&pending.new);
    match (
        index.profiles.contains(&pending.old),
        index.profiles.contains(&pending.new),
    ) {
        (true, false) if from.exists() && !to.exists() => {}
        (true, false) if !from.exists() && to.exists() => {
            let settings = to.join(PROFILE_SETTINGS_FILE);
            if let Some(rebind) =
                prepare_home_suppression_rebind(&settings, &pending.new, &pending.old)?
            {
                write_atomic(&settings, &rebind.rewritten)?;
            }
            fs::rename(to, from)?;
        }
        (false, true) if !from.exists() && to.exists() => {}
        _ => {
            return Err(ProfileError::InvalidIndex {
                reason: "pending profile rename conflicts with the index or folders",
            });
        }
    }
    fs::remove_file(journal)?;
    Ok(())
}

fn recover_operation(dir: &Path, index: &ProfileIndex) -> Result<(), ProfileError> {
    let journal = dir.join(PROFILE_OPERATION_FILE);
    let text = match fs::read_to_string(&journal) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    let pending: PendingProfileOperation = toml::from_str(&text).map_err(io::Error::other)?;
    validate_profile_name(&pending.name)?;
    let profile_dir = dir.join(&pending.name);
    let listed = index.profiles.contains(&pending.name);
    match pending.kind.as_str() {
        "create" => {
            if listed {
                // The index committed before the crash; make sure the folder exists.
                if !profile_dir.exists() {
                    fs::create_dir_all(&profile_dir)?;
                    store::save(
                        &profile_dir.join(PROFILE_SETTINGS_FILE),
                        &Settings::default(),
                    )?;
                }
            } else if profile_dir.exists() {
                // The folder was created but the index never committed. Move it aside so it
                // cannot block a retry of the same profile name.
                let deleted = dir.join(PROFILE_DELETED_DIR);
                fs::create_dir_all(&deleted)?;
                let secs = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map(|elapsed| elapsed.as_secs())
                    .unwrap_or(0);
                let mut entry = format!("{}-{secs}", pending.name);
                let mut suffix = 1_u32;
                while deleted.join(&entry).exists() {
                    entry = format!("{}-{secs}-{suffix}", pending.name);
                    suffix += 1;
                }
                fs::rename(&profile_dir, deleted.join(entry))?;
            }
        }
        "delete" => {
            if listed {
                // The index still lists the profile; restore the moved folder if needed.
                if let Some(entry) = pending.deleted_entry.as_deref() {
                    validate_deleted_entry(entry)?;
                    let moved = dir.join(PROFILE_DELETED_DIR).join(entry);
                    if !profile_dir.exists() && moved.exists() {
                        fs::rename(moved, &profile_dir)?;
                    }
                }
            }
            // If the index no longer lists it, the delete committed and the copy stays in
            // `deleted/` for recovery.
        }
        _ => {
            return Err(ProfileError::InvalidIndex {
                reason: "pending profile operation has an unknown kind",
            });
        }
    }
    fs::remove_file(&journal)?;
    Ok(())
}

fn validate_deleted_entry(entry: &str) -> Result<(), ProfileError> {
    let valid = !entry.is_empty()
        && entry.len() <= 96
        && !entry.contains("..")
        && entry
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'));
    if valid {
        Ok(())
    } else {
        Err(ProfileError::InvalidIndex {
            reason: "pending profile operation has an invalid deleted folder name",
        })
    }
}

fn lock_profile_index(dir: &Path) -> io::Result<File> {
    fs::create_dir_all(dir)?;
    let lock = File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.join("index.lock"))?;
    lock.lock()?;
    Ok(lock)
}

/// Write `bytes` to `path` through a unique sibling temporary file: write, flush to disk,
/// then rename over the target. A crash leaves the old file or the new one, never a partial one.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    #[cfg(test)]
    if TEST_FAIL_WRITE_TARGET
        .lock()
        .ok()
        .and_then(|target| target.clone())
        .as_deref()
        == Some(path)
    {
        return Err(io::Error::other("test-only profile write failure"));
    }
    let dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(dir)?;
    let (tmp, mut file) = create_temp(path)?;
    let result: io::Result<()> = (|| {
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        // std::fs::rename replaces an existing destination on Windows and Unix.
        fs::rename(&tmp, path)
    })();
    if let Err(error) = result {
        let _ = fs::remove_file(&tmp);
        return Err(error);
    }
    // The rename already committed the new file. A directory fsync failure only weakens
    // power-loss durability; reporting it as a failed write would let callers roll back
    // against an index that is already on disk.
    let _ = sync_parent(path);
    Ok(())
}

fn create_temp(path: &Path) -> io::Result<(PathBuf, File)> {
    for _ in 0..100 {
        let sequence = TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let tmp = path.with_extension(format!("tmp-{}-{sequence}", std::process::id()));
        match OpenOptions::new().write(true).create_new(true).open(&tmp) {
            Ok(file) => return Ok((tmp, file)),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "could not allocate a unique temporary profile file",
    ))
}

fn rebuild_index_from_folders(dir: &Path) -> Result<Option<ProfileIndex>, ProfileError> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let mut profiles = Vec::new();
    for entry in entries {
        let entry = entry?;
        if !entry.file_type()?.is_dir() {
            continue;
        }
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if name == "deleted" || validate_profile_name(&name).is_err() {
            continue;
        }
        profiles.push(name);
    }
    if profiles.is_empty() {
        return Ok(None);
    }
    profiles.sort();
    let default = if profiles.iter().any(|name| name == DEFAULT_PROFILE_NAME) {
        DEFAULT_PROFILE_NAME.to_owned()
    } else {
        profiles[0].clone()
    };
    Ok(Some(ProfileIndex {
        schema_version: PROFILE_INDEX_VERSION,
        active: default.clone(),
        default,
        profiles,
    }))
}

#[cfg(unix)]
fn sync_parent(path: &Path) -> io::Result<()> {
    let dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    File::open(dir)?.sync_all()
}

#[cfg(not(unix))]
fn sync_parent(_path: &Path) -> io::Result<()> {
    Ok(())
}

#[cfg(test)]
mod write_atomic_tests {
    use super::*;

    static TEST_FAIL_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn stale_legacy_temp_path_does_not_block_write_atomic() {
        let root = tempfile::tempdir().expect("temp dir");
        let target = root.path().join("index.toml");
        let legacy_temp = target.with_extension(format!("tmp-{}", std::process::id()));
        fs::create_dir(&legacy_temp).expect("seed stale legacy temp directory");
        write_atomic(&target, b"replacement").expect("stale temp must not block save");
        assert_eq!(fs::read(&target).expect("read target"), b"replacement");
    }

    #[test]
    fn write_atomic_preserves_existing_target_on_failure() {
        let _guard = TEST_FAIL_LOCK.lock().expect("test fail lock");
        let root = tempfile::tempdir().expect("temp dir");
        let target = root.path().join("index.toml");
        fs::write(&target, b"original").expect("seed target");
        set_fail_target(Some(target.clone()));
        let result = write_atomic(&target, b"replacement");
        set_fail_target(None);
        assert!(result.is_err());
        assert_eq!(fs::read(&target).expect("read target"), b"original");
    }

    fn open_in(root: &Path) -> ProfileStore {
        ProfileStore::open(root.join("profiles")).expect("open profile store")
    }

    fn set_fail_target(target: Option<PathBuf>) {
        *TEST_FAIL_WRITE_TARGET
            .lock()
            .expect("test fail target lock") = target;
    }

    #[test]
    fn rename_index_write_failure_restores_settings_folder_and_index() {
        let _guard = TEST_FAIL_LOCK.lock().expect("test fail lock");
        let root = tempfile::tempdir().expect("temp dir");
        let mut store = open_in(root.path());
        store.create("kids").expect("create kids");
        let profiles = root.path().join("profiles");
        let settings_path = profiles.join("kids/settings.toml");
        let original = "schema_version = 3\n[[home_hidden_series]]\nserver_id = \"aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa\"\nprofile = \"kids\"\nseries_id = \"bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb\"\n";
        fs::write(&settings_path, original).expect("seed settings");
        let index_path = profiles.join(PROFILE_INDEX_FILE);
        let index_before = fs::read(&index_path).expect("read index");
        set_fail_target(Some(index_path.clone()));
        let result = store.rename("kids", "family");
        set_fail_target(None);

        assert!(result.is_err());
        assert!(profiles.join("kids").is_dir());
        assert!(!profiles.join("family").exists());
        assert_eq!(
            fs::read(settings_path).expect("read settings"),
            original.as_bytes()
        );
        assert_eq!(fs::read(index_path).expect("read index"), index_before);
    }

    #[test]
    fn rename_settings_write_failure_restores_the_original_folder_and_bytes() {
        let _guard = TEST_FAIL_LOCK.lock().expect("test fail lock");
        let root = tempfile::tempdir().expect("temp dir");
        let mut store = open_in(root.path());
        store.create("kids").expect("create kids");
        let profiles = root.path().join("profiles");
        let settings_path = profiles.join("kids/settings.toml");
        let original = "schema_version = 3\n[[home_hidden_series]]\nserver_id = \"aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa\"\nprofile = \"kids\"\nseries_id = \"bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb\"\n";
        fs::write(&settings_path, original).expect("seed settings");
        let index_path = profiles.join(PROFILE_INDEX_FILE);
        let index_before = fs::read(&index_path).expect("read index");
        set_fail_target(Some(profiles.join("family/settings.toml")));
        let result = store.rename("kids", "family");
        set_fail_target(None);

        assert!(result.is_err());
        assert!(profiles.join("kids").is_dir());
        assert!(!profiles.join("family").exists());
        assert_eq!(
            fs::read(settings_path).expect("read settings"),
            original.as_bytes()
        );
        assert_eq!(fs::read(index_path).expect("read index"), index_before);
    }
}
