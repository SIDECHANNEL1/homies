//! Spike: host a Loom document (Telegram's Swift/Core Animation UI engine) as a
//! native `NSView` child of the Tauri window, next to the React webview.
//!
//! The Swift side is built from the Loom checkout into `libloompanel.dylib` and
//! exports a small C ABI. This module dlopens that library, resolves the symbols
//! once, and marshals calls onto the AppKit main thread.

use std::ffi::{c_char, c_void, CString};
use std::sync::{Mutex, OnceLock};

use libloading::Library;
use tauri::WebviewWindow;

type OpenFn = unsafe extern "C" fn(*mut c_void, *const c_char, f64, f64) -> *mut c_void;
type FrameFn = unsafe extern "C" fn(*mut c_void, f64, f64, f64, f64);
type VisibleFn = unsafe extern "C" fn(*mut c_void, i32);
type CloseFn = unsafe extern "C" fn(*mut c_void);

struct Api {
    open: OpenFn,
    frame: FrameFn,
    visible: VisibleFn,
    close: CloseFn,
}

static API: OnceLock<Option<Api>> = OnceLock::new();
static PANEL: Mutex<Option<usize>> = Mutex::new(None);

fn api() -> Option<&'static Api> {
    API.get_or_init(|| unsafe {
        let path = std::env::var("LOOM_PANEL_DYLIB").ok()?;
        let library = Library::new(path).ok()?;
        let open = *library.get::<OpenFn>(b"loom_panel_open\0").ok()?;
        let frame = *library.get::<FrameFn>(b"loom_panel_set_frame\0").ok()?;
        let visible = *library.get::<VisibleFn>(b"loom_panel_set_visible\0").ok()?;
        let close = *library.get::<CloseFn>(b"loom_panel_close\0").ok()?;
        std::mem::forget(library);
        Some(Api {
            open,
            frame,
            visible,
            close,
        })
    })
    .as_ref()
}

fn run_on_main<R: Send + 'static>(
    window: &WebviewWindow,
    work: impl FnOnce() -> R + Send + 'static,
) -> Result<R, String> {
    let (tx, rx) = std::sync::mpsc::channel();
    window
        .run_on_main_thread(move || {
            let _ = tx.send(work());
        })
        .map_err(|err| err.to_string())?;
    rx.recv().map_err(|err| err.to_string())
}

#[cfg(target_os = "macos")]
fn content_view(window_ptr: usize) -> Result<*mut c_void, String> {
    use objc2::msg_send;
    use objc2::runtime::AnyObject;

    if window_ptr == 0 {
        return Err("no native window handle".into());
    }
    let ns_window = window_ptr as *mut AnyObject;
    let view: *mut AnyObject = unsafe { msg_send![ns_window, contentView] };
    if view.is_null() {
        return Err("window has no content view".into());
    }
    Ok(view as *mut c_void)
}

#[cfg(not(target_os = "macos"))]
fn content_view(_window_ptr: usize) -> Result<*mut c_void, String> {
    Err("Loom panels are macOS only".into())
}

fn document_path() -> Result<String, String> {
    std::env::var("LOOM_PANEL_DOC")
        .map_err(|_| "LOOM_PANEL_DOC is not set; point it at a .loom file".to_string())
}

#[tauri::command]
pub fn loom_panel_open(
    window: WebviewWindow,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
) -> Result<(), String> {
    let native = window.ns_window().map_err(|err| err.to_string())? as usize;
    let path = document_path()?;
    let content_height = window
        .inner_size()
        .map_err(|err| err.to_string())?
        .height as f64
        / window.scale_factor().map_err(|err| err.to_string())?;
    let appkit_y = content_height - y - height;
    let path = CString::new(path).map_err(|err| err.to_string())?;

    run_on_main(&window, move || -> Result<(), String> {
        let api = api().ok_or("libloompanel.dylib not loaded (LOOM_PANEL_DYLIB)")?;
        let parent = content_view(native)?;
        let handle = unsafe { (api.open)(parent, path.as_ptr(), width, height) };
        if handle.is_null() {
            return Err("Loom failed to open the document (see stderr)".into());
        }
        unsafe { (api.frame)(handle, x, appkit_y, width, height) };
        *PANEL.lock().map_err(|err| err.to_string())? = Some(handle as usize);
        Ok(())
    })?
}

#[tauri::command]
pub fn loom_panel_set_frame(
    window: WebviewWindow,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
) -> Result<(), String> {
    let content_height = window
        .inner_size()
        .map_err(|err| err.to_string())?
        .height as f64
        / window.scale_factor().map_err(|err| err.to_string())?;
    let appkit_y = content_height - y - height;
    let handle = PANEL.lock().map_err(|err| err.to_string())?.ok_or("no Loom panel")?;
    run_on_main(&window, move || -> Result<(), String> {
        let api = api().ok_or("libloompanel.dylib not loaded")?;
        unsafe { (api.frame)(handle as *mut c_void, x, appkit_y, width, height) };
        Ok(())
    })?
}

#[tauri::command]
pub fn loom_panel_set_visible(window: WebviewWindow, visible: bool) -> Result<(), String> {
    let handle = PANEL.lock().map_err(|err| err.to_string())?.ok_or("no Loom panel")?;
    run_on_main(&window, move || -> Result<(), String> {
        let api = api().ok_or("libloompanel.dylib not loaded")?;
        unsafe { (api.visible)(handle as *mut c_void, i32::from(visible)) };
        Ok(())
    })?
}

#[tauri::command]
pub fn loom_panel_close(window: WebviewWindow) -> Result<(), String> {
    let handle = PANEL.lock().map_err(|err| err.to_string())?.take();
    let Some(handle) = handle else { return Ok(()) };
    run_on_main(&window, move || -> Result<(), String> {
        let api = api().ok_or("libloompanel.dylib not loaded")?;
        unsafe { (api.close)(handle as *mut c_void) };
        Ok(())
    })?
}
