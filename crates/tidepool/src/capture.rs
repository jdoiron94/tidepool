//! Capture workflows: capture the desktop and keep the part the mode asks for, or capture a
//! window, then save it as a PNG and copy it to the clipboard, or upload it and copy the link.
//!
//! Until workflows and settings exist (ADR-0003), every capture is saved to `~/Pictures/Tidepool`,
//! and uploading is chosen with `--upload`.

use std::{
    path::{Path, PathBuf},
    rc::Rc,
    sync::Arc,
};

use anyhow::Context as _;
use gtk::{gdk, gio, glib, prelude::*};
use image::RgbaImage;
use tidepool_capture::{
    CaptureBackend, CaptureError, DesktopImage, MonitorImage, MonitorLayout, PortalBackend, Rect,
};
use tidepool_core::upload::Success;
use tokio::sync::oneshot;

use crate::{
    clipboard::{Clipboard, Offer},
    flash::Flash,
    glib_text, notify,
    runtime::runtime,
    selector::{self, CaptureOn},
    upload,
};

const NO_FOCUS: &str = "Tidepool's window didn't get keyboard focus in time";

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

/// What to do with a capture besides saving it.
#[derive(Debug, Clone, Copy, Default)]
pub struct Options {
    /// Upload it, and copy the link instead of the image.
    pub upload: bool,
    /// Show a desktop notification when it's done.
    pub notify: bool,
}

/// How a capture ended. Wherever a capture was taken, it was saved at `path`, and `not_copied`
/// says why nothing is on the clipboard, if nothing is.
#[derive(Debug)]
pub enum Outcome {
    /// The image was copied.
    Saved {
        path: PathBuf,
        not_copied: Option<String>,
    },
    /// The capture was uploaded and its link copied.
    Uploaded {
        path: PathBuf,
        success: Success,
        not_copied: Option<String>,
    },
    /// Every upload failed, so the image was copied instead.
    UploadFailed {
        path: PathBuf,
        error: String,
        not_copied: Option<String>,
    },
    Cancelled,
}

/// A copy made, or the reason it couldn't be.
type Copied = Result<Offer, String>;

pub async fn capture(
    app: &adw::Application,
    mode: Mode,
    options: Options,
) -> anyhow::Result<Outcome> {
    let display = gdk::Display::default().context("there is no display to capture")?;
    let monitors = monitors(&display);
    anyhow::ensure!(!monitors.is_empty(), "no monitors are connected");
    let layouts: Vec<MonitorLayout> = monitors.iter().enumerate().map(layout).collect();
    // Connected before any Tidepool window opens, so it sees the keyboard focus arrive.
    let clipboard = clipboard();

    let backend = PortalBackend::new();
    tracing::debug!(backend = backend.name(), ?mode, ?layouts, "capturing");

    // Everything is captured before any Tidepool window opens, so the user's windows are shown as
    // they were, still focused. The copy is made while a Tidepool window has focus, and that
    // window closes straight away. An upload copies its link once it's done instead.
    let copy_image = !options.upload;
    let (image, copied) = match mode {
        Mode::Region(capture_on) => {
            let frames = capture_desktop(backend).await?.split(&layouts)?;
            match select_region(app, &monitors, frames, capture_on, &clipboard, copy_image).await {
                Some(selected) => selected,
                None => return Ok(Outcome::Cancelled),
            }
        }
        Mode::Desktop => {
            let desktop = capture_desktop(backend).await?;
            let copied = match copy_image {
                true => Some(copy_through_flash(app, &clipboard).await),
                false => None,
            };
            (desktop.image, copied)
        }
        Mode::Monitor => {
            let mut frames = capture_desktop(backend).await?.split(&layouts)?;
            // Opened even without a copy to make: it tells which monitor the pointer is on.
            let flash = Flash::open(app, true).await;
            let copied = copy_image.then(|| copy(&clipboard));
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
            let copied = match copy_image {
                true => Some(copy_through_flash(app, &clipboard).await),
                false => None,
            };
            (image, copied)
        }
    };

    let png = runtime()
        .spawn_blocking(move || tidepool_core::output::encode_png(&image))
        .await??;
    let png = Arc::new(png);
    let not_copied = copied.and_then(|copied| provide(copied, &png, app));
    let path = save(png.clone()).await?;
    tracing::info!(path = %path.display(), "saved the capture");
    if !options.upload {
        return Ok(Outcome::Saved { path, not_copied });
    }

    Ok(upload_and_copy(app, &clipboard, png, path).await)
}

/// Uploads the PNG of a capture saved at `path` again, after an upload failed.
pub async fn retry_upload(app: &adw::Application, path: &Path) -> anyhow::Result<Outcome> {
    // Connected before any Tidepool window opens, so it sees the keyboard focus arrive.
    let clipboard = clipboard();
    let png = read_saved(path).await?;
    Ok(upload_and_copy(app, &clipboard, png, path.to_owned()).await)
}

/// Copies the PNG of a capture saved at `path`, after copying it the first time failed.
pub async fn copy_image(app: &adw::Application, path: &Path) -> Result<(), String> {
    let clipboard = clipboard();
    let png = read_saved(path).await.map_err(|err| format!("{err:#}"))?;
    match provide(copy_through_flash(app, &clipboard).await, &png, app) {
        None => Ok(()),
        Some(reason) => Err(reason),
    }
}

