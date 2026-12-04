//! Desktop shell: plugins, logging, window events and commands. Domain logic lives in
//! `rapidlocate-core`.

mod apply;
mod background;
mod commands;
mod connections;
mod exiftool;
mod http;
mod launch;
mod library;
mod logging;
mod navigation;
mod places;
mod positions;
mod protocols;
mod search;
mod secrets;
mod session;
mod settings;
mod sources;
mod state;
mod tiles;
mod tracks;

use std::path::PathBuf;
use std::sync::Arc;

use rapidlocate_core::journal::JournalStore;
use rapidlocate_core::preview::PreviewCache;
use rapidlocate_core::session::SessionStore;

use tauri::{DragDropEvent, Emitter, Manager, WindowEvent};

use crate::state::AppState;
use crate::tiles::TileProxy;

/// Event sent to the webview when a folder was dropped onto the window; the payload is the
/// folder path, which `open_folder` then accepts.
const FOLDER_DROPPED: &str = "folder-dropped";

pub fn run() {
    let result = tauri::Builder::default()
        // Must come first: a second start hands its arguments to the running window.
        .plugin(tauri_plugin_single_instance::init(|app, args, cwd| {
            launch::again(app, &args, &cwd);
        }))
        .plugin(navigation::guard())
        .plugin(tauri_plugin_window_state::Builder::default().build())
        .plugin(tauri_plugin_dialog::init())
        .manage(AppState::default())
        .manage(exiftool::ExiftoolCache::default())
        .manage(launch::PendingLaunch::default())
        .setup(|app| {
            // Settings hold saved places and privacy zones, sessions and journals positions,
            // the caches previews and map views: none of it for other users of the computer.
            let paths = app.path();
            for dir in [
                paths.app_data_dir(),
                paths.app_config_dir(),
                paths.app_cache_dir(),
                paths.app_log_dir(),
            ]
            .into_iter()
            .flatten()
            {
                keep_private(&dir);
            }
            logging::init(app.path().app_log_dir().ok());
            app.manage(settings::SettingsFile::new(
                app.path().app_data_dir()?.join(settings::SETTINGS_FILE),
            ));
            let args: Vec<String> = std::env::args().skip(1).collect();
            if let Some(found) = std::env::current_dir()
                .ok()
                .and_then(|cwd| launch::parse(&args, &cwd))
            {
                launch::start(app.handle(), found);
            }
            secrets::init();
            let data = app.path().app_data_dir()?;
            app.manage(SessionStore::new(data.join("sessions")));
            app.manage(JournalStore::new(data.join("journals")));
            app.manage(places::PlaceData::new(data.join("geonames")));
            let loader = app.handle().clone();
            tauri::async_runtime::spawn_blocking(move || {
                loader.state::<places::PlaceData>().load()
            });
            let cache = app.path().app_cache_dir()?;
            app.manage(PreviewCache::new(cache.join("previews")));
            let handle = app.handle().clone();
            tauri::async_runtime::spawn_blocking(move || {
                let stats = handle.state::<PreviewCache>().prune();
                log::debug!("preview cache: {stats:?}");
            });
            app.manage(Arc::new(TileProxy::new(cache.join("tiles"))?));
            app.manage(search::PlaceSearch::new()?);
            Ok(())
        })
        // Image requests run off the main thread; previews may decode a large JPEG.
        .register_asynchronous_uri_scheme_protocol(protocols::PREVIEW, |ctx, request, responder| {
            let app = ctx.app_handle().clone();
            tauri::async_runtime::spawn_blocking(move || {
                responder.respond(protocols::preview(&app, &request))
            });
        })
        .register_asynchronous_uri_scheme_protocol(protocols::IMMICH, |ctx, request, responder| {
            let app = ctx.app_handle().clone();
            tauri::async_runtime::spawn(async move {
                responder.respond(library::preview(&app, &request).await)
            });
        })
        .register_asynchronous_uri_scheme_protocol(protocols::TILES, |ctx, request, responder| {
            let proxy = ctx.app_handle().state::<Arc<TileProxy>>().inner().clone();
            tauri::async_runtime::spawn(async move {
                responder.respond(protocols::tile(&proxy, &request).await)
            });
        })
        .on_window_event(|window, event| {
            if let WindowEvent::DragDrop(DragDropEvent::Drop { paths, .. }) = event {
                let folders = dropped_folders(paths);
                window.state::<AppState>().set_dropped(folders.clone());
                if let Some(folder) = folders.first() {
                    let _ = window.emit(FOLDER_DROPPED, folder);
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            commands::core_info,
            commands::get_settings,
            commands::save_settings,
            exiftool::exiftool_status,
            exiftool::choose_exiftool,
            launch::take_launch,
            commands::recent_folders,
            commands::forget_recent_folder,
            commands::pick_folder,
            commands::open_folder,
            tracks::pick_tracks,
            tracks::clear_tracks,
            tracks::set_track_processing,
            tracks::set_source_enabled,
            tracks::move_source,
            tracks::remove_source,
            positions::capture_times,
            tracks::pick_photo_folder,
            tracks::use_folder_photos,
            connections::list_services,
            connections::connect_service,
            connections::remove_service,
            connections::add_service_source,
            connections::service_devices,
            connections::set_service_devices,
            library::immich_albums,
            library::open_immich,
            places::place_data_status,
            places::download_place_data,
            places::delete_place_data,
            positions::suggest_shift,
            positions::placements,
            positions::positions,
            positions::set_position,
            positions::merge_positions,
            positions::clear_positions,
            positions::set_shift,
            positions::undo,
            positions::redo,
            apply::plan_apply,
            apply::apply,
            apply::cancel_apply,
            apply::undo_apply,
            positions::parse_location,
            search::search_places,
        ])
        .run(tauri::generate_context!());

    if let Err(err) = result {
        eprintln!("RapidLocate failed to start: {err}");
        std::process::exit(1);
    }
}

/// Dropped folders, or the folder of a dropped file.
fn dropped_folders(paths: &[PathBuf]) -> Vec<PathBuf> {
    let mut folders: Vec<PathBuf> = paths
        .iter()
        .filter_map(|p| {
            if p.is_dir() {
                Some(p.clone())
            } else {
                p.parent().map(PathBuf::from)
            }
        })
        .collect();
    folders.dedup();
    folders
}

/// Creates `dir` if needed and, on Unix, makes it accessible to its owner only (0700).
/// Windows and macOS keep these folders per user already.
fn keep_private(dir: &std::path::Path) {
    if let Err(err) = std::fs::create_dir_all(dir) {
        eprintln!("app folder unavailable: {err}");
        return;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Err(err) = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)) {
            eprintln!("app folder not made private: {err}");
        }
    }
}
