//! Seek-bar preview thumbnails from the server's trickplay sheets. The manifest is read once per
//! played item; sheets are fetched only when the viewer hovers or drags over a position they
//! cover, and only a few decoded sheets are kept (a 10x10 sheet of 320 px thumbnails is about
//! 23 MB of RGBA). An item without trickplay data shows no thumbnail.

use std::collections::{HashMap, HashSet, VecDeque};
use std::time::Duration;

use jellyfin_api::trickplay::{TrickplayInfo, pick_resolution};

/// Decoded sheets kept as textures; the least recently shown one is dropped first.
pub(crate) const MAX_SHEETS: usize = 4;
/// Sheet requests in flight at once, so a fast drag does not queue the whole video.
const MAX_PENDING: usize = 2;
/// Budget for all retained RGBA sheets, also the largest accepted single sheet.
const MAX_DECODED_SHEET_BYTES: usize = 64 * 1024 * 1024;

/// One thumbnail ready to paint: a texture and the part of it that holds the thumbnail.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SeekThumbnail {
    pub texture: egui::TextureId,
    pub uv: egui::Rect,
    /// Width over height of one thumbnail.
    pub aspect: f32,
}

struct Sheet {
    index: u32,
    texture: egui::TextureHandle,
    size: [usize; 2],
}

/// Trickplay state of the item now playing.
#[derive(Default)]
pub(crate) struct TrickplayState {
    item_id: Option<String>,
    media_source_id: Option<String>,
    manifest_request: Option<u64>,
    info: Option<TrickplayInfo>,
    /// Least recently shown first.
    sheets: VecDeque<Sheet>,
    pending: HashMap<u64, u32>,
    failed: HashSet<u32>,
}

/// What [`TrickplayState::thumbnail`] needs from the caller: a sheet to fetch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SheetRequest {
    pub width: u32,
    pub sheet: u32,
}

impl TrickplayState {
    /// Start over for a newly played item; the manifest request is `request_id`.
    pub(crate) fn start(
        &mut self,
        item_id: String,
        media_source_id: Option<String>,
        request_id: u64,
    ) {
        *self = Self {
            item_id: Some(item_id),
            media_source_id,
            manifest_request: Some(request_id),
            ..Self::default()
        };
    }

    pub(crate) fn clear(&mut self) {
        *self = Self::default();
    }

    pub(crate) fn item_id(&self) -> Option<&str> {
        self.item_id.as_deref()
    }

    pub(crate) fn media_source_id(&self) -> Option<&str> {
        self.media_source_id.as_deref()
    }

    /// Keeps the resolution Jellyfin Web would pick for a screen `screen_width_px` wide: the
    /// widest one up to a fifth of it.
    pub(crate) fn resolutions_loaded(
        &mut self,
        request_id: u64,
        item_id: &str,
        resolutions: &[TrickplayInfo],
        screen_width_px: f32,
    ) {
        if self.manifest_request != Some(request_id) || self.item_id.as_deref() != Some(item_id) {
            return;
        }
        self.manifest_request = None;
        let max_width = (screen_width_px.max(0.0) * 0.2) as u32;
        self.info = pick_resolution(resolutions, max_width);
    }

    /// The thumbnail at `position`, if its sheet is loaded. Otherwise the sheet to fetch, when
    /// it has not failed and not too many fetches are running.
    pub(crate) fn thumbnail(
        &mut self,
        position: Duration,
    ) -> (Option<SeekThumbnail>, Option<SheetRequest>) {
        let Some(info) = self.info else {
            return (None, None);
        };
        let Some(cell) = info.locate(position) else {
            return (None, None);
        };
        if let Some(found) = self
            .sheets
            .iter()
            .position(|sheet| sheet.index == cell.sheet)
        {
            // Most recently shown last, so eviction drops the sheet viewed longest ago.
            let Some(sheet) = self.sheets.remove(found) else {
                return (None, None);
            };
            let thumbnail = thumbnail_in(&info, cell.column, cell.row, &sheet);
            self.sheets.push_back(sheet);
            return (thumbnail, None);
        }
        let requested = self.pending.values().any(|sheet| *sheet == cell.sheet);
        if requested || self.failed.contains(&cell.sheet) || self.pending.len() >= MAX_PENDING {
            return (None, None);
        }
        (
            None,
            Some(SheetRequest {
                width: info.width,
                sheet: cell.sheet,
            }),
        )
    }

