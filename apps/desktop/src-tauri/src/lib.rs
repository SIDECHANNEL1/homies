//! Hardened Tauri v2 desktop shell bridging Homies' UI to `homies-core`.

pub mod config;
pub mod ipc;
pub mod loom_panel;
pub mod macos_glass;
#[cfg(target_os = "macos")]
pub mod macos_glass_env;
pub mod macos_glass_policy;
pub mod runtime;
pub mod vibrancy;

use std::sync::Arc;

use tauri::{Manager, RunEvent};
use tracing::{error, info, warn};

use crate::config::ShellConfig;
use crate::ipc::{
    homies_dispatch, homies_focus_main_window, homies_glass_environment, homies_open_call_window,
    homies_open_chat_window, homies_platform_capabilities, homies_read_identity_file,
    homies_set_appearance, homies_set_window_always_on_top, homies_snapshot,
    homies_sync_glass_islands, homies_write_identity_file, spawn_event_forwarder, ShellState,
};
use crate::runtime::EngineRuntime;
use crate::vibrancy::apply_window_vibrancy;

/// Builds and launches the hardened Homies Tauri v2 desktop application.
pub fn run() {
    let app = match tauri::Builder::default()
        .invoke_handler(tauri::generate_handler![
            homies_snapshot,
            homies_dispatch,
            homies_read_identity_file,
            homies_write_identity_file,
            homies_open_chat_window,
            homies_open_call_window,
            homies_set_window_always_on_top,
            homies_focus_main_window,
            homies_platform_capabilities,
            homies_glass_environment,
            homies_set_appearance,
            homies_sync_glass_islands,
            loom_panel::loom_panel_open,
            loom_panel::loom_panel_set_frame,
            loom_panel::loom_panel_set_visible,
            loom_panel::loom_panel_close
        ])
        .setup(move |app| {
            let config = match app.path().app_local_data_dir() {
                Ok(dir) => ShellConfig::load_for_data_dir(dir),
                Err(err) => {
                    warn!(
                        error = %err,
                        "Tauri app_local_data_dir unavailable; falling back to ProjectDirs"
                    );
                    ShellConfig::load_default()?
                }
            };

            let runtime = tauri::async_runtime::block_on(async {
                let rt = Arc::new(EngineRuntime::bootstrap(&config)?);
                rt.start_live_services(&config).await;
                Ok::<Arc<EngineRuntime>, crate::runtime::RuntimeError>(rt)
            })?;

            let setup_runtime = Arc::clone(&runtime);
            app.manage(ShellState::new(runtime, config));

            if let Some(main_window) = app.get_webview_window("main") {
                apply_window_vibrancy(&main_window);
            } else {
                warn!("main webview window not found during shell setup");
            }
            let _forwarder =
                spawn_event_forwarder(app.handle().clone(), Arc::clone(&setup_runtime));
            info!(
                mode = setup_runtime.mode_label(),
                "Homies desktop shell initialized"
            );
            Ok(())
        })
        .build(tauri::generate_context!())
    {
        Ok(app) => app,
        Err(err) => {
            error!(error = %err, "failed to build Homies Tauri application");
            return;
        }
    };

    app.run(move |app_handle, event| {
        if matches!(event, RunEvent::ExitRequested { .. } | RunEvent::Exit) {
            if let Some(state) = app_handle.try_state::<ShellState>() {
                let rt = state.runtime();
                tauri::async_runtime::block_on(async move {
                    if let Err(err) = rt.lock_on_exit().await {
                        warn!(error = %err, "failed to lock Homies engine during exit");
                    }
                });
            }
        }
    });
}
