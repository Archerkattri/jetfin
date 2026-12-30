//! Public avatar packs use one cancellable background request per selection.

use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    time::Duration,
};

use super::body::read_bounded;
use crate::ui::avatars::{self, MAX_AVATAR_FILE_BYTES, MAX_PACK_ICONS};

const MAX_INDEX_BYTES: usize = 2 * 1024 * 1024;
const PARALLEL_DOWNLOADS: usize = 8;
const RAW_PREFIX: &str = "https://raw.githubusercontent.com/cedev-1/jellyfin-avatars/";

#[derive(serde::Deserialize)]
struct Entry {
    name: String,
    #[serde(default)]
    download_url: Option<String>,
}

fn candidate(entry: Entry, pack: &str, dir: &Path) -> Option<(reqwest::Url, PathBuf)> {
    let name = entry.name;
    if name.len() > 160
        || name.starts_with('.')
        || name.contains("..")
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b" ._-()".contains(&b))
        || !avatars::is_avatar_path(Path::new(&name))
    {
        return None;
    }
    let url = reqwest::Url::parse(entry.download_url.as_deref()?).ok()?;
    let suffix = url.as_str().strip_prefix(RAW_PREFIX)?;
    let (_, path) = suffix.split_once('/')?;
    if url.query().is_some()
        || url.fragment().is_some()
        || !path.strip_prefix(pack)?.starts_with('/')
    {
        return None;
    }
    Some((url, dir.join(name)))
}

fn cached_icon(path: &Path) -> bool {
    path.symlink_metadata()
        .is_ok_and(|m| m.is_file() && (1..=MAX_AVATAR_FILE_BYTES).contains(&m.len()))
        && std::fs::File::open(path)
            .is_ok_and(|file| avatars::valid_avatar_header(std::io::BufReader::new(file)))
}

// Finish both filesystem steps on the same blocking task. Dropping a cancelled
// download between two async file operations used to strand a temporary file.
fn save_icon(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    if !avatars::valid_avatar_header(std::io::Cursor::new(bytes)) {
        return Err(std::io::ErrorKind::InvalidData.into());
    }
    let tmp = path.with_extension(format!("{}.tmp", uuid::Uuid::new_v4()));
    let mut file = std::fs::File::create_new(&tmp)?;
    let written = file.write_all(bytes);
    drop(file);
    if let Err(error) = written.and_then(|()| std::fs::rename(&tmp, path)) {
        let _ = std::fs::remove_file(tmp);
        return Err(error);
    }
    Ok(())
}

async fn sync_icon(client: reqwest::Client, url: reqwest::Url, path: PathBuf) -> Option<PathBuf> {
    let cached = path.clone();
    if tokio::task::spawn_blocking(move || cached_icon(&cached))
        .await
        .ok()?
    {
        return Some(path);
    }
    let response = client.get(url).send().await.ok()?;
    if response.status() != reqwest::StatusCode::OK {
        return None;
    }
    let bytes = read_bounded(response, MAX_AVATAR_FILE_BYTES as usize)
        .await
        .ok()?;
    tokio::task::spawn_blocking(move || save_icon(&path, &bytes).ok().map(|()| path))
        .await
        .ok()?
}

pub(super) async fn fetch(pack: &str) -> Result<(Vec<PathBuf>, usize), String> {
    use avatars::local_avatar_pack_dir;

    let dir = local_avatar_pack_dir(pack).ok_or("Unknown avatar pack or unavailable folder.")?;
    tokio::fs::create_dir_all(&dir)
        .await
        .map_err(|_| "Could not create avatar folder.")?;
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(20))
        .redirect(reqwest::redirect::Policy::none())
        .user_agent("jellyfin-kattri")
        .build()
        .map_err(|_| "Could not start avatar download.")?;
    let index = format!("https://api.github.com/repos/cedev-1/jellyfin-avatars/contents/{pack}");
    let response = client
        .get(index)
        .send()
        .await
        .map_err(|_| "Could not reach character pack index.")?;
    if !response.status().is_success() {
        return Err(format!(
            "Character pack index returned HTTP {}",
            response.status()
        ));
    }
    let body = read_bounded(response, MAX_INDEX_BYTES)
        .await
        .map_err(|_| "Could not read character pack index.")?;
    let entries: Vec<Entry> =
        serde_json::from_slice(&body).map_err(|_| "Invalid character pack index.")?;
    let mut seen = HashSet::new();
    let mut candidates = entries
        .into_iter()
        .filter_map(|entry| candidate(entry, pack, &dir))
        .filter(|(_, path)| seen.insert(path.as_os_str().to_ascii_lowercase()))
        .take(MAX_PACK_ICONS);
    let mut jobs = tokio::task::JoinSet::new();
    let mut paths = Vec::new();
    let mut missing = 0;
    loop {
        while jobs.len() < PARALLEL_DOWNLOADS {
            let Some((url, path)) = candidates.next() else {
                break;
            };
            jobs.spawn(sync_icon(client.clone(), url, path));
        }
        match jobs.join_next().await {
            Some(Ok(Some(path))) => paths.push(path),
            Some(_) => missing += 1,
            None => break,
        }
    }
    if paths.is_empty() {
        return Err("No character icons available. Try syncing again.".into());
    }
    paths.sort_by_cached_key(|path| avatars::natural_avatar_sort_key(path));
    Ok((paths, missing))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_or_interrupted_writes_never_displace_an_existing_icon() {
        let dir = std::env::temp_dir().join(format!("jetfin-avatars-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("hero.png");
        let mut png = std::io::Cursor::new(Vec::new());
        image::DynamicImage::new_rgb8(2, 2)
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        let png = png.into_inner();
        std::fs::write(&path, b"broken").unwrap();
        assert!(!cached_icon(&path));
        save_icon(&path, &png).unwrap();
        assert!(cached_icon(&path));
        for invalid in [&b""[..], b"not an image", &png[..8]] {
            assert!(save_icon(&path, invalid).is_err());
            assert_eq!(std::fs::read(&path).unwrap(), png);
        }
        let occupied = dir.join("directory");
        std::fs::create_dir(&occupied).unwrap();
        assert!(save_icon(&occupied, &png).is_err());
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn pack_names_and_origins_are_both_confined() {
        let dir = Path::new("cache");
        let entry = |name: &str, url: &str| Entry {
            name: name.into(),
            download_url: Some(url.into()),
        };
        let url = format!("{RAW_PREFIX}main/dp/hero.png");
        for name in [
            "../hero.png",
            "sub/hero.png",
            "sub\\hero.png",
            "D:hero.png",
            ".png",
            "photo.exe",
        ] {
            assert!(candidate(entry(name, &url), "dp", dir).is_none());
        }
        for origin in [
            "https://example.org/",
            "https://raw.githubusercontent.com/other/",
            "http://localhost/",
        ] {
            assert!(
                candidate(
                    entry("hero.png", &url.replace(RAW_PREFIX, origin)),
                    "dp",
                    dir
                )
                .is_none()
            );
        }
        assert!(candidate(entry("hero.png", &url), "nf", dir).is_none());
        for ext in ["png", "JPG", "gif", "webp", "jpeg"] {
            let name = format!("hero.{ext}");
            let (_, path) =
                candidate(entry(&name, &url.replace("hero.png", &name)), "dp", dir).unwrap();
            assert_eq!(path, dir.join(name));
        }
    }
}
