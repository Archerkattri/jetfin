//! Non-secret per-user profile metadata (username, server URL, and chosen avatar preset or
//! local photo path) for the Netflix-style profile switcher. Never stores passwords or tokens.

use std::fs;
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

const PROFILES_FILE_NAME: &str = "user_profiles.json";
const MAX_SAVED_PROFILES: usize = 16;
const MAX_SAVED_PROFILES_BYTES: usize = 256 * 1024;

/// Avatar choice for a saved user profile.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub(crate) enum ProfileAvatar {
    Preset(u8),
    CustomPath(String),
}

impl Default for ProfileAvatar {
    fn default() -> Self {
        Self::Preset(0)
    }
}

/// Non-secret saved user entry for a server.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(crate) struct SavedUserProfile {
    pub(crate) server_url: String,
    pub(crate) username: String,
    #[serde(default)]
    pub(crate) avatar: ProfileAvatar,
    #[serde(default)]
    pub(crate) last_used: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct StoredProfiles {
    #[serde(default)]
    profiles: Vec<SavedUserProfile>,
    #[serde(default)]
    auto_resume_server: Option<String>,
    #[serde(default)]
    auto_resume_user: Option<String>,
}

/// Default per-user config path for `user_profiles.json`.
pub(crate) fn default_profiles_path() -> Option<PathBuf> {
    kattri_platform::app_dirs::AppDirs::get().map(|dirs| dirs.config_dir().join(PROFILES_FILE_NAME))
}

fn normalize_server_url(url: &str) -> String {
    url.trim().trim_end_matches('/').to_ascii_lowercase()
}

pub(crate) struct SavedProfiles {
    path: Option<PathBuf>,
    profiles: Vec<SavedUserProfile>,
    auto_resume_server: Option<String>,
    auto_resume_user: Option<String>,
    notice: Option<String>,
}

impl SavedProfiles {
    pub(crate) fn open(path: Option<PathBuf>) -> Self {
        let mut stored = StoredProfiles::default();
        let mut read_path = path.clone();
        let mut notice = None;
        if let Some(file) = path.as_deref() {
            match read_bounded_text(file) {
                Ok(Some(text)) => match serde_json::from_str::<StoredProfiles>(&text) {
                    Ok(decoded) => stored = decoded,
                    Err(error) => {
                        tracing::warn!(%error, "saved user profiles are invalid; preserving the file");
                        match move_corrupt_aside(file) {
                            Ok(_) => {
                                notice = Some(
                                    "Saved profiles were corrupt; a copy was kept aside."
                                        .to_owned(),
                                )
                            }
                            Err(_) => {
                                notice = Some(
                                    "Saved profiles were corrupt and could not be moved aside."
                                        .to_owned(),
                                );
                                read_path = None;
                            }
                        }
                    }
                },
                Ok(None) => {}
                Err(error) => {
                    tracing::warn!(%error, "saved user profiles could not be read");
                    match move_corrupt_aside(file) {
                        Ok(_) => {
                            notice = Some(
                                "Saved profiles could not be read; a copy was kept aside."
                                    .to_owned(),
                            )
                        }
                        Err(_) => {
                            notice = Some("Saved profiles could not be read.".to_owned());
                            read_path = None;
                        }
                    }
                }
            }
        }
        Self {
            path: read_path,
            profiles: stored.profiles,
            auto_resume_server: stored.auto_resume_server,
            auto_resume_user: stored.auto_resume_user,
            notice,
        }
    }

    pub(crate) fn notice(&self) -> Option<&str> {
        self.notice.as_deref()
    }

    pub(crate) fn auto_resume_for(&self, server_url: &str) -> Option<&str> {
        let target = normalize_server_url(server_url);
        let saved_server = self.auto_resume_server.as_deref()?;
        if normalize_server_url(saved_server) == target {
            self.auto_resume_user.as_deref().filter(|u| !u.is_empty())
        } else {
            None
        }
    }

    pub(crate) fn clear_auto_resume(&mut self) {
        if self.auto_resume_user.is_some() || self.auto_resume_server.is_some() {
            self.auto_resume_server = None;
            self.auto_resume_user = None;
            self.persist();
        }
    }

