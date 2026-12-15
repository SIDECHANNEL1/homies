//! Thin Tauri v2 IPC command handlers and `CoreEvent` broadcast forwarder.

use std::path::PathBuf;
use std::sync::Arc;

use homies_core::{
    AppStateSnapshot, CoreCommand, CoreEvent, IdentityFileKind, IdentityFileReadResult,
    IdentityFileWriteResult,
};
use tauri::{
    AppHandle, Emitter, Manager, Runtime, State, WebviewUrl, WebviewWindow, WebviewWindowBuilder,
};
use tokio::sync::broadcast::error::RecvError;
use tracing::{debug, info, warn};

use crate::config::ShellConfig;
use crate::macos_glass::{
    platform_capabilities, read_glass_environment, set_window_appearance, sync_glass_islands,
    GlassEnvironment, GlassIslandRect, PlatformCapabilities,
};
use crate::runtime::EngineRuntime;
use crate::vibrancy::apply_window_vibrancy;

/// Tauri event channel name matching `apps/desktop/ui/src/ipc/bridge.ts`.
pub const CORE_EVENT_CHANNEL: &str = "homies://event";

/// Builds a deterministic, Tauri-safe window label matching `capabilities/chat-window.json` (`chat-*`).
pub fn floating_window_label(conversation_id: &str) -> String {
    let sanitized: String = conversation_id
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
                ch
            } else {
                '-'
            }
        })
        .take(40)
        .collect();
    let hash = fnv1a_hex(conversation_id);
    if sanitized.is_empty() {
        format!("chat-{hash}")
    } else {
        format!("chat-{sanitized}-{hash}")
    }
}

fn fnv1a_hex(input: &str) -> String {
    let mut hash: u64 = 0xcbf29ce484222325;
    for byte in input.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("{:08x}", (hash >> 32) as u32)
}

fn encode_query_component(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for byte in raw.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// Managed Tauri application state bridging IPC commands to [`EngineRuntime`].
pub struct ShellState {
    runtime: Arc<EngineRuntime>,
    config: ShellConfig,
}

impl ShellState {
    pub fn new(runtime: Arc<EngineRuntime>, config: ShellConfig) -> Self {
        Self { runtime, config }
    }

    pub fn runtime(&self) -> Arc<EngineRuntime> {
        Arc::clone(&self.runtime)
    }

    pub fn config(&self) -> &ShellConfig {
        &self.config
    }
}

#[tauri::command]
pub async fn homies_snapshot(state: State<'_, ShellState>) -> Result<AppStateSnapshot, String> {
    Ok(state.runtime().snapshot().await)
}

#[tauri::command]
pub async fn homies_dispatch(
    state: State<'_, ShellState>,
    command: CoreCommand,
) -> Result<(), String> {
    state
        .runtime()
        .dispatch(command)
        .await
        .map(|_| ())
        .map_err(|err| err.to_string())
}

#[tauri::command]
pub async fn homies_resolve_session_create(
    state: State<'_, ShellState>,
    intent_id: String,
) -> Result<Option<String>, String> {
    state
        .runtime()
        .resolve_session_create(&intent_id)
        .await
        .map_err(|err| err.to_string())
}

#[tauri::command]
pub async fn homies_read_identity_file(
    state: State<'_, ShellState>,
    gateway_id: String,
    profile: String,
    file: IdentityFileKind,
) -> Result<IdentityFileReadResult, String> {
    state
        .runtime()
        .read_identity_file(&gateway_id, &profile, file)
        .await
        .map_err(|err| err.to_string())
}

#[tauri::command]
pub async fn homies_write_identity_file(
    state: State<'_, ShellState>,
    gateway_id: String,
    profile: String,
    file: IdentityFileKind,
    content: String,
) -> Result<IdentityFileWriteResult, String> {
    state
        .runtime()
        .write_identity_file(&gateway_id, &profile, file, &content)
        .await
        .map_err(|err| err.to_string())
}

/// Opens (or focuses) an independent Floating Chat Window for a specific conversation.
#[tauri::command]
pub fn homies_open_chat_window(
    app: AppHandle,
    conversation_id: String,
    title: String,
) -> Result<String, String> {
    let label = floating_window_label(&conversation_id);
    if let Some(existing) = app.get_webview_window(&label) {
        let _ = existing.unminimize();
        let _ = existing.show();
        existing.set_focus().map_err(|err| err.to_string())?;
        return Ok(label);
    }

    let trimmed = title.trim();
    let window_title = if trimmed.is_empty() {
        format!("Homies — {conversation_id}")
    } else {
        format!("{trimmed} — Homies")
    };
    let encoded_id = encode_query_component(&conversation_id);
    let url = WebviewUrl::App(PathBuf::from(format!(
        "index.html?window=chat&convId={encoded_id}"
    )));
    let builder = WebviewWindowBuilder::new(&app, &label, url)
        .title(window_title)
        .inner_size(560.0, 760.0)
        .min_inner_size(380.0, 480.0)
        .transparent(true)
        .decorations(true)
        .resizable(true);
    #[cfg(target_os = "macos")]
    let builder = builder
        .title_bar_style(tauri::TitleBarStyle::Overlay)
        .hidden_title(true)
        .traffic_light_position(tauri::LogicalPosition::new(19.0, 26.0));
    let window = builder.build().map_err(|err| err.to_string())?;

    apply_window_vibrancy(&window);
    info!(label = %label, conversation_id = %conversation_id, "opened detached floating chat window");
    Ok(label)
}

#[tauri::command]
pub fn homies_open_call_window(
    app: AppHandle,
    conversation_id: String,
    title: String,
) -> Result<String, String> {
    let sanitized: String = conversation_id
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
                ch
            } else {
                '-'
            }
        })
        .take(36)
        .collect();
    let label = format!("chat-call-{sanitized}-{}", fnv1a_hex(&conversation_id));
    if let Some(existing) = app.get_webview_window(&label) {
        let _ = existing.unminimize();
        let _ = existing.show();
        existing.set_focus().map_err(|err| err.to_string())?;
        return Ok(label);
    }

    let trimmed = title.trim();
    let window_title = if trimmed.is_empty() {
        "Call — Homies".to_string()
    } else {
        format!("{trimmed} — Call")
    };
    let encoded_id = encode_query_component(&conversation_id);
    let url = WebviewUrl::App(PathBuf::from(format!(
        "index.html?window=call&convId={encoded_id}"
    )));
    let builder = WebviewWindowBuilder::new(&app, &label, url)
        .title(window_title)
        .inner_size(430.0, 690.0)
        .min_inner_size(360.0, 540.0)
        .transparent(true)
        .decorations(true)
        .resizable(true);
    #[cfg(target_os = "macos")]
    let builder = builder
        .title_bar_style(tauri::TitleBarStyle::Overlay)
        .hidden_title(true)
        .traffic_light_position(tauri::LogicalPosition::new(19.0, 22.0));
    let window = builder.build().map_err(|err| err.to_string())?;
    apply_window_vibrancy(&window);
    info!(label = %label, conversation_id = %conversation_id, "opened detached call window");
    Ok(label)
}

