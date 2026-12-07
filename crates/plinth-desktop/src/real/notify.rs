//! System notifications: a download finished, a model is ready, something failed. Off with the `notifications` setting;
//! not shown while the Plinth window is in front (the window already says it). Every notification is also in the log.

use super::state::App;
use crate::i18n;
use plinth_core::msg::Coded;
use serde_json::{Map, Value};
use std::sync::Arc;
use tauri::{AppHandle, Manager};
use tauri_plugin_notification::NotificationExt;

pub fn enabled(app: &App) -> bool {
    app.ui.lock().unwrap().get("notifications").and_then(|v| v.as_bool()).unwrap_or(true)
}

/// A notification from the catalog keys `notify.<name>.title` and `notify.<name>.body`, worded in the current language.
pub fn send(app: &Arc<App>, h: &AppHandle, kind: &str, name: &str, params: &[(&str, Value)]) {
    let m: Map<String, Value> = params.iter().map(|(k, v)| (k.to_string(), v.clone())).collect();
    let (tk, bk) = (format!("notify.{name}.title"), format!("notify.{name}.body"));
    show(app, h, kind, &i18n::catalog().t(&tk, &m), &i18n::catalog().t(&bk, &m), &i18n::english().t(&tk, &m));
}

/// A notification whose body is a coded message (a failure): the title is `notify.<name>.title`.
pub fn send_coded(app: &Arc<App>, h: &AppHandle, kind: &str, name: &str, c: &Coded) {
    let tk = format!("notify.{name}.title");
    show(app, h, kind, &i18n::tr(&tk, &[]), &i18n::tr_coded(c), &i18n::english().t(&tk, &Map::new()));
}

fn show(app: &Arc<App>, h: &AppHandle, kind: &str, title: &str, body: &str, title_en: &str) {
    if !enabled(app) {
        return;
    }
    let in_front = h.get_webview_window("main").map(|w| w.is_visible().unwrap_or(false) && w.is_focused().unwrap_or(false)).unwrap_or(false) && std::env::var_os("PLINTH_NOTIFY_ALWAYS").is_none();
    if in_front {
        app.log(h, "info", "notify", format!("Notification ({kind}) not shown because the window is in front: {title_en}"));
        return;
    }
    match h.notification().builder().title(title).body(body).show() {
        Ok(()) => app.log(h, "info", "notify", format!("System notification sent ({kind}): {title_en}")),
        Err(e) => app.log(h, "warn", "notify", format!("The system notification ({kind}) could not be shown: {e}")),
    }
}