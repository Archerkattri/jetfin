//! Private storage locations used by the native client.

use std::path::{Path, PathBuf};

/// Folder under local application data for a managed media engine (libmpv).
///
/// The engine installer and the player loader both use this name, through
/// [`AppDirs::media_engine_dir`].
pub const MEDIA_ENGINE_FOLDER: &str = "media-engine";

pub struct AppDirs {
    config: PathBuf,
    config_local: PathBuf,
    data_local: PathBuf,
    cache: PathBuf,
}

#[cfg(target_os = "android")]
static ANDROID_FILES: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

/// Installs the private application directory obtained from NativeActivity.
#[cfg(target_os = "android")]
pub fn initialize_android(files: PathBuf) {
    let _ = ANDROID_FILES.set(files);
}

impl AppDirs {
    pub fn get() -> Option<Self> {
        #[cfg(target_os = "android")]
        {
            let files = ANDROID_FILES.get()?;
            Some(Self {
                config: files.join("config"),
                config_local: files.join("config"),
                data_local: files.join("data"),
                cache: files.join("cache"),
            })
        }
        #[cfg(not(target_os = "android"))]
        {
            let dirs = directories::ProjectDirs::from("org", "Jellyfin", "Kattri")?;
            #[cfg(debug_assertions)]
            if let Some(root) = std::env::var_os("KATTRI_DEBUG_APP_DIR").map(PathBuf::from) {
                static DEBUG_ROOT: std::sync::OnceLock<Option<PathBuf>> =
                    std::sync::OnceLock::new();
                let root = DEBUG_ROOT
                    .get_or_init(|| validate_debug_root(&root, &dirs))
                    .as_ref()?;
                return Some(Self {
                    config: root.join("config"),
                    config_local: root.join("config_local"),
                    data_local: root.join("data_local"),
                    cache: root.join("cache"),
                });
            }
            Some(Self {
                config: dirs.config_dir().into(),
                config_local: dirs.config_local_dir().into(),
                data_local: dirs.data_local_dir().into(),
                cache: dirs.cache_dir().into(),
            })
        }
    }

    pub fn config_dir(&self) -> &Path {
        &self.config
    }

    pub fn config_local_dir(&self) -> &Path {
        &self.config_local
    }

    pub fn data_local_dir(&self) -> &Path {
        &self.data_local
    }

    pub fn cache_dir(&self) -> &Path {
        &self.cache
    }

    /// The managed media engine folder: profile-independent application data.
    ///
    /// `FsEngineStore` keeps the active, previous and staging engine copies
    /// below this folder, and the player loader prefers `active/` over the
    /// system library.
    pub fn media_engine_dir(&self) -> PathBuf {
        self.data_local_dir().join(MEDIA_ENGINE_FOLDER)
    }
}

#[cfg(all(debug_assertions, not(target_os = "android")))]
fn validate_debug_root(root: &Path, dirs: &directories::ProjectDirs) -> Option<PathBuf> {
    use std::path::Component;

    if !root.is_absolute()
        || root.parent().is_none()
        || root.components().any(|part| part == Component::ParentDir)
    {
        return None;
    }
    for ancestor in root.ancestors() {
        let metadata = std::fs::symlink_metadata(ancestor).ok()?;
        if !metadata.is_dir() || is_redirect(&metadata) {
            return None;
        }
    }
    let root = root.canonicalize().ok()?;
    for real in [
        dirs.config_dir(),
        dirs.config_local_dir(),
        dirs.data_local_dir(),
        dirs.cache_dir(),
    ] {
        // Resolve the existing part even when the application has never created its folder.
        let (ancestor, canonical) = real
            .ancestors()
            .find_map(|path| path.canonicalize().ok().map(|canonical| (path, canonical)))?;
        let real = canonical.join(real.strip_prefix(ancestor).ok()?);
        #[cfg(windows)]
        let (root, real) = (
            PathBuf::from(root.to_string_lossy().to_lowercase()),
            PathBuf::from(real.to_string_lossy().to_lowercase()),
        );
        if root.starts_with(&real) || real.starts_with(&root) {
            return None;
        }
    }
    // Existing entries may contain a junction below the root, including a store file.
    let mut pending = vec![root.clone()];
    while let Some(directory) = pending.pop() {
        for entry in std::fs::read_dir(directory).ok()? {
            let path = entry.ok()?.path();
            let metadata = std::fs::symlink_metadata(&path).ok()?;
            if is_redirect(&metadata) {
                return None;
            }
            if metadata.is_dir() {
                pending.push(path);
            }
        }
    }
    Some(root)
}

#[cfg(all(debug_assertions, not(target_os = "android")))]
fn is_redirect(metadata: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt as _;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return true;
        }
    }
    metadata.file_type().is_symlink()
}

#[cfg(all(test, debug_assertions, not(target_os = "android")))]
mod tests {
    use super::*;

    #[test]
    fn debug_override_rejects_relative_and_owner_paths() {
        let dirs = directories::ProjectDirs::from("org", "Jellyfin", "Kattri")
            .expect("desktop project directories");
        for path in [Path::new(""), Path::new("relative"), dirs.config_dir()] {
            assert!(validate_debug_root(path, &dirs).is_none());
        }
    }

    #[test]
    fn debug_override_accepts_a_fresh_temp_directory() {
        let dirs = directories::ProjectDirs::from("org", "Jellyfin", "Kattri")
            .expect("desktop project directories");
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("system clock")
            .as_nanos();
        let root = std::env::temp_dir()
            .canonicalize()
            .expect("temp directory")
            .join(format!("jetfin-app-dirs-{}-{nonce}", std::process::id()));
        std::fs::create_dir(&root).expect("create isolated directory");
        let actual = validate_debug_root(&root, &dirs);
        let expected = root.canonicalize().expect("canonical isolated directory");
        std::fs::remove_dir(&root).expect("remove empty isolated directory");
        assert_eq!(actual, Some(expected));
    }

    #[test]
    fn the_managed_engine_folder_is_under_local_application_data() {
        let Some(dirs) = AppDirs::get() else {
            return;
        };
        assert_eq!(
            dirs.media_engine_dir(),
            dirs.data_local_dir().join(MEDIA_ENGINE_FOLDER)
        );
        assert!(dirs.media_engine_dir().ends_with(MEDIA_ENGINE_FOLDER));
    }
}