#[tauri::command]
pub fn homies_set_window_always_on_top(
    window: WebviewWindow,
    always_on_top: bool,
) -> Result<(), String> {
    window
        .set_always_on_top(always_on_top)
        .map_err(|err| err.to_string())
}

#[tauri::command]
pub fn homies_focus_main_window(app: AppHandle) -> Result<(), String> {
    if let Some(main) = app.get_webview_window("main") {
        let _ = main.unminimize();
        let _ = main.show();
        main.set_focus().map_err(|err| err.to_string())?;
    }
    Ok(())
}

#[tauri::command]
pub fn homies_platform_capabilities() -> PlatformCapabilities {
    platform_capabilities()
}

#[tauri::command]
pub fn homies_glass_environment() -> GlassEnvironment {
    read_glass_environment()
}

#[tauri::command]
pub fn homies_set_appearance(window: WebviewWindow, theme: String) -> Result<(), String> {
    set_window_appearance(&window, &theme)
}

#[tauri::command]
pub fn homies_sync_glass_islands(
    window: WebviewWindow,
    islands: Vec<GlassIslandRect>,
    theme: String,
    native_mode: bool,
) -> Result<(), String> {
    sync_glass_islands(&window, islands, theme, native_mode)
}

/// Spawns a background task forwarding every [`CoreEvent`] to the Tauri `"homies://event"` channel.
pub fn spawn_event_forwarder<R: Runtime>(
    app_handle: AppHandle<R>,
    runtime: Arc<EngineRuntime>,
) -> tauri::async_runtime::JoinHandle<()> {
    let mut rx = runtime.subscribe();
    let mode = runtime.mode_label().to_string();

    tauri::async_runtime::spawn(async move {
        let startup_event = CoreEvent::ToastNotice {
            level: "info".to_string(),
            message: format!("Homies Conduit runtime ready ({mode})"),
        };
        if let Err(err) = app_handle.emit(CORE_EVENT_CHANNEL, &startup_event) {
            warn!(error = %err, "failed to emit shell bootstrap status event");
        }

        loop {
            match rx.recv().await {
                Ok(event) => {
                    if let Err(err) = app_handle.emit(CORE_EVENT_CHANNEL, &event) {
                        warn!(error = %err, "failed to forward CoreEvent over Tauri IPC");
                    }
                }
                Err(RecvError::Lagged(skipped)) => {
                    warn!(
                        skipped,
                        "Tauri IPC event forwarder lagged behind CoreEvent stream"
                    );
                }
                Err(RecvError::Closed) => {
                    debug!("CoreEvent broadcast closed; stopping Tauri IPC event forwarder");
                    break;
                }
            }
        }
    })
}
