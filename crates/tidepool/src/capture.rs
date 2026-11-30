//! Capture workflows: capture the desktop and keep the part the mode asks for, or capture a
//! window, then copy the image to the clipboard and save it as a PNG.
//!
//! Until workflows and settings exist (ADR-0003), every capture is copied and saved to
//! `~/Pictures/Tidepool`.

use std::{path::PathBuf, rc::Rc, sync::Arc};

use anyhow::Context as _;
use gtk::{gdk, gio, glib, prelude::*};
use image::RgbaImage;
use tidepool_capture::{
    CaptureBackend, CaptureError, DesktopImage, MonitorImage, MonitorLayout, PortalBackend, Rect,
};
use tokio::sync::oneshot;

use crate::{
    clipboard::{Clipboard, Offer},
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
    /// A window the user picks.
    Window,
}

#[derive(Debug)]
pub enum Outcome {
    /// The capture was saved at `path`. `not_copied` says why it isn't on the clipboard, if it
    /// isn't.
    Saved {
        path: PathBuf,
        not_copied: Option<String>,
    },
    Cancelled,
}

/// A copy made, or the reason it couldn't be.
type Copied = Result<Offer, String>;

pub async fn capture(app: &adw::Application, mode: Mode) -> anyhow::Result<Outcome> {
    let display = gdk::Display::default().context("there is no display to capture")?;
    let monitors = monitors(&display);
    anyhow::ensure!(!monitors.is_empty(), "no monitors are connected");
    let layouts: Vec<MonitorLayout> = monitors.iter().enumerate().map(layout).collect();
    // Connected before any Tidepool window opens, so it sees the keyboard focus arrive.
    let clipboard =
        Clipboard::get().map_err(|err| format!("the clipboard is unavailable: {err:#}"));

    let backend = PortalBackend::new();
    tracing::debug!(backend = backend.name(), ?mode, ?layouts, "capturing");

    // Everything is captured before any Tidepool window opens, so the user's windows are shown as
    // they were, still focused. The copy is made while a Tidepool window has focus, and that
    // window closes straight away.
    let (image, copied) = match mode {
        Mode::Region(capture_on) => {
            let frames = capture_desktop(backend).await?.split(&layouts)?;
            match select_region(app, &monitors, frames, capture_on, &clipboard).await {
                Some(selected) => selected,
                None => return Ok(Outcome::Cancelled),
            }
        }
        Mode::Desktop => {
            let desktop = capture_desktop(backend).await?;
            (desktop.image, copy_through_flash(app, &clipboard).await)
        }
        Mode::Monitor => {
            let mut frames = capture_desktop(backend).await?.split(&layouts)?;
            let flash = Flash::open(app, true).await;
            let copied = copy(&clipboard);
            let monitor = monitor_index(&monitors, flash.monitor());
            drop(flash);
            (frames.swap_remove(monitor).image, copied)
        }
        Mode::Window => {
            let captured = runtime()
                .spawn(async move { backend.capture_window().await })
                .await?;
            let image = match captured {
                Ok(image) => image,
                // Closing the window picker is an ordinary way to back out.
                Err(CaptureError::Cancelled) => return Ok(Outcome::Cancelled),
                Err(err) => return Err(err.into()),
            };
            (image, copy_through_flash(app, &clipboard).await)
        }
    };

    let png = runtime()
        .spawn_blocking(move || tidepool_core::output::encode_png(&image))
        .await??;
    let png = Arc::new(png);
    let not_copied = match copied {
        Ok(offer) => {
            offer.provide(png.clone(), app.hold());
            None
        }
        Err(reason) => Some(reason),
    };

    let path = save(png).await?;
    tracing::info!(path = %path.display(), copied = not_copied.is_none(), "saved the capture");
    Ok(Outcome::Saved { path, not_copied })
}

async fn capture_desktop(backend: PortalBackend) -> anyhow::Result<DesktopImage> {
    Ok(runtime()
        .spawn(async move { backend.capture_desktop().await })
        .await??)
}

/// Copies through a flash window, for captures that show no Tidepool window of their own.
async fn copy_through_flash(
    app: &adw::Application,
    clipboard: &Result<Clipboard, String>,
) -> Copied {
    let flash = Flash::open(app, false).await;
    let copied = copy(clipboard);
    drop(flash);
    copied
}

/// Puts a PNG on the clipboard. The encoded image is provided later.
fn copy(clipboard: &Result<Clipboard, String>) -> Copied {
    clipboard
        .as_ref()
        .map_err(Clone::clone)?
        .offer_png()
        .ok_or_else(|| "Tidepool's window didn't get keyboard focus in time".to_owned())
}

/// Shows the region selector and returns the selected image and its copy, or `None` if the user
/// cancelled.
async fn select_region(
    app: &adw::Application,
    monitors: &[gdk::Monitor],
    frames: Vec<MonitorImage>,
    capture_on: CaptureOn,
    clipboard: &Result<Clipboard, String>,
) -> Option<(RgbaImage, Copied)> {
    let frames = Rc::new(frames);
    let clipboard = clipboard.clone();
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
                // Runs while the selector still has focus.
                let picked = selection.and_then(|s| {
                    let image = frames[s.monitor].crop(s.rect)?;
                    Some((image, copy(&clipboard)))
                });
                let _ = selected.send(picked);
            }
        ),
    );
    selection.await.ok().flatten()
}

/// Wraps an image in a texture GTK can draw.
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

/// The index of `monitor` in `monitors`, or of the first monitor if it isn't known.
fn monitor_index(monitors: &[gdk::Monitor], monitor: Option<&gdk::Monitor>) -> usize {
    let index = monitor.and_then(|monitor| monitors.iter().position(|m| m == monitor));
    if index.is_none() && monitors.len() > 1 {
        tracing::warn!("couldn't tell which monitor is under the pointer; capturing the first");
    }
    index.unwrap_or(0)
}

async fn save(png: Arc<Vec<u8>>) -> anyhow::Result<PathBuf> {
    let dir = save_dir();
    let stem = glib::DateTime::now_local()?.format("Tidepool_%Y-%m-%d_%H-%M-%S")?;
    let path = runtime()
        .spawn_blocking(move || tidepool_core::output::save(&png, &dir, &stem, "png"))
        .await??;
    Ok(path)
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
            Ok(Outcome::Saved { path, not_copied }) => {
                cmdline.print_literal(&format!("{}\n", path.display()));
                if let Some(reason) = not_copied {
                    cmdline.printerr_literal(&format!(
                        "tidepool: the capture wasn't copied to the clipboard: {reason}\n"
                    ));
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