    pub(crate) fn for_server(&self, server_url: &str) -> Vec<&SavedUserProfile> {
        let target = normalize_server_url(server_url);
        self.profiles
            .iter()
            .filter(|entry| normalize_server_url(&entry.server_url) == target)
            .collect()
    }

    pub(crate) fn avatar_for(&self, server_url: &str, username: &str) -> ProfileAvatar {
        let target_url = normalize_server_url(server_url);
        let target_user = username.trim();
        self.profiles
            .iter()
            .find(|entry| {
                normalize_server_url(&entry.server_url) == target_url
                    && entry.username.eq_ignore_ascii_case(target_user)
            })
            .map(|entry| entry.avatar.clone())
            .unwrap_or_else(|| ProfileAvatar::Preset(default_preset_for_name(target_user)))
    }

    pub(crate) fn remember(&mut self, server_url: &str, username: &str) {
        let url = server_url.trim().trim_end_matches('/').to_owned();
        let user = username.trim().to_owned();
        if url.is_empty() || user.is_empty() {
            return;
        }
        let target_url = normalize_server_url(&url);
        // Sign-out clears automatic authentication, but keeps the picker preference.
        for profile in &mut self.profiles {
            if normalize_server_url(&profile.server_url) == target_url {
                profile.last_used = false;
            }
        }
        if let Some(existing) = self.profiles.iter_mut().find(|entry| {
            normalize_server_url(&entry.server_url) == target_url
                && entry.username.eq_ignore_ascii_case(&user)
        }) {
            existing.username = user.clone();
            existing.last_used = true;
        } else {
            if self.profiles.len() >= MAX_SAVED_PROFILES {
                self.profiles.remove(0);
            }
            let avatar = ProfileAvatar::Preset(default_preset_for_name(&user));
            self.profiles.push(SavedUserProfile {
                server_url: url.clone(),
                username: user.clone(),
                last_used: true,
                avatar,
            });
        }
        self.auto_resume_server = Some(url);
        self.auto_resume_user = Some(user);
        self.persist();
    }

    pub(crate) fn set_avatar(&mut self, server_url: &str, username: &str, avatar: ProfileAvatar) {
        let url = server_url.trim().trim_end_matches('/').to_owned();
        let user = username.trim().to_owned();
        if url.is_empty() || user.is_empty() {
            return;
        }
        let target_url = normalize_server_url(&url);
        if let Some(existing) = self.profiles.iter_mut().find(|entry| {
            normalize_server_url(&entry.server_url) == target_url
                && entry.username.eq_ignore_ascii_case(&user)
        }) {
            existing.avatar = avatar;
        } else {
            if self.profiles.len() >= MAX_SAVED_PROFILES {
                self.profiles.remove(0);
            }
            self.profiles.push(SavedUserProfile {
                server_url: url,
                username: user,
                last_used: false,
                avatar,
            });
        }
        self.persist();
    }

    #[cfg(test)]
    pub(crate) fn remove(&mut self, server_url: &str, username: &str) {
        let target_url = normalize_server_url(server_url);
        let target_user = username.trim();
        let before = self.profiles.len();
        self.profiles.retain(|entry| {
            !(normalize_server_url(&entry.server_url) == target_url
                && entry.username.eq_ignore_ascii_case(target_user))
        });
        if self.profiles.len() != before {
            self.persist();
        }
    }

    fn persist(&mut self) {
        match self.save() {
            Ok(()) => self.notice = None,
            Err(message) => {
                tracing::warn!(%message, "saved profiles could not be written");
                self.notice = Some(message);
            }
        }
    }

    fn save(&self) -> Result<(), String> {
        let Some(path) = self.path.as_deref() else {
            return Err("Saved profiles are not stored in this session.".to_owned());
        };
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .map_err(|_| "Could not create the profiles folder.".to_owned())?;
        }
        let _lock = lock_sidecar(path).map_err(|_| "Could not lock saved profiles.".to_owned())?;
        let stored = StoredProfiles {
            profiles: self.profiles.clone(),
            auto_resume_server: self.auto_resume_server.clone(),
            auto_resume_user: self.auto_resume_user.clone(),
        };
        let json = serde_json::to_string_pretty(&stored)
            .map_err(|_| "Could not serialize saved profiles.".to_owned())?;
        kattri_settings::profile::write_atomic(path, json.as_bytes())
            .map_err(|_| "Saved profiles could not be written.".to_owned())
    }
}

