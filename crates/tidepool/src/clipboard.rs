//! Putting captures on the Wayland clipboard with a serial the compositor accepts (ADR-0010).
//!
//! A clipboard write carries the serial of an input event. GTK uses the last key or button press
//! its windows received, and Mutter silently ignores a write whose serial is no newer than the
//! current owner's. A Tidepool window that copies before receiving any input, such as the flash
//! window, would send serial 0 and be ignored whenever another app owns the clipboard.
//!
//! So Tidepool offers the clipboard itself, on GTK's own Wayland connection, with the serial of
//! the keyboard focus its window was just given. The image is offered as PNG before it's encoded,
//! so the window that copies can close at once: pastes that arrive early wait for the encoding.

use std::{
    cell::RefCell,
    fs::File,
    io::Write,
    os::fd::{AsRawFd, OwnedFd},
    rc::{Rc, Weak},
    sync::Arc,
};

use anyhow::Context as _;
use gtk::{gdk, gio, glib, prelude::*};
use wayland_client::{
    Connection, Dispatch, EventQueue, Proxy, QueueHandle, event_created_child,
    globals::{GlobalListContents, registry_queue_init},
    protocol::{
        wl_data_device::{self, WlDataDevice},
        wl_data_device_manager::WlDataDeviceManager,
        wl_data_offer::WlDataOffer,
        wl_data_source::{self, WlDataSource},
        wl_keyboard::{self, WlKeyboard},
        wl_registry::WlRegistry,
        wl_seat::WlSeat,
    },
};

use crate::runtime::runtime;

const PNG: &str = "image/png";

/// Tidepool's side of the clipboard. Cheap to clone; there is one per process.
#[derive(Clone)]
pub struct Clipboard {
    inner: Rc<RefCell<Inner>>,
}

struct Inner {
    queue: EventQueue<State>,
    state: State,
    manager: WlDataDeviceManager,
    device: WlDataDevice,
    _seat: WlSeat,
    _keyboard: WlKeyboard,
}

#[derive(Default)]
struct State {
    /// The serial from when a Tidepool window got keyboard focus, while one has it.
    focus_serial: Option<u32>,
    /// The latest offer from the compositor, kept only so it can be destroyed when replaced.
    incoming: Option<WlDataOffer>,
    /// What Tidepool currently offers. Normally one entry; an older one stays until the
    /// compositor confirms it was replaced.
    offers: Vec<Offered>,
}

struct Offered {
    source: WlDataSource,
    png: Png,
    hold: Option<gio::ApplicationHoldGuard>,
}

enum Png {
    /// Not encoded yet. Holds the pipes of pastes waiting for it.
    Pending(Vec<OwnedFd>),
    Ready(Arc<Vec<u8>>),
}

/// An image Tidepool put on the clipboard.
pub struct Offer {
    inner: Weak<RefCell<Inner>>,
    source: WlDataSource,
}

impl Clipboard {
    /// The clipboard for the default display, connected on first use.
    pub fn get() -> anyhow::Result<Self> {
        thread_local! {
            static CLIPBOARD: RefCell<Option<Clipboard>> = const { RefCell::new(None) };
        }
        CLIPBOARD.with(|clipboard| {
            if let Some(clipboard) = clipboard.borrow().as_ref() {
                return Ok(clipboard.clone());
            }
            let connected = Self::connect()?;
            clipboard.replace(Some(connected.clone()));
            Ok(connected)
        })
    }

    fn connect() -> anyhow::Result<Self> {
        let display = gdk::Display::default()
            .context("there is no display")?
            .downcast::<gdk_wayland::WaylandDisplay>()
            .ok()
            .context("Tidepool needs a Wayland session")?;
        let wl_display = display
            .wl_display()
            .context("GTK has no Wayland connection")?;
        let backend = wl_display
            .backend()
            .upgrade()
            .context("GTK's Wayland connection is closed")?;
        let connection = Connection::from_backend(backend);

        let (globals, mut queue) = registry_queue_init::<State>(&connection)?;
        let handle = queue.handle();
        let manager: WlDataDeviceManager = globals.bind(&handle, 1..=3, ())?;
        let seat: WlSeat = globals.bind(&handle, 1..=7, ())?;
        let keyboard = seat.get_keyboard(&handle, ());
        let device = manager.get_data_device(&seat, &handle, ());
        let mut state = State::default();
        queue.roundtrip(&mut state)?;

        let inner = Rc::new(RefCell::new(Inner {
            queue,
            state,
            manager,
            device,
            _seat: seat,
            _keyboard: keyboard,
        }));

        // GTK reads the connection too. Whichever reads first queues the other's events, and
        // `dispatch_pending` picks up any GTK already read.
        let weak = Rc::downgrade(&inner);
        glib_unix::unix_fd_add_local(
            connection.backend().poll_fd().as_raw_fd(),
            glib::IOCondition::IN,
            move |_, _| match weak.upgrade() {
                Some(inner) => {
                    inner.borrow_mut().dispatch();
                    glib::ControlFlow::Continue
                }
                None => glib::ControlFlow::Break,
            },
        );
        Ok(Self { inner })
    }

