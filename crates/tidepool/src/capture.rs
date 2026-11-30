//! Capture workflows: capture the desktop, keep the part the mode asks for, copy it to the
//! clipboard and save it as a PNG.
//!
//! Until workflows and settings exist (ADR-0003), every capture is copied and saved to
//! `~/Pictures/Tidepool`.

use std::{
    cell::{Cell, RefCell},
    path::PathBuf,
    rc::Rc,
};

use anyhow::Context as _;
use gtk::{gdk, gio, glib, prelude::*};
use image::RgbaImage;
use tidepool_capture::{CaptureBackend, MonitorImage, MonitorLayout, PortalBackend, Rect};
use tokio::sync::oneshot;

use crate::{
    flash::Flash,
    runtime::runtime,
    selector::{self, CaptureOn},
};

/// What to capture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// An area the user selects over a frozen frame.
    Region(CaptureOn),
    /// Every monitor, as one image.
    Desktop,
    /// The monitor under the pointer.
    Monitor,
}

#[derive(Debug)]
pub enum Outcome {
    /// The capture was saved at `path`, and copied to the clipboard if `copied`.
    Saved {
        path: PathBuf,
        copied: bool,
    },
    Cancelled,
}

pub async fn capture(app: &adw::Application, mode: Mode) -> anyhow::Result<Outcome> {
    let display = gdk::Display::default().context("there is no display to capture")?;
    let monitors = monitors(&display);
    anyhow::ensure!(!monitors.is_empty(), "no monitors are connected");
    let layouts: Vec<MonitorLayout> = monitors.iter().enumerate().map(layout).collect();

    let backend = PortalBackend::new();
    tracing::debug!(
        backend = backend.name(),
        ?mode,
        ?layouts,
        "capturing the desktop"
    );
    let desktop = runtime()
        .spawn(async move { backend.capture_desktop().await })
        .await??;

    // The desktop is captured before any Tidepool window opens, so the user's windows are shown
    // as they were, still focused. Whatever window copies is closed before saving.
    let (image, copied) = match mode {
        Mode::Region(capture_on) => {
            let frames = desktop.split(&layouts)?;
            match select_region(app, &display, &monitors, frames, capture_on).await {
                Some(image) => (image, true),
                None => return Ok(Outcome::Cancelled),
            }
        }
        Mode::Desktop => {
            let flash = Flash::open(app, false).await;
            let copied = flash.copy(&texture(&desktop.image));
            (desktop.image, copied)
        }
        Mode::Monitor => {
            let mut frames = desktop.split(&layouts)?;
            let flash = Flash::open(app, true).await;
            let image = frames
                .swap_remove(monitor_index(&monitors, flash.monitor()))
                .image;
            let copied = flash.copy(&texture(&image));
            (image, copied)
        }
    };
    if copied {
        keep_serving_clipboard(app, &display.clipboard());
    }

    let path = save(image).await?;
    tracing::info!(path = %path.display(), copied, "saved the capture");
    Ok(Outcome::Saved { path, copied })
}

/// Shows the region selector and returns the selected image, already copied to the clipboard, or
/// `None` if the user cancelled.
async fn select_region(
    app: &adw::Application,
    display: &gdk::Display,
    monitors: &[gdk::Monitor],
    frames: Vec<MonitorImage>,
    capture_on: CaptureOn,
) -> Option<RgbaImage> {
    let frames = Rc::new(frames);
    let clipboard = display.clipboard();
    let (selected, selection) = oneshot::channel();
    selector::show(
        app,
        monitors,
        &frames,
        capture_on,
        glib::clone!(
            #[strong]
            frames,
            move |selection| {
                let image =
                    selection.and_then(|s| copy_selection(&clipboard, &frames[s.monitor], s.rect));
                let _ = selected.send(image);
            }
        ),
    );
    selection.await.ok().flatten()
}

/// The index of `monitor` in `monitors`, or of the first monitor if it isn't known.
fn monitor_index(monitors: &[gdk::Monitor], monitor: Option<&gdk::Monitor>) -> usize {
    let index = monitor.and_then(|monitor| monitors.iter().position(|m| m == monitor));
    if index.is_none() && monitors.len() > 1 {
        tracing::warn!("couldn't tell which monitor is under the pointer; capturing the first");
    }
    index.unwrap_or(0)
}

