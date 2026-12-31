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
            let dirs = directories::ProjectDirs::from("org", "Jetfin", "Jetfin")?;
            let legacy = directories::ProjectDirs::from("org", "Jellyfin", "Kattri");
            #[cfg(debug_assertions)]
            if let Some(root) = std::env::var_os("KATTRI_DEBUG_APP_DIR").map(PathBuf::from) {
                static DEBUG_ROOT: std::sync::OnceLock<Option<PathBuf>> =
                    std::sync::OnceLock::new();
                let root = DEBUG_ROOT
                    .get_or_init(|| {
                        let checked = validate_debug_root(&root, &dirs)?;
                        if let Some(old) = legacy.as_ref() {
                            validate_debug_root(&root, old)?;
                        }
                        Some(checked)
                    })
                    .as_ref()?;
                return Some(Self {
                    config: root.join("config"),
                    config_local: root.join("config_local"),
                    data_local: root.join("data_local"),
                    cache: root.join("cache"),
                });
            }
            // A failed copy must not let default settings become authoritative.
            // Leave storage unavailable for this run and retry on the next launch.
            static MIGRATED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
            if !MIGRATED.get_or_init(|| {
                legacy
                    .as_ref()
                    .is_none_or(|old| migrate_legacy_project_dirs(old, &dirs).is_ok())
            }) {
                return None;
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

#[cfg(not(target_os = "android"))]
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

/// Maximum directory nesting copied during one-time legacy data migration.
#[cfg(not(target_os = "android"))]
const MAX_MIGRATION_DEPTH: usize = 16;

/// Copy-forward migration from `Jellyfin/Kattri` to `Jetfin`. Never deletes legacy files.
/// Disposable cache directories are skipped so startup stays fast and light.
#[cfg(not(target_os = "android"))]
fn migrate_legacy_project_dirs(
    legacy: &directories::ProjectDirs,
    current: &directories::ProjectDirs,
) -> std::io::Result<()> {
    let pairs = [
        (legacy.config_dir(), current.config_dir()),
        (legacy.config_local_dir(), current.config_local_dir()),
        (legacy.data_local_dir(), current.data_local_dir()),
    ];
    for (old_dir, new_dir) in pairs {
        if old_dir == new_dir {
            continue;
        }
        copy_dir_if_target_empty(old_dir, new_dir)?;
    }
    Ok(())
}

#[cfg(not(target_os = "android"))]
fn copy_dir_if_target_empty(src: &Path, dst: &Path) -> std::io::Result<()> {
    use std::fs;
    let meta = match fs::symlink_metadata(src) {
        Ok(meta) => meta,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    if !meta.is_dir() || is_redirect(&meta) {
        return Ok(());
    }
    if dst.try_exists()? {
        if is_redirect(&fs::symlink_metadata(dst)?) {
            return Err(std::io::Error::other("redirected migration destination"));
        }
        if fs::read_dir(dst)?.next().transpose()?.is_some() {
            return Ok(());
        }
    }
    let parent = dst
        .parent()
        .ok_or_else(|| std::io::Error::other("missing migration parent"))?;
    fs::create_dir_all(parent)?;
    let staged = tempfile::Builder::new()
        .prefix(".jetfin-migration-")
        .tempdir_in(parent)?;
    copy_legacy_tree(src, staged.path(), 0)?;
    // Windows cannot rename a directory over an empty directory. remove_dir
    // fails safely if another process has populated it in the meantime.
    #[cfg(windows)]
    if dst.try_exists()? && fs::read_dir(dst)?.next().transpose()?.is_none() {
        fs::remove_dir(dst)?;
    }
    match fs::rename(staged.path(), dst) {
        Ok(()) => Ok(()),
        // A concurrent launch may already have published its complete tree.
        Err(_) if dst.is_dir() && fs::read_dir(dst)?.next().transpose()?.is_some() => Ok(()),
        Err(e) => Err(e),
    }
}

#[cfg(not(target_os = "android"))]
fn copy_legacy_tree(src: &Path, dst: &Path, depth: usize) -> std::io::Result<()> {
    if depth > MAX_MIGRATION_DEPTH {
        return Err(std::io::Error::other(
            "legacy directory depth limit exceeded",
        ));
    }
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let path = entry.path();
        let meta = std::fs::symlink_metadata(&path)?;
        if is_redirect(&meta) {
            continue;
        }
        let target = dst.join(entry.file_name());
        if meta.is_dir() {
            std::fs::create_dir(&target)?;
            copy_legacy_tree(&path, &target, depth + 1)?;
        } else if meta.is_file()
            && !path
                .extension()
                .is_some_and(|ext| ext == "lock" || ext == "tmp")
        {
            std::fs::copy(&path, &target)?;
        }
    }
    Ok(())
}

#[cfg(all(test, debug_assertions, not(target_os = "android")))]
mod tests {
    use super::*;

    #[test]
    fn legacy_migration_copies_once_and_preserves_original_and_newer_files() {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("system clock")
            .as_nanos();
        let base =
            std::env::temp_dir().join(format!("jetfin-migrate-{}-{nonce}", std::process::id()));
        let old = base.join("old");
        let new = base.join("new");
        std::fs::create_dir_all(old.join("profiles/default")).expect("create old dirs");
        std::fs::write(old.join("profiles/default/settings.toml"), "v=1")
            .expect("write old settings");
        std::fs::write(old.join("device-id"), "dev-123").expect("write old device id");

        copy_dir_if_target_empty(&old, &new).expect("first migration succeeds");
        assert_eq!(
            std::fs::read_to_string(new.join("profiles/default/settings.toml"))
                .expect("read copied"),
            "v=1"
        );
        assert_eq!(
            std::fs::read_to_string(new.join("device-id")).expect("read device id"),
            "dev-123"
        );
        // Legacy files stay intact for rollback safety.
        assert!(old.join("device-id").is_file());

        // Subsequent runs never overwrite newer data in the destination.
        std::fs::write(new.join("device-id"), "dev-newer").expect("update new");
        copy_dir_if_target_empty(&old, &new).expect("second migration is a no-op");
        assert_eq!(
            std::fs::read_to_string(new.join("device-id")).expect("read preserved"),
            "dev-newer"
        );

        std::fs::remove_dir_all(&base).expect("cleanup temp migration dir");
    }

    #[test]
    fn failed_migration_leaves_no_partial_destination_and_retries() {
        let root = tempfile::tempdir().unwrap();
        let old = root.path().join("old");
        let new = root.path().join("new");
        let mut deep = old.clone();
        for _ in 0..=MAX_MIGRATION_DEPTH {
            deep.push("x");
        }
        std::fs::create_dir_all(&deep).unwrap();
        std::fs::write(old.join("settings.toml"), "preserve").unwrap();
        std::fs::write(old.join("settings.lock"), "stale").unwrap();
        assert!(copy_dir_if_target_empty(&old, &new).is_err());
        assert!(!new.exists());
        assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 1);
        std::fs::remove_dir(deep).unwrap();
        copy_dir_if_target_empty(&old, &new).unwrap();
        assert_eq!(
            std::fs::read_to_string(new.join("settings.toml")).unwrap(),
            "preserve"
        );
        assert!(!new.join("settings.lock").exists());
    }

    #[test]
    fn legacy_migration_skips_missing_source() {
        let missing = std::env::temp_dir().join("jetfin-does-not-exist-migrate-test");
        let target = std::env::temp_dir().join("jetfin-does-not-exist-migrate-dst");
        copy_dir_if_target_empty(&missing, &target).expect("missing source is ok");
        assert!(!target.exists());
    }

    #[test]
    fn debug_override_rejects_relative_and_owner_paths() {
        let dirs = directories::ProjectDirs::from("org", "Jetfin", "Jetfin")
            .expect("desktop project directories");
        for path in [Path::new(""), Path::new("relative"), dirs.config_dir()] {
            assert!(validate_debug_root(path, &dirs).is_none());
        }
    }

    #[test]
    fn debug_override_accepts_a_fresh_temp_directory() {
        let dirs = directories::ProjectDirs::from("org", "Jetfin", "Jetfin")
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
