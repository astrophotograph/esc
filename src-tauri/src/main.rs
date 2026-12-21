// Prevents additional console window on Windows in release
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod catalog;
mod commands;
mod core;
mod database;
mod events;
// `guard::check` is used only by the library's tests
#[allow(dead_code)]
mod guard;
mod imaging;
mod planning;
mod settings;
mod state;
mod streaming;
mod stretch;
mod telescope;
mod view;
mod web;

use tauri::Manager;
use tracing_subscriber::{fmt, prelude::*, EnvFilter};

fn main() {
    // Initialize logging
    tracing_subscriber::registry()
        .with(fmt::layer())
        .with(EnvFilter::from_default_env().add_directive(tracing::Level::INFO.into()))
        .init();

    tracing::info!("Starting EESC telescope control application");

    // Initialize app state
    let app_state = state::AppState::new();

    tauri::Builder::default()
        .plugin(tauri_plugin_shell::init())
        .manage(app_state)
        .invoke_handler(tauri::generate_handler![
            commands::greet,
            commands::get_ip_location,
            telescope::add_telescope,
            telescope::connect_telescope,
            telescope::disconnect_telescope,
            telescope::goto_target,
            telescope::park_telescope,
            telescope::get_telescopes,
            telescope::remove_telescope,
            telescope::discover_telescopes,
            telescope::get_telescope_status,
            // New commands for Phase 1
            telescope::telescope_move,
            telescope::telescope_stop_move,
            telescope::telescope_focus,
            telescope::telescope_focus_increment,
            telescope::telescope_auto_focus,
            telescope::telescope_startup,
            telescope::imaging_start,
            telescope::imaging_stop,
            telescope::telescope_set_gain,
            telescope::telescope_set_exposure,
            telescope::telescope_stop_goto,
            telescope::telescope_get_focuser_position,
            telescope::telescope_start_recording,
            telescope::telescope_stop_recording,
            telescope::telescope_plate_solve,
            telescope::telescope_solve,
            telescope::telescope_sync,
            telescope::telescope_reboot,
            telescope::telescope_start_stack,
            telescope::telescope_stop_stack,
            telescope::telescope_get_stacking_status,
            telescope::telescope_save_image,
            telescope::get_scope_settings,
            telescope::set_scope_settings,
            telescope::set_scope_location,
            telescope::telescope_set_mount_mode,
            telescope::telescope_move_to_horizon,
            telescope::schedule_set_view_plan,
            telescope::telescope_set_view_mode,
            // Catalog commands
            catalog::catalog_search,
            catalog::catalog_quick_search,
            catalog::catalog_get_object_types,
            catalog::catalog_get_solar_system,
            // Planning commands
            planning::planning_get_visibility,
            planning::planning_get_tonight_targets,
            planning::planning_get_visibility_curve,
            planning::planning_create_session,
            planning::planning_get_sessions,
            planning::planning_end_session,
            planning::planning_delete_session,
            planning::planning_save_file,
            // Settings commands
            settings::config_get,
            settings::config_set,
            // Imaging commands
            imaging::imaging_process_fits,
            imaging::imaging_enhance,
            imaging::imaging_reprocess_fits,
            imaging::imaging_get_stretch_modes,
            imaging::imaging_get_enhancement_methods,
            imaging::imaging_get_processed,
            imaging::imaging_cleanup,
            imaging::imaging_plate_solve,
            imaging::imaging_save_to_db,
            imaging::imaging_get_from_db,
            imaging::imaging_delete_from_db,
        ])
        .setup(|app| {
            // Initialize database
            let app_dir = app
                .path()
                .app_data_dir()
                .expect("Failed to get app data directory");
            std::fs::create_dir_all(&app_dir).expect("Failed to create app data directory");

            let db_path = app_dir.join("eesc.db");
            tracing::info!("Database path: {:?}", db_path);

            let db = database::Database::new(db_path.clone())
                .expect("Failed to initialize database");

            // Resolve interop PEM from env var or DB, warn if missing
            let app_state = app.state::<state::AppState>();
            // Views are stored through a connection of their own
            // and so are the marks of remote telescopes
            match database::Database::new(db_path.clone()) {
                Ok(remote_db) => app_state.remote.persist_to(remote_db),
                Err(e) => tracing::warn!("Remote marks will not be kept across restarts: {e}"),
            }
            match database::Database::new(db_path) {
                Ok(view_db) => app_state.views.persist_to(view_db),
                Err(e) => tracing::warn!("Views will not be kept across restarts: {e}"),
            }
            let pem = settings::resolve_interop_pem(&db);
            if pem.is_none() {
                tracing::warn!(
                    "Seestar interop PEM key not configured. \
                     Telescope commands will fail on firmware 7.18+. \
                     Set SEESTAR_INTEROP_PEM or configure the path in Settings."
                );
            }
            *app_state.interop_pem.write() = pem;

            // Load existing telescopes from database into state
            match db.get_telescopes() {
                Ok(telescopes) => {
                    let mut state_telescopes = app_state.telescopes.write();
                    for t in telescopes {
                        let protocol = t.protocol.clone().unwrap_or_else(|| "seestar".to_string());
                        state_telescopes.insert(
                            t.id.clone(),
                            state::TelescopeConnection {
                                id: t.id.clone(),
                                host: t.host.clone(),
                                port: t.port,
                                protocol: protocol.clone(),
                                name: t.name.unwrap_or_else(|| format!("{}:{}", t.host, t.port)),
                                status: state::ConnectionStatus::Disconnected,
                                client: None,
                            },
                        );
                        tracing::info!("Loaded telescope from database: {} ({}) ({}:{})", t.id, protocol, t.host, t.port);
                    }
                    tracing::info!("Loaded {} telescopes from database", state_telescopes.len());
                }
                Err(e) => {
                    tracing::warn!("Failed to load telescopes from database: {}", e);
                }
            }

            app.manage(db);

            // Start streaming server on port 9847 using Tauri's async runtime
            let state_clone = std::sync::Arc::new(app_state.inner().clone());
            tauri::async_runtime::spawn(async move {
                if let Err(e) = streaming::start_streaming_server(state_clone, 9847).await {
                    tracing::error!("Streaming server error: {}", e);
                }
            });
            tracing::info!("Streaming server starting on port 9847");

            // Dev tools can be opened manually with Ctrl+Shift+I if needed
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}

#[cfg(test)]
mod registration_tests {
    /// The `telescope::` commands in this file's `generate_handler!`, read
    /// from the source, are the ones in `TELESCOPE_COMMANDS`: so the parity
    /// test over that list is a test of what the app registers.
    #[test]
    fn the_registered_telescope_commands_are_the_listed_ones() {
        let source = include_str!("main.rs");
        let start = source.find("generate_handler![").expect("generate_handler!");
        let end = start + source[start..].find("])").expect("end of the list");
        let registered: Vec<&str> = source[start..end]
            .lines()
            .filter_map(|line| line.trim().strip_prefix("telescope::"))
            .map(|name| name.trim_end_matches(','))
            .collect();
        assert!(registered.len() > 30, "{registered:?}");
        assert_eq!(registered, crate::telescope::TELESCOPE_COMMANDS);
    }

    /// Every `module::command` in `generate_handler!`, by command name.
    fn registered() -> Vec<&'static str> {
        let source = include_str!("main.rs");
        let start = source.find("generate_handler![").expect("generate_handler!");
        let end = start + source[start..].find("])").expect("end of the list");
        source[start..end]
            .lines()
            .map(|line| line.trim().trim_end_matches(','))
            .filter(|line| !line.starts_with("//"))
            .filter_map(|line| line.rsplit_once("::").map(|(_, name)| name))
            .collect()
    }

    /// The command names in `invoke('name', ...)` and `invokePointing(...)`
    /// calls in a TypeScript source, generic arguments allowed between the
    /// function and its parenthesis. A call whose command is not a string
    /// literal (the wrappers in `api.ts`) names nothing.
    fn invoked_in(source: &str) -> Vec<String> {
        let mut names = Vec::new();
        for function in ["invoke", "invokePointing"] {
            for (at, _) in source.match_indices(function) {
                let before = source[..at].chars().next_back();
                if before.is_some_and(|c| c.is_alphanumeric() || c == '_' || c == '.') {
                    continue;
                }
                let mut rest = &source[at + function.len()..];
                if rest.starts_with('<') {
                    let mut depth = 0;
                    let Some(close) = rest.char_indices().find_map(|(i, c)| {
                        match c {
                            '<' => depth += 1,
                            '>' => depth -= 1,
                            _ => {}
                        }
                        (depth == 0).then_some(i)
                    }) else {
                        continue;
                    };
                    rest = &rest[close + 1..];
                }
                let Some(rest) = rest.strip_prefix('(') else {
                    continue;
                };
                let rest = rest.trim_start();
                let Some(quote) = rest.chars().next().filter(|c| matches!(c, '\'' | '"' | '`')) else {
                    continue;
                };
                if let Some(end) = rest[1..].find(quote) {
                    names.push(rest[1..1 + end].to_string());
                }
            }
        }
        names
    }

    /// Every command the frontend invokes by name, outside its tests.
    fn invoked_by_the_frontend() -> std::collections::BTreeSet<String> {
        fn walk(dir: &std::path::Path, out: &mut std::collections::BTreeSet<String>) {
            for entry in std::fs::read_dir(dir).expect("read frontend sources") {
                let path = entry.unwrap().path();
                let name = path.file_name().unwrap().to_string_lossy().into_owned();
                if path.is_dir() {
                    if name != "__tests__" && name != "test" {
                        walk(&path, out);
                    }
                } else if (name.ends_with(".ts") || name.ends_with(".tsx"))
                    && !name.contains(".test.")
                {
                    out.extend(invoked_in(&std::fs::read_to_string(&path).unwrap()));
                }
            }
        }
        let mut names = Default::default();
        walk(
            &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../src"),
            &mut names,
        );
        names
    }

    #[test]
    fn invoke_calls_are_found_however_they_are_written() {
        let source = r#"
            await invoke('goto_target', { ra })
            const r = await invoke<string>("catalog_search", args)
            invoke<Record<string, Array<number>>>(
              'config_get',
            )
            await invokePointing<Result>('schedule_set_view_plan', plan)
            return tauriInvoke<T>(command, args)
            export async function invoke<T>(command: string): Promise<T> {}
            api.invoke('not_ours')
        "#;
        assert_eq!(
            invoked_in(source),
            ["goto_target", "catalog_search", "config_get", "schedule_set_view_plan"]
        );
    }

    /// The bug this guards against: the header's view-mode toggle and the
    /// planner's visibility chart called commands that existed nowhere.
    #[test]
    fn every_command_the_frontend_invokes_is_registered_on_the_desktop() {
        let invoked = invoked_by_the_frontend();
        assert!(invoked.len() > 40, "found only {invoked:?}");
        let registered = registered();
        let missing: Vec<&String> = invoked
            .iter()
            .filter(|name| !registered.contains(&name.as_str()))
            .collect();
        assert!(
            missing.is_empty(),
            "the frontend invokes commands that are not in generate_handler!: {missing:?}"
        );
    }

    /// Commands the frontend invokes that the web server does not answer
    /// yet. They work on the desktop only: sessions, settings and FITS
    /// processing use the app's database and local files. (Forge: "Extend
    /// web API to cover imaging and session and settings commands".)
    const NOT_ON_THE_WEB: &[&str] = &[
        "add_telescope",
        "config_get",
        "config_set",
        "imaging_cleanup",
        "imaging_enhance",
        "imaging_get_enhancement_methods",
        "imaging_get_stretch_modes",
        "imaging_process_fits",
        "planning_create_session",
        "planning_delete_session",
        "planning_end_session",
        "planning_get_sessions",
        "planning_save_file",
        "remove_telescope",
    ];

    #[test]
    fn every_command_the_frontend_invokes_is_answered_on_the_web_or_listed() {
        let unanswered: Vec<String> = invoked_by_the_frontend()
            .into_iter()
            .filter(|name| {
                !crate::core::command_names().contains(&name.as_str())
                    && !crate::web::OTHER_COMMANDS.contains(&name.as_str())
            })
            .collect();
        assert_eq!(
            unanswered, NOT_ON_THE_WEB,
            "the commands the web server does not answer changed: \
             add the command to the web server, or list it here"
        );
    }
}