    /// Puts a PNG on the clipboard. Only works while a Tidepool window has keyboard focus;
    /// returns `None` if none does. Hand over the encoded image with [`Offer::provide`].
    pub fn offer_png(&self) -> Option<Offer> {
        let mut inner = self.inner.borrow_mut();
        // Pick up a focus change GTK has already read from the connection.
        inner.dispatch();
        let serial = inner.state.focus_serial?;

        let handle = inner.queue.handle();
        let source = inner.manager.create_data_source(&handle, ());
        source.offer(PNG.to_owned());
        inner.device.set_selection(Some(&source), serial);
        if let Err(err) = inner.queue.flush() {
            tracing::warn!(%err, "could not send the clipboard offer");
        }
        inner.state.offers.push(Offered {
            source: source.clone(),
            png: Png::Pending(Vec::new()),
            hold: None,
        });
        tracing::debug!(serial, "offered a PNG on the clipboard");
        Some(Offer {
            inner: Rc::downgrade(&self.inner),
            source,
        })
    }
}

impl Inner {
    fn dispatch(&mut self) {
        if let Some(guard) = self.queue.prepare_read() {
            // Nothing to read is normal here: GTK has usually read the socket already.
            let _ = guard.read();
        }
        if let Err(err) = self.queue.dispatch_pending(&mut self.state) {
            tracing::warn!(%err, "could not handle clipboard events");
        }
        let _ = self.queue.flush();
    }
}

impl Offer {
    /// Provides the encoded PNG, answering any pastes that were waiting for it, and keeps `hold`
    /// until something else is copied. On Wayland the app that copied serves every paste itself,
    /// so Tidepool has to keep running until then.
    pub fn provide(&self, png: Arc<Vec<u8>>, hold: gio::ApplicationHoldGuard) {
        let Some(inner) = self.inner.upgrade() else {
            return;
        };
        let mut inner = inner.borrow_mut();
        let Some(offered) = inner
            .state
            .offers
            .iter_mut()
            .find(|offered| offered.source == self.source)
        else {
            // Already replaced by something else.
            return;
        };
        if let Png::Pending(waiting) = std::mem::replace(&mut offered.png, Png::Ready(png.clone()))
        {
            for pipe in waiting {
                write_to(pipe, png.clone());
            }
        }
        offered.hold = Some(hold);
    }
}

/// Writes `png` to a paste target's pipe on a worker thread, so the UI never waits on it.
fn write_to(pipe: OwnedFd, png: Arc<Vec<u8>>) {
    runtime().spawn_blocking(move || {
        // The pipe may be non-blocking (Mutter's Xwayland bridge sends one), which would fail as
        // soon as its buffer filled. This thread can wait.
        let blocking = rustix::fs::fcntl_getfl(&pipe)
            .and_then(|flags| rustix::fs::fcntl_setfl(&pipe, flags - rustix::fs::OFlags::NONBLOCK));
        if let Err(err) = blocking {
            tracing::debug!(%err, "could not make a paste target's pipe blocking");
        }
        if let Err(err) = File::from(pipe).write_all(&png) {
            tracing::debug!(%err, "a paste target stopped reading");
        }
    });
}

impl Dispatch<WlDataSource, ()> for State {
    fn event(
        state: &mut Self,
        source: &WlDataSource,
        event: wl_data_source::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_data_source::Event::Send { mime_type, fd } if mime_type == PNG => {
                let Some(offered) = state.offers.iter_mut().find(|o| &o.source == source) else {
                    return;
                };
                match &mut offered.png {
                    Png::Ready(png) => write_to(fd, png.clone()),
                    Png::Pending(waiting) => waiting.push(fd),
                }
            }
            wl_data_source::Event::Cancelled => {
                tracing::debug!("something else was copied; releasing Tidepool's clipboard offer");
                source.destroy();
                // Dropping the offer releases its hold on the app.
                state.offers.retain(|o| &o.source != source);
            }
            _ => {}
        }
    }
}

impl Dispatch<WlKeyboard, ()> for State {
    fn event(
        state: &mut Self,
        _: &WlKeyboard,
        event: wl_keyboard::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        // The keymap's file descriptor is closed when the event is dropped.
        match event {
            wl_keyboard::Event::Enter { serial, .. } => state.focus_serial = Some(serial),
            wl_keyboard::Event::Leave { .. } => state.focus_serial = None,
            _ => {}
        }
    }
}

impl Dispatch<WlDataDevice, ()> for State {
    fn event(
        state: &mut Self,
        _: &WlDataDevice,
        event: wl_data_device::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_data_device::Event::DataOffer { id } = event
            && let Some(previous) = state.incoming.replace(id)
        {
            previous.destroy();
        }
    }

    event_created_child!(State, WlDataDevice, [
        wl_data_device::EVT_DATA_OFFER_OPCODE => (WlDataOffer, ()),
    ]);
}

/// Requests and events Tidepool has no use for.
macro_rules! ignore_events {
    ($($interface:ty => $user_data:ty),* $(,)?) => {$(
        impl Dispatch<$interface, $user_data> for State {
            fn event(
                _: &mut Self,
                _: &$interface,
                _: <$interface as Proxy>::Event,
                _: &$user_data,
                _: &Connection,
                _: &QueueHandle<Self>,
            ) {
            }
        }
    )*};
}

ignore_events!(
    WlRegistry => GlobalListContents,
    WlSeat => (),
    WlDataDeviceManager => (),
    WlDataOffer => (),
);
