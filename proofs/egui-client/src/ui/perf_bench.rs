//! Synthetic library-navigation benchmark. Enabled by the `perf-bench` feature only.
//!
//! Drives repeated headless `draw` frames on a connected Movies grid, alternating a synthetic
//! Right-arrow key press (focus navigation) with plain repaints (render). Reports wall-clock
//! batch timing so a focused hot-path change can be compared before and after. The test also
//! asserts a generous per-frame budget (see `FRAME_BUDGET_MS`): it is a regression guard
//! against order-of-magnitude slowdowns on this synthetic grid, not a performance claim
//! about real hardware or real libraries (UI-12).

use std::time::{Duration, Instant};

use egui::{Event, Key, Modifiers, Pos2, RawInput, Rect, Vec2};

use crate::app::{AppView, ConnectionStatus, KattriApp, Page};
use crate::catalog::MediaItem;
use crate::worker::ServerIdentity;
use jellyfin_api::BaseItemDto;

fn movie(id: &str) -> BaseItemDto {
    serde_json::from_value(serde_json::json!({
        "Id": id,
        "Name": format!("Movie {id}"),
        "Type": "Movie",
        "ProductionYear": 2020,
        "UserData": {"Played": false, "IsFavorite": false},
    }))
    .expect("synthetic movie fixture")
}

fn connected_app(ctx: egui::Context, count: usize) -> KattriApp {
    let mut app = KattriApp::new_for_test(ctx);
    app.apply_connection_status(ConnectionStatus::Connected);
    app.server = Some(ServerIdentity {
        name: "perf".into(),
        version: Some("test".into()),
        id: None,
    });
    app.navigation.view = AppView::Library;
    app.navigation.page = Page::Movies;
    app.items = (0..count)
        .map(|i| MediaItem::poster_from_api(movie(&format!("movie-{i:05}"))))
        .collect();
    app.total_record_count = Some(count as u32);
    app
}

fn frame(ctx: &egui::Context, app: &mut KattriApp, navigate: bool) {
    let events = if navigate {
        vec![Event::Key {
            key: Key::ArrowRight,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
            physical_key: None,
        }]
    } else {
        Vec::new()
    };
    let mut output = ctx.run_ui(
        RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1920.0, 1080.0))),
            events,
            ..Default::default()
        },
        |ui| super::draw(ui, app, 1920.0),
    );
    output.textures_delta.clear();
}

fn bench(count: usize, batches: usize, frames_per_batch: usize) -> (Duration, Duration) {
    let ctx = egui::Context::default();
    let mut app = connected_app(ctx.clone(), count);
    // Warm-up: populate first-frame layout, font/galley caches and focus graph.
    for i in 0..16 {
        frame(&ctx, &mut app, i % 2 == 0);
    }

    let mut nav_total = Duration::ZERO;
    let mut render_total = Duration::ZERO;
    assert!(frames_per_batch.is_multiple_of(2));
    for _ in 0..batches {
        for _ in 0..frames_per_batch / 2 {
            // Keep the input pattern identical, but charge each frame to its own
            // category. Alternating whole batches mixes both costs in each total.
            let start = Instant::now();
            frame(&ctx, &mut app, true);
            nav_total += start.elapsed();
            let start = Instant::now();
            frame(&ctx, &mut app, false);
            render_total += start.elapsed();
        }
    }
    (nav_total, render_total)
}

#[test]
fn synthetic_library_navigation_batch_timing() {
    const COUNT: usize = 1000;
    const BATCHES: usize = 12;
    const FRAMES: usize = 40;
    /// Per-frame regression budget for the synthetic 1000-item grid, in milliseconds. The
    /// bench measured about 27 ms/frame in a debug build on the development machine
    /// (2026-12-16); 150 ms leaves roughly 5x headroom for a loaded CI machine while still
    /// catching order-of-magnitude regressions (for example per-item palette recomputation
    /// or losing virtualization). It is not a frame-time claim for any real workload.
    const FRAME_BUDGET_MS: f64 = 150.0;
    let (nav, render) = bench(COUNT, BATCHES, FRAMES);
    let nav_ms = nav.as_secs_f64() * 1000.0;
    let render_ms = render.as_secs_f64() * 1000.0;
    const NAV_FRAMES: usize = BATCHES * (FRAMES / 2);
    let nav_per_frame = nav_ms / NAV_FRAMES as f64;
    let render_per_frame = render_ms / NAV_FRAMES as f64;
    // Keep the test meaningful: the benchmark must actually drive navigation and render frames.
    assert!(nav_ms > 0.0, "navigation timing must be measurable");
    assert!(
        nav_per_frame <= FRAME_BUDGET_MS,
        "navigation frames regressed past the synthetic budget: {nav_per_frame:.3} ms/frame > {FRAME_BUDGET_MS} ms/frame"
    );
    assert!(
        render_per_frame <= FRAME_BUDGET_MS,
        "render frames regressed past the synthetic budget: {render_per_frame:.3} ms/frame > {FRAME_BUDGET_MS} ms/frame"
    );
    eprintln!(
        "PERF items={COUNT} batches={BATCHES} frames_per_batch={FRAMES} nav_total_ms={nav_ms:.3} render_total_ms={render_ms:.3} nav_per_frame_ms={nav_per_frame:.4} render_per_frame_ms={render_per_frame:.4} budget_ms_per_frame={FRAME_BUDGET_MS}"
    );
}
