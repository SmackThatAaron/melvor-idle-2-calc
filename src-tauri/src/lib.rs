pub mod catalog_dto;
pub mod commands;
pub mod icon_protocol;
pub mod jobs;

use std::sync::Arc;

use tauri::Emitter;

use crate::commands::{AppPaths, AppState, SyncStatusDto};

pub const WORKER_STACK_SIZE: usize = 8 * 1024 * 1024;

/// Runs startup initialization inside `catch_unwind` so an unexpected panic during
/// Steam discovery, PCK extraction, or catalog decoding never terminates the startup
/// sync thread silently without emitting a terminal `sync:status` event.
pub fn run_startup_sync_contained<F>(state: &AppState, init_fn: F) -> SyncStatusDto
where
    F: FnOnce(&AppState) -> SyncStatusDto,
{
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| init_fn(state))) {
        Ok(_) => state.get_sync_status_core(),
        Err(payload) => {
            let reason = payload
                .downcast_ref::<&str>()
                .copied()
                .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
                .unwrap_or("unexpected panic");
            state.record_startup_sync_panic(reason)
        }
    }
}

pub fn run() {
    // Reserve one logical core for WebView/UI/compositor responsiveness on 4+ core machines.
    let cores = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1);
    let fg_threads = if cores >= 4 { cores - 1 } else { cores };
    let _ = rayon::ThreadPoolBuilder::new()
        .num_threads(fg_threads)
        .stack_size(WORKER_STACK_SIZE)
        .thread_name(|i| format!("mi2-rayon-fg-{i}"))
        .build_global();

    let paths = AppPaths::platform_default().expect("failed to resolve platform app directories");
    let icon_protocol = Arc::new(icon_protocol::AsyncIconProtocol::new(paths.icons_dir()));
    let app_state = Arc::new(AppState::new(paths));
    let startup_state = Arc::clone(&app_state);

    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_process::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .manage(app_state)
        .register_asynchronous_uri_scheme_protocol(
            icon_protocol::ICON_SCHEME,
            move |_ctx, request, responder| {
                icon_protocol.handle(request, responder);
            },
        )
        .setup(move |app| {
            let handle = app.handle().clone();
            let state = Arc::clone(&startup_state);
            let _ = std::thread::Builder::new()
                .name("mi2-startup-sync".to_string())
                .stack_size(WORKER_STACK_SIZE)
                .spawn(move || {
                    let _ = run_startup_sync_contained(&state, |s| s.initialize_on_startup());
                    let _ = state.emit_latest_sync_status(|latest| {
                        let _ = handle.emit(jobs::EVENT_SYNC_STATUS, latest);
                    });
                });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::detect_steam_install,
            commands::get_sync_status,
            commands::sync_steam_data,
            commands::get_catalog_index,
            commands::list_profiles,
            commands::load_profile,
            commands::save_profile,
            commands::clone_profile,
            commands::delete_profile,
            commands::discover_local_saves,
            commands::import_local_save,
            commands::start_chain_sim,
            commands::preview_alternatives,
            commands::start_skill_rankings,
            commands::evaluate_upgrade_roi,
            commands::prewarm_skill_rankings,
            commands::prewarm_upgrade_roi,
            commands::prewarm_mastery_rush,
            commands::plan_mastery_rush,
            commands::plan_route,
            commands::plan_quest_progression,
            commands::prewarm_quest_progression,
            commands::list_farming_seeds,
            commands::plan_seed_finder,
            commands::get_thieving_advisories,
            commands::run_auto_equip,
            commands::run_combat_lab,
            commands::optimize_afk_schedule,
            commands::cancel_sim,
            commands::set_webview_zoom,
            commands::load_sim_cache_bucket,
            commands::save_sim_cache_bucket,
            commands::delete_sim_cache_bucket,
            commands::clear_native_sim_cache,
            commands::clear_native_sim_cache_for_profile,
        ])
        .run(tauri::generate_context!())
        .expect("error while running Melvor Idle 2 Calculator");
}
