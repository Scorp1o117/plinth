//! Applies `crate::window_fit` to the real window: the work area of the monitor it starts on, the minimum that area allows,
//! and the size the person leaves for the next start (issue #27). The rules are in `window_fit` and unit-tested there; this
//! module is the part that talks to Tauri and the filesystem.

use super::state::App;
use crate::window_fit::{self, Area, Remembered};
use tauri::{LogicalSize, PhysicalSize, Runtime, Window, WebviewWindow};

/// The file next to `desktop-ui.json` that carries the size to come back at. It is not a setting the window can send, so it
/// stays out of the settings contract.
const FILE: &str = "desktop-window.json";

fn state_path(app: &App) -> Option<std::path::PathBuf> {
    app.ui_path.parent().map(|d| d.join(FILE))
}

/// The work area of the monitor the window is on, in logical pixels (physical work area divided by the monitor's scaling).
/// `None` only when the platform names no monitor; then the size in `tauri.conf.json` stays, and that one is conservative.
fn work_area<R: Runtime>(w: &WebviewWindow<R>) -> Option<Area> {
    let m = w.current_monitor().ok().flatten().or_else(|| w.primary_monitor().ok().flatten())?;
    let scale = m.scale_factor();
    if !(scale.is_finite() && scale > 0.0) {
        return None;
    }
    let area = m.work_area().size;
    Some(Area::new(area.width as f64 / scale, area.height as f64 / scale))
}

/// Sizes the window before it is shown: the minimum this work area allows, and either the size the person left, shrunk to
/// what fits here now, or 90% of the work area. Centred in it, or maximized if that is how it was left.
pub fn apply_at_start<R: Runtime>(w: &WebviewWindow<R>, app: &App) {
    let Some(work) = work_area(w) else { return };
    let g = window_fit::geometry(work);
    let remembered = state_path(app)
        .and_then(|p| std::fs::read_to_string(p).ok())
        .map(|t| window_fit::parse_state(&t))
        .unwrap_or_default();
    let size = window_fit::restored(remembered.size, &g);
    // The minimum first: the window built from `tauri.conf.json` has a larger one, and a size under the old minimum would be
    // raised to it again.
    let _ = w.set_min_size(Some(LogicalSize::new(g.min.width, g.min.height)));
    let _ = w.set_size(LogicalSize::new(size.width, size.height));
    if remembered.maximized {
        let _ = w.maximize();
    } else {
        // Tauri centres on the current monitor's work area, so no edge (and no title bar) lands under the taskbar.
        let _ = w.center();
    }
}

/// Writes the size the person leaves, for the next start (`window_fit::restored` shrinks it to the work area there). Called
/// when the window is closed or the app quits: a quit from the tray never fires `CloseRequested`.
pub fn remember<R: Runtime>(w: &Window<R>, app: &App) {
    save(app, w.inner_size().ok(), w.scale_factor().ok(), w.is_maximized().unwrap_or(false), w.is_minimized().unwrap_or(false));
}

/// The same, for the window whose own button and the tray's quit only call `quit` (see `real::quit`).
pub fn remember_webview<R: Runtime>(w: &WebviewWindow<R>, app: &App) {
    save(app, w.inner_size().ok(), w.scale_factor().ok(), w.is_maximized().unwrap_or(false), w.is_minimized().unwrap_or(false));
}

/// A maximized or minimized window keeps the size it had when it was neither, and only the flag changes: Windows reports the
/// whole work area as the size of a maximized window, and a hidden-to-tray window is not resized at all.
fn save(app: &App, inner: Option<PhysicalSize<u32>>, scale: Option<f64>, maximized: bool, minimized: bool) {
    let Some(path) = state_path(app) else { return };
    let old = std::fs::read_to_string(&path).map(|t| window_fit::parse_state(&t)).unwrap_or_default();
    let size = if maximized || minimized {
        old.size
    } else {
        match (inner, scale) {
            (Some(px), Some(scale)) if px.width > 0 && px.height > 0 && scale.is_finite() && scale > 0.0 => {
                Some(Area::new(px.width as f64 / scale, px.height as f64 / scale))
            }
            _ => old.size,
        }
    };
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let tmp = path.with_extension("json.tmp");
    if std::fs::write(&tmp, window_fit::state_json(Remembered { size, maximized })).is_ok() {
        let _ = std::fs::rename(&tmp, &path);
    }
}
