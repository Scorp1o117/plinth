//! A native window handle can be reused. The host retains a distinct owner and
//! cancellation generation for each WebView, never a renderer-supplied identity.
use super::{Result, Session, STALE};
use std::borrow::Borrow;
use std::num::NonZeroUsize;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

pub(super) struct Window {
    pub(super) hwnd: NonZeroUsize,
    destroyed: AtomicBool,
}

impl Window {
    pub(super) fn main(label: &str, hwnd: usize) -> Result<Self> {
        if label != "main" {
            return Err(STALE);
        }
        Ok(Self {
            hwnd: NonZeroUsize::new(hwnd).ok_or(STALE)?,
            destroyed: AtomicBool::new(false),
        })
    }

    pub(super) fn destroyed(&self) -> bool {
        self.destroyed.load(Ordering::Acquire)
    }
}

pub(super) struct Main<S> {
    pub(super) owner: Window,
    pub(super) session: S,
}

impl<S: Borrow<Session>> Main<S> {
    // The old callback must never revoke a replacement, even for the same HWND.
    pub(super) fn destroy(&self) {
        if !self.owner.destroyed.swap(true, Ordering::AcqRel) {
            let _ = self.session.borrow().invalidate();
        }
    }

    pub(super) fn attach(
        current: &mut Option<Arc<Self>>,
        webview: &str,
        window: &str,
        hwnd: usize,
        session: impl FnOnce() -> S,
    ) -> Result<Arc<Self>> {
        if webview != "main" {
            return Err(STALE);
        }
        if let Some(old) = current.take() {
            old.destroy();
        }
        let main = Arc::new(Self {
            owner: Window::main(window, hwnd)?,
            session: session(),
        });
        *current = Some(main.clone());
        Ok(main)
    }
}

// No invoke handler. Keep the identity in the host callback, not in a lookup
// by label or HWND. Hiding in the tray does not destroy a WebView.
#[cfg(not(test))]
pub(crate) fn listing_lifecycle<R: tauri::Runtime>() -> tauri::plugin::TauriPlugin<R> {
    let mut current = None;
    tauri::plugin::Builder::<R>::new("byok-list-lifecycle")
        .on_webview_ready(move |view| {
            if view.label() != "main" {
                return;
            }
            let window = view.window();
            let hwnd = window.hwnd().map(|h| h.0 as usize).unwrap_or(0);
            if let Ok(main) = Main::attach(
                &mut current,
                view.label(),
                window.label(),
                hwnd,
                Session::new,
            ) {
                window.on_window_event(move |event| {
                    if matches!(event, tauri::WindowEvent::Destroyed) {
                        main.destroy();
                    }
                });
            }
        })
        .build()
}
