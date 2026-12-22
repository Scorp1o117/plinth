//! A native window handle can be reused. The host retains a distinct owner and
//! cancellation generation for each WebView, never a renderer-supplied identity.
use super::{Result, Session, STALE};
#[allow(unused_imports)]
pub(crate) use super::https::models::tickets::HostTickets;
use std::num::NonZeroUsize;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

#[derive(Clone)]
pub(crate) struct Window {
    pub(super) hwnd: NonZeroUsize,
    // Shared with every Ticket holder for this exact window. Its Arc identity is
    // the owner identity; it is never derived from a label or HWND.
    destroyed: Arc<AtomicBool>,
}

impl Window {
    pub(super) fn main(label: &str, hwnd: usize) -> Result<Self> {
        if label != "main" {
            return Err(STALE);
        }
        Ok(Self {
            hwnd: NonZeroUsize::new(hwnd).ok_or(STALE)?,
            destroyed: Arc::new(AtomicBool::new(false)),
        })
    }

    pub(super) fn destroyed(&self) -> bool {
        self.destroyed.load(Ordering::Acquire)
    }

    pub(super) fn same(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.destroyed, &other.destroyed)
    }

    // Returns true only for the first destroy. Repeated Destroyed callbacks must
    // not invalidate again.
    fn mark_destroyed(&self) -> bool {
        !self.destroyed.swap(true, Ordering::AcqRel)
    }
}

pub(crate) struct Main {
    pub(super) owner: Window,
    pub(super) session: Arc<Session>,
}

impl Main {
    // The old callback must never revoke a replacement, even for the same HWND.
    pub(super) fn destroy(&self) {
        if self.owner.mark_destroyed() {
            let _ = self.session.invalidate();
        }
    }

    pub(super) fn attach(
        current: &mut Option<Arc<Self>>,
        webview: &str,
        window: &str,
        hwnd: usize,
        session: impl FnOnce() -> Arc<Session>,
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
fn lifecycle<R: tauri::Runtime>(name: &'static str) -> tauri::plugin::TauriPlugin<R> {
    let mut current = None;
    tauri::plugin::Builder::<R>::new(name)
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
                || Arc::new(Session::new()),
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

#[cfg(not(test))]
pub(crate) fn listing_lifecycle<R: tauri::Runtime>() -> tauri::plugin::TauriPlugin<R> {
    lifecycle("byok-list-lifecycle")
}

// A separate Main/Session for BYOK turns: replacing or destroying the listing
// owner never cancels a turn ticket by sharing its generation, and vice versa.
// The same lifecycle Main is stored in HostTurns::new_native via TurnHost.
#[cfg(not(test))]
pub(crate) fn turn_lifecycle<R: tauri::Runtime>() -> tauri::plugin::TauriPlugin<R> {
    let host: super::super::TurnHostState = Arc::new(super::TurnHost::new_native());
    let setup_host = host.clone();
    let ready_host = host.clone();
    tauri::plugin::Builder::<R>::new("byok-turn-lifecycle")
        .setup(move |app, _| {
            use tauri::Manager as _;
            let _ = app.manage(setup_host);
            Ok(())
        })
        .on_webview_ready(move |view| {
            if view.label() != "main" {
                return;
            }
            let window = view.window();
            let hwnd = window.hwnd().map(|h| h.0 as usize).unwrap_or(0);
            if let Ok(instance) = ready_host.attach(view.label(), window.label(), hwnd, || Arc::new(Session::new())) {
                let main = instance.main_shared();
                let destroy_host = ready_host.clone();
                window.on_window_event(move |event| {
                    if matches!(event, tauri::WindowEvent::Destroyed) {
                        destroy_host.destroy(&main);
                    }
                });
            }
        })
        .build()
}