fn lock_sidecar(path: &Path) -> std::io::Result<fs::File> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("user_profiles.json");
    let lock = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path.with_file_name(format!("{name}.lock")))?;
    lock.lock()?;
    Ok(lock)
}

fn read_bounded_text(path: &Path) -> std::io::Result<Option<String>> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
        && !parent.exists()
    {
        return Ok(None);
    }
    let _lock = lock_sidecar(path)?;
    let file = match fs::File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let mut bytes = Vec::new();
    file.take((MAX_SAVED_PROFILES_BYTES + 1) as u64)
        .read_to_end(&mut bytes)?;
    if bytes.len() > MAX_SAVED_PROFILES_BYTES {
        return Err(std::io::Error::new(
            ErrorKind::InvalidData,
            "saved profiles file is too large",
        ));
    }
    String::from_utf8(bytes)
        .map(Some)
        .map_err(|_| std::io::Error::new(ErrorKind::InvalidData, "saved profiles are not UTF-8"))
}

fn move_corrupt_aside(path: &Path) -> std::io::Result<PathBuf> {
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs());
    let stem = path
        .file_stem()
        .and_then(|name| name.to_str())
        .unwrap_or("user_profiles");
    let extension = path
        .extension()
        .and_then(|name| name.to_str())
        .unwrap_or("json");
    let aside = path.with_file_name(format!(
        "{stem}.corrupt-{timestamp}-{}.{}",
        uuid::Uuid::new_v4().simple(),
        extension
    ));
    fs::rename(path, &aside)?;
    Ok(aside)
}

fn default_preset_for_name(username: &str) -> u8 {
    let sum = username
        .bytes()
        .fold(0u32, |acc, b| acc.wrapping_add(u32::from(b)));
    (sum % 8) as u8
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn last_used_survives_sign_out_and_is_scoped_to_server() {
        let mut store = SavedProfiles::open(None);
        let url = "https://media.example";
        store.remember(url, "a");
        store.remember(url, "b");
        store.remember("https://other.example", "c");
        store.clear_auto_resume();
        assert_eq!(store.auto_resume_for(url), None);
        assert!(store.for_server(url)[1].last_used);
        store.remember(url, "a");
        assert!(store.for_server(url)[0].last_used);
        assert!(!store.for_server(url)[1].last_used);
        assert!(store.for_server("https://other.example")[0].last_used);
    }

    #[test]
    fn remembers_and_updates_avatars_per_server_without_secrets() {
        let mut store = SavedProfiles::open(None);
        store.remember("https://media.example/", "viewer");
        store.remember("https://media.example", "guest");
        assert_eq!(store.for_server("https://media.example").len(), 2);

        store.set_avatar("https://media.example", "viewer", ProfileAvatar::Preset(3));
        assert_eq!(
            store.avatar_for("https://media.example/", "VIEWER"),
            ProfileAvatar::Preset(3)
        );
        store.remove("https://media.example", "guest");
        assert_eq!(store.for_server("https://media.example").len(), 1);
    }

    #[test]
    fn corrupt_profile_file_is_preserved_and_later_saves_do_not_overwrite_it() {
        let dir =
            std::env::temp_dir().join(format!("kattri-saved-profiles-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).expect("create test directory");
        let path = dir.join("user_profiles.json");
        std::fs::write(&path, b"{ not valid profile json").expect("write corrupt fixture");

        let mut store = SavedProfiles::open(Some(path.clone()));
        assert!(store.for_server("https://media.example").is_empty());
        assert!(store.notice().is_some());
        let aside = std::fs::read_dir(&dir)
            .expect("read test directory")
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .find(|candidate| {
                candidate
                    .file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| {
                        name.starts_with("user_profiles.corrupt-") && name.ends_with(".json")
                    })
            })
            .expect("corrupt profile file preserved with a timestamped name");
        assert_eq!(
            std::fs::read(&aside).expect("read preserved fixture"),
            b"{ not valid profile json",
            "a corrupt profile file must not be overwritten"
        );
        store.remember("https://media.example", "viewer");
        store.set_avatar("https://media.example", "viewer", ProfileAvatar::Preset(2));
        store.clear_auto_resume();
        assert!(!std::fs::read(&path).expect("fresh file").is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