async fn read_saved(path: &Path) -> anyhow::Result<Arc<Vec<u8>>> {
    let read_path = path.to_owned();
    let png = runtime()
        .spawn_blocking(move || std::fs::read(&read_path))
        .await?
        .with_context(|| format!("could not read {}", path.display()))?;
    Ok(Arc::new(png))
}

/// Copies `text`, such as a link from a notification, through a flash window.
pub async fn copy_text(app: &adw::Application, text: &str) -> Result<(), String> {
    copy_text_through_flash(app, &clipboard(), text).await
}

fn clipboard() -> Result<Clipboard, String> {
    Clipboard::get().map_err(|err| format!("the clipboard is unavailable: {err:#}"))
}

/// Uploads the PNG saved at `path` and copies the link or, if every upload fails, the image.
async fn upload_and_copy(
    app: &adw::Application,
    clipboard: &Result<Clipboard, String>,
    png: Arc<Vec<u8>>,
    path: PathBuf,
) -> Outcome {
    let file_name = path.file_name().map_or_else(
        || "capture.png".to_owned(),
        |name| name.to_string_lossy().into_owned(),
    );
    match upload::upload(png.clone(), file_name).await {
        Ok(success) => {
            let not_copied = copy_text_through_flash(app, clipboard, &success.uploaded.url)
                .await
                .err();
            Outcome::Uploaded {
                path,
                success,
                not_copied,
            }
        }
        Err(err) => {
            // The capture still ends up on the clipboard, as an image.
            let not_copied = provide(copy_through_flash(app, clipboard).await, &png, app);
            Outcome::UploadFailed {
                path,
                error: format!("{err:#}"),
                not_copied,
            }
        }
    }
}

/// Hands the encoded image to the copy made for it, or returns why there's none.
fn provide(copied: Copied, png: &Arc<Vec<u8>>, app: &adw::Application) -> Option<String> {
    match copied {
        Ok(offer) => {
            offer.provide(png.clone(), app.hold());
            None
        }
        Err(reason) => Some(reason),
    }
}

/// Copies `text` through a flash window.
async fn copy_text_through_flash(
    app: &adw::Application,
    clipboard: &Result<Clipboard, String>,
    text: &str,
) -> Result<(), String> {
    let clipboard = clipboard.as_ref().map_err(Clone::clone)?;
    let flash = Flash::open(app, false).await;
    let copied = clipboard.copy_text(text, app.hold());
    drop(flash);
    copied.then_some(()).ok_or_else(|| NO_FOCUS.to_owned())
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
        .ok_or_else(|| NO_FOCUS.to_owned())
}

/// Shows the region selector and returns the selected image, and its copy if `copy_image`, or
/// `None` if the user cancelled.
async fn select_region(
    app: &adw::Application,
    monitors: &[gdk::Monitor],
    frames: Vec<MonitorImage>,
    capture_on: CaptureOn,
    clipboard: &Result<Clipboard, String>,
    copy_image: bool,
) -> Option<(RgbaImage, Option<Copied>)> {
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
                    Some((image, copy_image.then(|| copy(&clipboard))))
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
    options: Options,
    on_finished: impl FnOnce(u8) + 'static,
) {
    let app = app.clone();
    let cmdline = cmdline.clone();
    // Keep running while the portal captures, before any window exists. Taken before spawning:
    // GLib exits as soon as the command-line handler returns if nothing holds the app.
    let hold = app.hold();
    glib::spawn_future_local(async move {
        let _hold = hold;
        let not_copied = |reason: Option<String>| {
            if let Some(reason) = reason {
                cmdline.printerr_literal(&glib_text(&format!(
                    "tidepool: nothing was copied to the clipboard: {reason}\n"
                )));
            }
        };
        let result = capture(&app, mode, options).await;
        if options.notify {
            notify::outcome(&app, &result);
        }
        let status: u8 = match result {
            Ok(Outcome::Saved {
                path,
                not_copied: reason,
            }) => {
                cmdline.print_literal(&glib_text(&format!("{}\n", path.display())));
                not_copied(reason);
                0
            }
            Ok(Outcome::Uploaded {
                path,
                success,
                not_copied: reason,
            }) => {
                // Only the link goes to standard output, so scripts can use it directly.
                cmdline.print_literal(&format!("{}\n", success.uploaded.url));
                tracing::info!(uploader = success.uploader, path = %path.display(), "uploaded");
                if let Some(deletion) = &success.uploaded.deletion_url {
                    cmdline.printerr_literal(&format!("tidepool: delete it with {deletion}\n"));
                }
                not_copied(reason);
                0
            }
            Ok(Outcome::UploadFailed {
                path,
                error,
                not_copied: reason,
            }) => {
                cmdline.print_literal(&glib_text(&format!("{}\n", path.display())));
                let fallback = match reason {
                    None => "; the image was copied instead",
                    Some(_) => "",
                };
                cmdline.printerr_literal(&glib_text(&format!(
                    "tidepool: the upload failed{fallback}: {error}\n"
                )));
                not_copied(reason);
                1
            }
            Ok(Outcome::Cancelled) => {
                cmdline.printerr_literal("tidepool: capture cancelled\n");
                1
            }
            Err(err) => {
                tracing::debug!("capture failed: {err:?}");
                cmdline.printerr_literal(&glib_text(&format!("tidepool: {err:#}\n")));
                1
            }
        };
        cmdline.set_exit_code(glib::ExitCode::from(status));
        cmdline.done();
        on_finished(status);
    });
}
