//! Offline draw-list export for the editable Jetfin film. No window, server or profile.
use crate::{
    app::{AppView, ConnectionStatus, KattriApp, Page},
    catalog::MediaItem,
    theme,
    ui::home,
    worker::{HomeCatalogKind, HomeRowKind, ServerIdentity},
};
use egui::{ColorImage, Context, TextureHandle, TextureOptions};
use jellyfin_api::BaseItemDto;
use serde_json::json;
use std::path::Path;

fn texture(ctx: &Context, name: &str, img: &image::RgbaImage) -> TextureHandle {
    ctx.load_texture(
        name,
        ColorImage::from_rgba_unmultiplied([img.width() as usize, img.height() as usize], img),
        TextureOptions::LINEAR,
    )
}

fn fixture(ctx: &Context, dir: &Path, shot: &str) -> KattriApp {
    let mut app = KattriApp::new_for_test(ctx.clone());
    theme::install_fonts(ctx);
    let general = &mut app.settings.settings_mut().general;
    general.theme_preset = match shot {
        "warm" => kattri_settings::ThemePreset::WarmDark,
        "light" => kattri_settings::ThemePreset::Light,
        _ => kattri_settings::ThemePreset::JellyfinDark,
    };
    theme::apply_with_general_settings(ctx, general);
    app.server_url = "https://cinema.example.org".into();
    if shot == "connect" {
        return app;
    }
    app.apply_connection_status(ConnectionStatus::Connected);
    app.server = Some(ServerIdentity {
        name: "Aurora".into(),
        version: None,
        id: Some("cinema".into()),
    });
    app.navigation.view = AppView::Library;
    app.navigation.page = match shot {
        "movies" | "detail" | "search" => Page::Movies,
        "series" => Page::Series,
        "music" => Page::Music,
        "live" => Page::LiveTv,
        "sync" => Page::SyncPlay,
        "downloads" => Page::Downloads,
        "devices" => Page::Devices,
        "requests" => Page::Requests,
        "home" | "light" | "warm" | "pick" | "roll" | "kids" => {
            app.navigation.view = AppView::Home;
            Page::Home
        }
        name => {
            let open = super::SettingsSection::ALL
                .into_iter()
                .find(|s| format!("{s:?}").eq_ignore_ascii_case(name))
                .unwrap();
            super::save_state(
                ctx,
                super::SettingsPageState {
                    open: Some(open),
                    ..Default::default()
                },
            );
            Page::Settings
        }
    };
    let art = image::open(dir.join("posters.png")).unwrap().into_rgba8();
    let wide = texture(
        ctx,
        "mountains",
        &image::open(dir.join("wide.png")).unwrap().into_rgba8(),
    );
    let names = [
        "Afterlight",
        "Sundial",
        "Pelagic",
        "Cinder",
        "Wild Fig",
        "Night Shift",
        "Low Orbit",
        "Mistral",
        "Relay",
        "Foxfire",
        "Sonata",
        "Far North",
    ];
    let kind = match shot {
        "music" => "MusicAlbum",
        "series" => "Series",
        _ => "Movie",
    };
    if shot == "requests" {
        use crate::ui::media_requests::{MediaRequestsState, ServiceConfig};
        app.requests = MediaRequestsState::with_services(ServiceConfig::new(true, true, true));
        let backdrop = image::open(dir.join("wide.png")).unwrap().into_rgba8();
        app.requests.store_artwork(
            ctx,
            "seerr:hero:Movie:1".into(),
            backdrop.width() as usize,
            backdrop.height() as usize,
            backdrop.into_raw(),
        );
    }
    let mut dtos = Vec::new();
    let first = match shot {
        "series" => 7,
        "music" => 10,
        _ => 0,
    };
    for offset in 0..names.len() {
        let i = (first + offset) % names.len();
        let name = names[i];
        let w = art.width() / 4;
        let h = art.height() / 3;
        let tile = image::imageops::crop_imm(
            &art,
            (i as u32 % 4) * w + 2,
            (i as u32 / 4) * h + 2,
            w - 4,
            h - 4,
        )
        .to_image();
        let id = format!("film-{i}");
        let dto: BaseItemDto = serde_json::from_value(json!({
            "Id":id,"Name":name,"Type":kind,"ProductionYear":2026-i%6,"OfficialRating":"PG",
            "RunTimeTicks":(92+i as u64*4)*600000000u64,
            "Genres":[(["Adventure","Drama","Documentary","Mystery"][i%4])],
            "CommunityRating":8.6,"Artists":["Mira Vale"],"AlbumArtist":"Mira Vale",
            "Overview": if i==0 {"A radio operator follows a signal across the polar night. At the edge of the ice, a silent station begins to answer."} else {"An original selection from the Aurora collection."},
            "UserData":{"Played":false,"IsFavorite":i==0,"PlayedPercentage":12+i*6,"PlaybackPositionTicks":(12+i as u64*6)*600000000u64}
        })).unwrap();
        let mut item = MediaItem::poster_from_api(dto.clone());
        item.artwork_texture = Some(texture(ctx, name, &tile));
        if shot == "requests" {
            app.requests.store_artwork(
                ctx,
                format!("seerr:poster:Movie:{}", i + 1),
                tile.width() as usize,
                tile.height() as usize,
                tile.into_raw(),
            );
        }
        app.items.push(item);
        dtos.push(dto);
    }
    if shot == "requests" {
        // Prime the normal load key so subsequent frames retain the offline response.
        app.load_requests_tab();
        app.requests.set_discover(
            dtos.iter()
                .enumerate()
                .map(|(i, dto)| jellyfin_api::seerr::SeerrSearchResult {
                    id: i as i64 + 1,
                    title: Some(names[i].into()),
                    media_type: Some("movie".into()),
                    overview: dto.overview.clone(),
                    vote_average: Some(8.6),
                    release_date: Some(format!("{}-01-01", 2026 - i % 6)),
                    ..Default::default()
                })
                .collect(),
        );
    }
    app.total_record_count = Some(names.len() as u32);
    app.browse.catalog_loaded = true;
    app.browse.catalog_end_reached = true;
    app.home.begin_catalog_load(HomeCatalogKind::Libraries, 1);
    app.home.apply_libraries(
        1,
        [
            ("Movies", "movies"),
            ("Series", "tvshows"),
            ("Music", "music"),
            ("Books", "books"),
            ("Photos", "photos"),
            ("Live TV", "livetv"),
        ]
        .into_iter()
        .map(|(name, kind)| jellyfin_api::UserView {
            id: kind.into(),
            name: Some(name.into()),
            collection_type: Some(kind.into()),
        })
        .collect(),
    );
    for (kind, start) in [
        (HomeRowKind::ContinueWatching, 0),
        (HomeRowKind::LatestMovies, 4),
        (HomeRowKind::LatestShows, 8),
        (HomeRowKind::NextUp, 2),
    ] {
        app.home.begin_load(kind, 1);
        let cards = (start..start + 12)
            .map(|i| {
                let mut card = home::card_from_item(dtos[i % 12].clone());
                card.media.artwork_texture = app.items[i % 12].artwork_texture.clone();
                card
            })
            .collect();
        app.home.apply_items(kind, 1, cards);
    }
    for dto in &dtos {
        app.home_hero_backdrops.insert(dto.id.clone(), wide.clone());
    }
    if shot == "detail" {
        app.browse.details.selected_item_id = Some(dtos[0].id.clone());
        app.browse.details.selected_details = Some(dtos[0].clone());
        app.selected_artwork_texture = Some(wide);
    }
    if shot == "search" {
        app.search.active = true;
        app.search.query = "Afterlight".into();
        app.submitted_search = Some(app.search.query.clone());
        app.search.results = vec![dtos[0].clone()];
        app.search.media.0 = vec![app.items[0].clone()];
    }
    if shot == "kids" {
        app.settings.settings_mut().parental.max_rating = Some(4);
        app.kids_mode = true;
        assert!(app.kids_mode_is_active(ctx));
    }
    if shot == "music" {
        use jellyfin_api::session_reporting::QueueItem;
        for (i, name) in ["Polar Night", "Shortwave", "First Light"]
            .iter()
            .enumerate()
        {
            let id = format!("track-{i}");
            app.music_queue.add(QueueItem::new(id.clone())).unwrap();
            app.music_track_names
                .insert(id, format!("Mira Vale - {name}"));
        }
        app.music_queue.select(0).unwrap();
    }
    if matches!(shot, "pick" | "roll") {
        app.surprise_me.record_dtos(&dtos);
        app.surprise_me.open(1);
        app.surprise_me
            .pick_with_seed(None, if shot == "pick" { 3 } else { 0 });
    }
    app.current_user_id = Some("vale".into());
    if shot == "sync" {
        app.sync_play_ui.begin_list(1);
        app.sync_play_ui.list_loaded(
            1,
            ["Friday film club", "Sunday matinee"]
                .into_iter()
                .map(|name| jellyfin_api::SyncPlayGroup {
                    group_id: name.into(),
                    group_name: name.into(),
                    state: jellyfin_api::GroupState::Idle,
                    participants: vec!["Alex".into(), "Mira".into()],
                    last_updated_at: String::new(),
                })
                .collect(),
        );
    }
    if shot == "devices" {
        app.devices.begin_list(1);
        app.devices.list_loaded(
            1,
            ["Living room TV", "Studio"]
                .into_iter()
                .enumerate()
                .map(|(i, name)| jellyfin_api::RemoteSession {
                    id: name.into(),
                    device_name: Some(name.into()),
                    client: Some("Jetfin".into()),
                    supports_remote_control: Some(true),
                    now_playing: Some(jellyfin_api::RemoteNowPlaying {
                        id: Some(dtos[i].id.clone()),
                        name: Some(names[i].into()),
                        kind: Some("Movie".into()),
                        run_time_ticks: Some(55200000000),
                    }),
                    play_state: Some(jellyfin_api::RemotePlayState {
                        position_ticks: Some(16420000000),
                        is_paused: Some(i == 1),
                        can_seek: Some(true),
                        ..Default::default()
                    }),
                    ..Default::default()
                })
                .collect(),
        );
    }
    if shot == "downloads" {
        app.downloads.opened = true;
        for (i, dto) in dtos.iter().take(3).enumerate() {
            app.downloads.remember_title(&dto.id, names[i]);
            app.downloads
                .rows
                .push(crate::worker::downloads::DownloadRow {
                    item_id: dto.id.clone(),
                    server_id: "cinema".into(),
                    user_id: app.current_user_id.clone(),
                    job: kattri_client_core::downloads::DownloadJob::new(),
                    running: i == 0,
                    notice: None,
                    readiness: kattri_downloads::manager::OfflineReadiness::NotComplete,
                    failure: None,
                });
        }
    }
    if shot == "live" {
        app.live_tv_loaded = true;
        for (i, channel) in [
            "North",
            "Studio One",
            "Ocean",
            "Classics",
            "Orchard",
            "After Hours",
            "Orbit",
            "Coast",
        ]
        .iter()
        .enumerate()
        {
            let id = format!("station-{i}");
            app.live_tv_channel_logos
                .insert(id.clone(), app.items[i].artwork_texture.clone().unwrap());
            app.live_tv_channels.push(serde_json::from_value(json!({"Id":id,"Type":"TvChannel","Name":channel,"Number":(i+1).to_string(),"CurrentProgram":{"Name":names[i],"Id":format!("prog-{i}"),"Type":"Program"}})).unwrap());
        }
        app.live_tv_total_count = Some(8);
    }
    app
}

#[path = "film_draw.rs"]
mod film_draw;

#[test]
#[ignore = "explicit offline production of editable video layers"]
fn export_film_layers() {
    let dir =
        std::env::var_os("JETFIN_FILM").expect("set JETFIN_FILM to a disposable film workspace");
    let scenes=std::env::var("JETFIN_SCENES").unwrap_or_else(|_|"connect home movies series detail search music dice pick roll kids live sync devices downloads requests general audio playback subtitles video input warm light".to_owned());
    for shot in scenes.split_whitespace() {
        if shot == "dice" {
            for pose in 0..9 {
                let ctx = Context::default();
                film_draw::export(Path::new(&dir), &format!("dice-{pose}"), &ctx, |ui| {
                    let rect = egui::Rect::from_center_size(
                        egui::pos2(640., 360.),
                        egui::vec2(480., 270.),
                    );
                    home::paint_paper_dice(ui.painter(), rect, pose);
                });
            }
            continue;
        }
        let ctx = Context::default();
        let mut app = fixture(&ctx, Path::new(&dir), shot);
        film_draw::export(Path::new(&dir), shot, &ctx, |ui| {
            crate::ui::draw(ui, &mut app, 1280.)
        });
    }
}