async fn save(image: RgbaImage) -> anyhow::Result<PathBuf> {
    let dir = save_dir();
    let stem = glib::DateTime::now_local()?.format("Tidepool_%Y-%m-%d_%H-%M-%S")?;
    let path = runtime()
        .spawn_blocking(move || tidepool_core::output::save_png(&image, &dir, &stem))
        .await??;
    Ok(path)
}

/// Wraps an image in a texture GTK can draw or put on the clipboard.
pub fn texture(image: &RgbaImage) -> gdk::MemoryTexture {
    let (width, height) = image.dimensions();
    gdk::MemoryTexture::new(
        width as i32,
        height as i32,
        gdk::MemoryFormat::R8g8b8a8,
        &glib::Bytes::from(image.as_raw().as_slice()),
        width as usize * 4,
    )
}

fn monitors(display: &gdk::Display) -> Vec<gdk::Monitor> {
    display
        .monitors()
        .iter::<gdk::Monitor>()
        .filter_map(Result::ok)
        .collect()
}

fn layout((index, monitor): (usize, &gdk::Monitor)) -> MonitorLayout {
    let geometry = monitor.geometry();
    MonitorLayout {
        connector: monitor
            .connector()
            .map_or_else(|| format!("monitor-{index}"), Into::into),
        logical: Rect::new(
            geometry.x(),
            geometry.y(),
            geometry.width(),
            geometry.height(),
        ),
    }
}

/// Crops the selection and puts it on the clipboard. Must run while a Tidepool window has focus.
fn copy_selection(
    clipboard: &gdk::Clipboard,
    frame: &MonitorImage,
    selection: Rect,
) -> Option<RgbaImage> {
    let image = frame.crop(selection)?;
    clipboard.set_texture(&texture(&image));
    Some(image)
}

/// Keeps Tidepool running until something else is copied.
///
/// On Wayland the app that copied something serves it to whoever pastes, and GNOME keeps no copy
/// of its own, so the image would vanish from the clipboard if Tidepool exited.
fn keep_serving_clipboard(app: &adw::Application, clipboard: &gdk::Clipboard) {
    if !clipboard.is_local() {
        return;
    }
    let hold = RefCell::new(Some(app.hold()));
    let handler = Rc::new(Cell::new(None));
    let id = clipboard.connect_local_notify(glib::clone!(
        #[strong]
        handler,
        move |clipboard| {
            if !clipboard.is_local() {
                tracing::debug!("something else was copied; releasing the clipboard hold");
                hold.take();
                if let Some(id) = handler.take() {
                    clipboard.disconnect(id);
                }
            }
        }
    ));
    handler.set(Some(id));
}

fn save_dir() -> PathBuf {
    glib::user_special_dir(glib::UserDirectory::Pictures)
        .unwrap_or_else(|| glib::home_dir().join("Pictures"))
        .join("Tidepool")
}

/// Runs a capture for a command line, reporting the result to it.
pub fn run_for_command_line(
    app: &adw::Application,
    cmdline: &gio::ApplicationCommandLine,
    mode: Mode,
    on_finished: impl FnOnce(u8) + 'static,
) {
    let app = app.clone();
    let cmdline = cmdline.clone();
    // Keep running while the portal captures, before any window exists. Taken before spawning:
    // GLib exits as soon as the command-line handler returns if nothing holds the app.
    let hold = app.hold();
    glib::spawn_future_local(async move {
        let _hold = hold;
        let status: u8 = match capture(&app, mode).await {
            Ok(Outcome::Saved { path, copied }) => {
                cmdline.print_literal(&format!("{}\n", path.display()));
                if !copied {
                    cmdline.printerr_literal(
                        "tidepool: Tidepool didn't get focus in time, so the capture wasn't \
                         copied to the clipboard\n",
                    );
                }
                0
            }
            Ok(Outcome::Cancelled) => {
                cmdline.printerr_literal("tidepool: capture cancelled\n");
                1
            }
            Err(err) => {
                tracing::debug!("capture failed: {err:?}");
                cmdline.printerr_literal(&format!("tidepool: {err:#}\n"));
                1
            }
        };
        cmdline.set_exit_code(glib::ExitCode::from(status));
        cmdline.done();
        on_finished(status);
    });
}
