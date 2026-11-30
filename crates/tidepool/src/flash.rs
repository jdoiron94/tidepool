//! The flash window from ADR-0009: a one-pixel window that exists only to receive keyboard focus,
//! because GNOME only accepts clipboard writes from a focused window. Captures with no other
//! Tidepool window, such as the whole desktop, copy through it.
//!
//! The window draws its normal background. On GNOME 50 a fully transparent window never gets
//! focus, and one pixel shown for a few milliseconds isn't noticeable.
//!
//! GNOME opens new windows on the monitor under the pointer, so the flash window also tells
//! Tidepool which monitor the user is working on.

use std::{cell::RefCell, rc::Rc, time::Duration, time::Instant};

use gtk::{gdk, glib, prelude::*};
use tokio::sync::oneshot;

/// How long to wait for focus before giving up (ADR-0009).
const FOCUS_TIMEOUT: Duration = Duration::from_millis(300);

/// An open flash window. It closes when dropped, so drop it as soon as the copy is done: while it
/// has focus, it swallows the user's keystrokes.
pub struct Flash {
    window: gtk::Window,
    monitor: Option<gdk::Monitor>,
}

struct Waiting {
    done: RefCell<Option<oneshot::Sender<()>>>,
    monitor: RefCell<Option<gdk::Monitor>>,
    need_monitor: bool,
}

impl Waiting {
    fn finish(&self) {
        if let Some(done) = self.done.take() {
            let _ = done.send(());
        }
    }

    fn check(&self, window: &gtk::Window) {
        if window.is_active() && (!self.need_monitor || self.monitor.borrow().is_some()) {
            self.finish();
        }
    }
}

impl Flash {
    /// Opens a flash window and waits until it has focus and, if `need_monitor`, until the
    /// compositor has said which monitor it opened on. Gives up after [`FOCUS_TIMEOUT`].
    pub async fn open(app: &adw::Application, need_monitor: bool) -> Self {
        let window = gtk::Window::builder()
            .application(app)
            .title("Tidepool")
            .decorated(false)
            .resizable(false)
            .default_width(1)
            .default_height(1)
            .build();

        let (done, finished) = oneshot::channel();
        let waiting = Rc::new(Waiting {
            done: RefCell::new(Some(done)),
            monitor: RefCell::default(),
            need_monitor,
        });

        window.connect_is_active_notify(glib::clone!(
            #[strong]
            waiting,
            move |window| waiting.check(window)
        ));
        window.connect_realize(glib::clone!(
            #[strong]
            waiting,
            move |window| {
                let Some(surface) = window.surface() else {
                    return;
                };
                surface.connect_enter_monitor(glib::clone!(
                    #[strong]
                    waiting,
                    #[weak]
                    window,
                    move |_, monitor| {
                        waiting.monitor.replace(Some(monitor.clone()));
                        waiting.check(&window);
                    }
                ));
            }
        ));

        let started = Instant::now();
        window.present();
        glib::timeout_add_local_once(
            FOCUS_TIMEOUT,
            glib::clone!(
                #[strong]
                waiting,
                move || waiting.finish()
            ),
        );
        let _ = finished.await;

        let monitor = waiting.monitor.take().or_else(|| {
            let surface = window.surface()?;
            surface.display().monitor_at_surface(&surface)
        });
        tracing::debug!(
            focused = window.is_active(),
            monitor = ?monitor.as_ref().and_then(|m| m.connector()),
            elapsed = ?started.elapsed(),
            "flash window ready"
        );
        Self { window, monitor }
    }

    /// The monitor the window opened on, which on GNOME is the one under the pointer.
    pub fn monitor(&self) -> Option<&gdk::Monitor> {
        self.monitor.as_ref()
    }

    /// Puts `texture` on the clipboard if the window has focus. Returns whether it did.
    pub fn copy(&self, texture: &impl IsA<gdk::Texture>) -> bool {
        if !self.window.is_active() {
            return false;
        }
        self.window.clipboard().set_texture(texture);
        true
    }
}

impl Drop for Flash {
    fn drop(&mut self) {
        self.window.destroy();
    }
}
