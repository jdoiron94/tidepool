//! The region selector from ADR-0004: a frozen frame of each monitor shown fullscreen on that
//! monitor, over which the user selects an area.
//!
//! GNOME offers no layer-shell, so each monitor gets an undecorated fullscreen window. A selection
//! lives on one monitor at a time: starting one clears any other.
//!
//! By default the selection is captured as soon as the mouse button is released. With
//! [`CaptureOn::Enter`] it stays up to be adjusted until it's confirmed.
//!
//! Keys, on whichever window has focus:
//! - Enter captures the selection and Esc cancels.
//! - Arrows move the selection, Shift+arrows resize it, and holding Ctrl makes steps of 10.

mod area;

use std::{cell::RefCell, rc::Rc};

use gtk::{gdk, glib, prelude::*};
use tidepool_capture::{MonitorImage, Rect};

use self::area::SelectionArea;
use crate::capture::texture;

/// Holding Ctrl while nudging moves or resizes by this many logical units instead of one.
const LARGE_STEP: i32 = 10;

/// When a selection is captured.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum CaptureOn {
    /// As soon as the mouse button is released.
    #[default]
    Release,
    /// When Enter is pressed or the selection is double-clicked. Until then the selection can be
    /// moved and resized.
    Enter,
}

impl CaptureOn {
    fn hint(self) -> &'static str {
        match self {
            Self::Release => "Drag to select an area  ·  Esc to cancel",
            Self::Enter => "Drag to select an area  ·  Enter to capture  ·  Esc to cancel",
        }
    }
}

/// A confirmed selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Selection {
    /// The index of the monitor, in the order the frames were given.
    pub monitor: usize,
    /// The selection in logical coordinates, relative to the monitor's top-left corner.
    pub rect: Rect,
}

type DoneCallback = Box<dyn FnOnce(Option<Selection>)>;

struct Selector {
    capture_on: CaptureOn,
    windows: RefCell<Vec<gtk::Window>>,
    areas: RefCell<Vec<SelectionArea>>,
    on_done: RefCell<Option<DoneCallback>>,
}

/// Shows the selector, with `frames[i]` fullscreen on `monitors[i]`.
///
/// `on_done` runs once, with the selection or `None` if the user cancelled. It runs while the
/// selector windows are still shown and focused, because GNOME only accepts clipboard writes from
/// a focused window (ADR-0009). The windows close right after it returns.
pub fn show(
    app: &adw::Application,
    monitors: &[gdk::Monitor],
    frames: &[MonitorImage],
    capture_on: CaptureOn,
    on_done: impl FnOnce(Option<Selection>) + 'static,
) {
    let selector = Rc::new(Selector {
        capture_on,
        windows: RefCell::default(),
        areas: RefCell::default(),
        on_done: RefCell::new(Some(Box::new(on_done))),
    });

    for (monitor, frame) in monitors.iter().zip(frames) {
        let area = SelectionArea::new(
            texture(&frame.image).upcast_ref(),
            frame.scale(),
            capture_on.hint(),
        );
        area.connect_drag_started(glib::clone!(
            #[strong]
            selector,
            move |area| selector.clear_others(area)
        ));
        area.connect_confirmed(glib::clone!(
            #[strong]
            selector,
            move |_| selector.capture()
        ));
        area.connect_drag_finished(glib::clone!(
            #[strong]
            selector,
            move |_| {
                if selector.capture_on == CaptureOn::Release {
                    selector.capture();
                }
            }
        ));

        let window = gtk::Window::builder()
            .application(app)
            .title("Tidepool region selection")
            .decorated(false)
            .default_width(frame.logical.width)
            .default_height(frame.logical.height)
            .child(&area)
            .build();

        let keys = gtk::EventControllerKey::new();
        keys.connect_key_pressed(glib::clone!(
            #[strong]
            selector,
            move |_, key, _, modifiers| selector.key_pressed(key, modifiers)
        ));
        window.add_controller(keys);

        // Closed by the compositor or a shortcut such as Alt+F4.
        window.connect_close_request(glib::clone!(
            #[strong]
            selector,
            move |_| {
                selector.finish(None);
                glib::Propagation::Stop
            }
        ));

        window.fullscreen_on_monitor(monitor);
        selector.areas.borrow_mut().push(area);
        selector.windows.borrow_mut().push(window);
    }

    for window in selector.windows.borrow().iter() {
        window.present();
    }
}

impl Selector {
    /// The monitor with a selection, if any.
    fn active(&self) -> Option<(usize, SelectionArea)> {
        self.areas
            .borrow()
            .iter()
            .enumerate()
            .find(|(_, area)| area.selection().is_some())
            .map(|(index, area)| (index, area.clone()))
    }

    fn clear_others(&self, active: &SelectionArea) {
        for area in self.areas.borrow().iter().filter(|area| *area != active) {
            area.clear_selection();
        }
    }

    /// Finishes with the current selection, if there is one.
    fn capture(&self) {
        let Some((monitor, area)) = self.active() else {
            return;
        };
        if let Some(rect) = area.selection() {
            self.finish(Some(Selection { monitor, rect }));
        }
    }

    fn key_pressed(&self, key: gdk::Key, modifiers: gdk::ModifierType) -> glib::Propagation {
        let step = if modifiers.contains(gdk::ModifierType::CONTROL_MASK) {
            LARGE_STEP
        } else {
            1
        };
        let (dx, dy) = match key {
            gdk::Key::Escape => {
                self.finish(None);
                return glib::Propagation::Stop;
            }
            gdk::Key::Return | gdk::Key::KP_Enter | gdk::Key::ISO_Enter => {
                self.capture();
                return glib::Propagation::Stop;
            }
            gdk::Key::Left | gdk::Key::KP_Left => (-step, 0),
            gdk::Key::Right | gdk::Key::KP_Right => (step, 0),
            gdk::Key::Up | gdk::Key::KP_Up => (0, -step),
            gdk::Key::Down | gdk::Key::KP_Down => (0, step),
            _ => return glib::Propagation::Proceed,
        };
        if let Some((_, area)) = self.active() {
            if modifiers.contains(gdk::ModifierType::SHIFT_MASK) {
                area.resize(dx, dy);
            } else {
                area.nudge(dx, dy);
            }
        }
        glib::Propagation::Stop
    }

    fn finish(&self, selection: Option<Selection>) {
        let Some(on_done) = self.on_done.take() else {
            return;
        };
        on_done(selection);
        // Dropping the windows and areas also drops the signal handlers holding this selector.
        self.areas.take();
        for window in self.windows.take() {
            window.destroy();
        }
    }
}