    pub(crate) fn sheet_requested(&mut self, request_id: u64, sheet: u32) {
        self.pending.insert(request_id, sheet);
    }

    /// Stores a fetched sheet as a texture. A failed sheet is not asked for again for this item.
    pub(crate) fn sheet_loaded(
        &mut self,
        ctx: &egui::Context,
        request_id: u64,
        item_id: &str,
        image: Option<egui::ColorImage>,
    ) {
        let Some(index) = self.pending.remove(&request_id) else {
            return;
        };
        if self.item_id.as_deref() != Some(item_id) {
            return;
        }
        let Some(image) = image else {
            self.failed.insert(index);
            return;
        };
        let size = image.size;
        let max_side = ctx.input(|input| input.max_texture_side);
        let Some(bytes) = sheet_bytes(size).filter(|&bytes| {
            bytes / 4 == image.pixels.len() && size.iter().all(|&side| side <= max_side)
        }) else {
            self.failed.insert(index);
            return;
        };
        self.sheets.retain(|sheet| sheet.index != index);
        let mut used: usize = self.sheets.iter().map(Sheet::bytes).sum();
        while self.sheets.len() >= MAX_SHEETS || used + bytes > MAX_DECODED_SHEET_BYTES {
            let Some(oldest) = self.sheets.pop_front() else {
                break;
            };
            used -= oldest.bytes();
        }
        let texture = ctx.load_texture(
            format!("kattri-trickplay:{item_id}:{index}"),
            image,
            egui::TextureOptions::LINEAR,
        );
        self.sheets.push_back(Sheet {
            index,
            texture,
            size,
        });
    }

    #[cfg(test)]
    fn loaded_sheets(&self) -> Vec<u32> {
        self.sheets.iter().map(|sheet| sheet.index).collect()
    }
}

impl Sheet {
    fn bytes(&self) -> usize {
        self.size[0] * self.size[1] * 4
    }
}

pub(crate) fn sheet_bytes([width, height]: [usize; 2]) -> Option<usize> {
    let bytes = width.checked_mul(height)?.checked_mul(4)?;
    (1..=MAX_DECODED_SHEET_BYTES)
        .contains(&bytes)
        .then_some(bytes)
}

pub(crate) fn sheet_image(size: [usize; 2], rgba: &[u8]) -> egui::ColorImage {
    // JPEG sheets are opaque. Reduce alpha in cache-sized blocks so the compiler can
    // vectorize the scan and we can stop early for sheets that need premultiplication.
    let (pixels, _) = rgba.as_chunks::<4>();
    let opaque = pixels
        .chunks(1024)
        .all(|block| block.iter().fold(255, |alpha, p| alpha & p[3]) == 255);
    if opaque {
        egui::ColorImage::from_rgba_premultiplied(size, rgba)
    } else {
        egui::ColorImage::from_rgba_unmultiplied(size, rgba)
    }
}

/// The thumbnail at `column`, `row` of `sheet`. The last sheet can have fewer rows, so the UV
/// rectangle is taken from the decoded size, not from the full sheet layout.
fn thumbnail_in(
    info: &TrickplayInfo,
    column: u32,
    row: u32,
    sheet: &Sheet,
) -> Option<SeekThumbnail> {
    let [sheet_width, sheet_height] = sheet.size;
    let (sheet_width, sheet_height) = (sheet_width as f32, sheet_height as f32);
    let left = (column * info.width) as f32;
    let top = (row * info.height) as f32;
    let right = left + info.width as f32;
    let bottom = top + info.height as f32;
    if right > sheet_width + 0.5 || bottom > sheet_height + 0.5 {
        return None;
    }
    Some(SeekThumbnail {
        texture: sheet.texture.id(),
        uv: egui::Rect::from_min_max(
            egui::pos2(left / sheet_width, top / sheet_height),
            egui::pos2(
                (right / sheet_width).min(1.0),
                (bottom / sheet_height).min(1.0),
            ),
        ),
        aspect: info.width as f32 / info.height as f32,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sheet_conversion_matches_egui_across_block_boundaries() {
        let mut rgba = [19, 88, 217, 255].repeat(1026);
        for (pixel, alpha) in [(0, 255), (1025, 128), (1024, 0), (1023, 254), (0, 1)] {
            rgba[pixel * 4 + 3] = alpha;
            assert_eq!(
                sheet_image([1026, 1], &rgba).pixels,
                egui::ColorImage::from_rgba_unmultiplied([1026, 1], &rgba).pixels
            );
            rgba[pixel * 4 + 3] = 255;
        }
    }

    #[test]
    #[ignore = "release timing only, run with --ignored --nocapture"]
    fn benchmark_opaque_sheet_conversion() {
        use std::hint::black_box;
        let rgba = [19, 88, 217, 255].repeat(3200 * 1800);
        let mut samples = [Vec::new(), Vec::new()];
        for round in 0..22 {
            for i in [round % 2, 1 - round % 2] {
                let start = std::time::Instant::now();
                let image = if i == 0 {
                    egui::ColorImage::from_rgba_unmultiplied([3200, 1800], black_box(&rgba))
                } else {
                    sheet_image([3200, 1800], black_box(&rgba))
                };
                black_box(image);
                if round >= 2 {
                    samples[i].push(start.elapsed());
                }
            }
        }
        for (name, mut times) in ["egui", "sheet_image"].into_iter().zip(samples) {
            times.sort_unstable();
            eprintln!("{name} median {:?}", times[times.len() / 2]);
        }
    }

    fn info() -> TrickplayInfo {
        TrickplayInfo {
            width: 4,
            height: 2,
            tile_width: 2,
            tile_height: 2,
            thumbnail_count: 30,
            interval: 1_000,
        }
    }

    fn sheet_pixels() -> Option<egui::ColorImage> {
        Some(egui::ColorImage::filled([8, 4], egui::Color32::WHITE))
    }

    fn started() -> TrickplayState {
        let mut state = TrickplayState::default();
        state.start("ep".into(), Some("src".into()), 1);
        state.resolutions_loaded(1, "ep", &[info()], 1920.0);
        state
    }

    #[test]
    fn no_manifest_or_a_stale_one_shows_nothing() {
        let mut state = TrickplayState::default();
        state.start("ep".into(), None, 1);
        state.resolutions_loaded(2, "ep", &[info()], 1920.0);
        assert_eq!(state.thumbnail(Duration::ZERO), (None, None));
        state.resolutions_loaded(1, "ep", &[], 1920.0);
        assert_eq!(state.thumbnail(Duration::ZERO), (None, None));
    }

    #[test]
    fn a_missing_sheet_is_requested_once_then_painted_from_its_texture() {
        let ctx = egui::Context::default();
        let mut state = started();
        // Thumbnail 5 at 5.5 s: sheet 1 (4 per sheet), column 1, row 0.
        let (thumbnail, request) = state.thumbnail(Duration::from_millis(5_500));
        assert!(thumbnail.is_none());
        assert_eq!(request, Some(SheetRequest { width: 4, sheet: 1 }));
        state.sheet_requested(10, 1);
        assert_eq!(state.thumbnail(Duration::from_millis(5_500)), (None, None));
        state.sheet_loaded(&ctx, 10, "ep", sheet_pixels());
        let (thumbnail, request) = state.thumbnail(Duration::from_millis(5_500));
        assert!(request.is_none());
        let thumbnail = thumbnail.expect("thumbnail");
        assert_eq!(
            thumbnail.uv,
            egui::Rect::from_min_max(egui::pos2(0.5, 0.0), egui::pos2(1.0, 0.5))
        );
        assert_eq!(thumbnail.aspect, 2.0);
    }

    #[test]
    fn failed_sheets_are_not_retried_and_fetches_are_bounded() {
        let ctx = egui::Context::default();
        let mut state = started();
        state.sheet_requested(10, 0);
        state.sheet_loaded(&ctx, 10, "ep", None);
        assert_eq!(state.thumbnail(Duration::ZERO), (None, None));
        state.sheet_requested(11, 1);
        state.sheet_requested(12, 2);
        // Two fetches are running, so sheet 3 waits.
        assert_eq!(state.thumbnail(Duration::from_secs(13)), (None, None));
    }

    #[test]
    fn only_the_most_recently_shown_sheets_are_kept() {
        let ctx = egui::Context::default();
        let mut state = started();
        for sheet in 0..MAX_SHEETS as u32 {
            state.sheet_requested(u64::from(sheet) + 10, sheet);
            state.sheet_loaded(&ctx, u64::from(sheet) + 10, "ep", sheet_pixels());
        }
        // Showing sheet 0 again makes sheet 1 the oldest, so loading another drops it.
        assert!(state.thumbnail(Duration::ZERO).0.is_some());
        state.sheet_requested(20, 6);
        state.sheet_loaded(&ctx, 20, "ep", sheet_pixels());
        assert_eq!(state.loaded_sheets(), [2, 3, 0, 6]);
    }

    #[test]
    fn large_sheets_respect_the_byte_budget_and_recent_hits() {
        let ctx = egui::Context::default();
        ctx.input_mut(|input| input.max_texture_side = 4096);
        let mut state = started();
        for index in 0..3 {
            if index == 2 {
                assert!(state.thumbnail(Duration::ZERO).0.is_some());
            }
            let id = 10 + u64::from(index);
            state.sheet_requested(id, index);
            state.sheet_loaded(
                &ctx,
                id,
                "ep",
                Some(egui::ColorImage::filled([3200, 1800], egui::Color32::WHITE)),
            );
        }
        assert_eq!(state.loaded_sheets(), [0, 2]);
        assert_eq!(state.thumbnail(Duration::from_secs(4)).1.unwrap().sheet, 1);
    }

    #[test]
    fn renderer_limit_is_checked_before_eviction_or_upload() {
        let ctx = egui::Context::default();
        ctx.input_mut(|input| input.max_texture_side = 8);
        let mut state = started();
        state.sheet_requested(10, 0);
        state.sheet_loaded(&ctx, 10, "ep", sheet_pixels());
        for (id, size) in [(11, [9, 4]), (12, [4, 9])] {
            state.sheet_requested(id, 1);
            state.sheet_loaded(
                &ctx,
                id,
                "ep",
                Some(egui::ColorImage::filled(size, egui::Color32::WHITE)),
            );
            assert!(state.failed.contains(&1));
            assert_eq!(state.loaded_sheets(), [0]);
        }
    }

    #[test]
    fn a_sheet_for_a_previous_item_is_dropped() {
        let ctx = egui::Context::default();
        let mut state = started();
        state.sheet_requested(10, 0);
        state.start("next".into(), None, 2);
        state.sheet_loaded(&ctx, 10, "ep", sheet_pixels());
        assert!(state.loaded_sheets().is_empty());
    }

    #[test]
    fn empty_and_oversized_sheets_are_rejected_before_texture_creation() {
        let ctx = egui::Context::default();
        let mut state = started();
        state.sheet_requested(10, 0);
        state.sheet_loaded(
            &ctx,
            10,
            "ep",
            Some(egui::ColorImage::filled([0, 0], egui::Color32::WHITE)),
        );
        assert!(state.loaded_sheets().is_empty());
        assert!(state.failed.contains(&0));

        state.sheet_requested(11, 1);
        let mut malformed = sheet_pixels().unwrap();
        malformed.size = [4096, 4096];
        state.sheet_loaded(&ctx, 11, "ep", Some(malformed));
        assert_eq!(sheet_bytes([4096, 4096]), Some(MAX_DECODED_SHEET_BYTES));
        assert_eq!(sheet_bytes([4096, 4097]), None);
        assert_eq!(sheet_bytes([usize::MAX, 2]), None);
        assert!(state.loaded_sheets().is_empty());
        assert!(state.failed.contains(&1));
    }
}
