//! Capture workflows: capture the desktop and keep the part the mode asks for, or capture a
//! window, then save it and copy it to the clipboard, or upload it and copy the link.
//!
//! Captures are named and saved as Preferences say. The clipboard always gets a PNG, whatever
//! format the capture is saved in (ADR-0012). Until workflows exist (ADR-0003), uploading is
//! chosen with `--upload`.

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
use tidepool_core::{
    file_name::{FileNameTemplate, LocalTime, NameContext},
    output::{self, ImageFormat},
    upload::Success,
};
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

impl Mode {
    /// What `{mode}` gives in a file name.
    fn name(self) -> &'static str {
        match self {
            Self::Region(_) => "region",
            Self::Desktop => "desktop",
            Self::Monitor => "monitor",
            Self::Window => "window",
        }
    }
}

/// What to do with a capture.
#[derive(Debug, Clone)]
pub struct Options {
    /// Upload it, and copy the link instead of the image.
    pub upload: bool,
    /// Show a desktop notification when it's done.
    pub notify: bool,
    /// Where to save it.
    pub save_folder: PathBuf,
    /// What to name it.
    pub file_name: FileNameTemplate,
    pub format: ImageFormat,
    /// From 1 to 100, for the lossy formats.
    pub quality: u8,
}

/// A capture encoded in the format it's saved in.
#[derive(Debug, Clone)]
struct Encoded {
    bytes: Arc<Vec<u8>>,
    format: ImageFormat,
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

    let stem = options.file_name.render(&NameContext {
        time: now()?,
        mode: mode.name(),
        width: image.width(),
        height: image.height(),
    });
    let image = Arc::new(image);
    // The clipboard's PNG is encoded alongside the saved image, unless that is a PNG.
    let (format, quality) = (options.format, options.quality);
    let encoding = runtime().spawn_blocking({
        let image = image.clone();
        move || output::encode(&image, format, quality)
    });
    let png_to_copy = (copied.is_some() && format != ImageFormat::Png).then(|| {
        let image = image.clone();
        runtime().spawn_blocking(move || output::encode_png(&image))
    });
    let (bytes, format) = encoding.await??;
    let encoded = Encoded {
        bytes: Arc::new(bytes),
        format,
    };
    let not_copied = match (copied, png_to_copy) {
        (None, _) => None,
        (Some(copied), Some(png)) => provide(copied, &Arc::new(png.await??), app),
        (Some(copied), None) => provide(copied, &encoded.bytes, app),
    };
    let path = save(&encoded, options.save_folder, stem).await?;
    tracing::info!(path = %path.display(), "saved the capture");
    if !options.upload {
        return Ok(Outcome::Saved { path, not_copied });
    }

    Ok(upload_and_copy(app, &clipboard, encoded, path, Some(image)).await)
}

/// The local time now, for a capture's name.
pub fn now() -> anyhow::Result<LocalTime> {
    let now = glib::DateTime::now_local()?;
    let field = |value: i32| u32::try_from(value).unwrap_or_default();
    Ok(LocalTime {
        year: now.year(),
        month: field(now.month()),
        day: field(now.day_of_month()),
        hour: field(now.hour()),
        minute: field(now.minute()),
        second: field(now.second()),
    })
}

/// Uploads a capture saved at `path` again, after an upload failed.
pub async fn retry_upload(app: &adw::Application, path: &Path) -> anyhow::Result<Outcome> {
    // Connected before any Tidepool window opens, so it sees the keyboard focus arrive.
    let clipboard = clipboard();
    let bytes = read_saved(path).await?;
    let encoded = Encoded {
        format: ImageFormat::of(&bytes).unwrap_or_default(),
        bytes,
    };
    Ok(upload_and_copy(app, &clipboard, encoded, path.to_owned(), None).await)
}

/// Copies a capture saved at `path`, after copying it the first time failed.
pub async fn copy_image(app: &adw::Application, path: &Path) -> Result<(), String> {
    let clipboard = clipboard();
    let png = async {
        let bytes = read_saved(path).await?;
        anyhow::Ok(Arc::new(
            runtime()
                .spawn_blocking(move || output::png_of(&bytes))
                .await??,
        ))
    }
    .await
    .map_err(|err| format!("{err:#}"))?;
    match provide(copy_through_flash(app, &clipboard).await, &png, app) {
        None => Ok(()),
        Some(reason) => Err(reason),
    }
}

async fn read_saved(path: &Path) -> anyhow::Result<Arc<Vec<u8>>> {
    let read_path = path.to_owned();
    let bytes = runtime()
        .spawn_blocking(move || std::fs::read(&read_path))
        .await?
        .with_context(|| format!("could not read {}", path.display()))?;
    Ok(Arc::new(bytes))
}

/// The PNG to copy for a capture, made from its image if that's still at hand.
async fn png_to_copy(
    encoded: &Encoded,
    image: Option<Arc<RgbaImage>>,
) -> anyhow::Result<Arc<Vec<u8>>> {
    if encoded.format == ImageFormat::Png {
        return Ok(encoded.bytes.clone());
    }
    let bytes = encoded.bytes.clone();
    let png = runtime()
        .spawn_blocking(move || match image {
            Some(image) => output::encode_png(&image),
            None => output::png_of(&bytes),
        })
        .await??;
    Ok(Arc::new(png))
}

/// Copies `text`, such as a link from a notification, through a flash window.
pub async fn copy_text(app: &adw::Application, text: &str) -> Result<(), String> {
    copy_text_through_flash(app, &clipboard(), text).await
}

fn clipboard() -> Result<Clipboard, String> {
    Clipboard::get().map_err(|err| format!("the clipboard is unavailable: {err:#}"))
}

/// Uploads the capture saved at `path` and copies the link or, if every upload fails, the image.
/// The image is copied as a PNG, made from `image` if it's given.
async fn upload_and_copy(
    app: &adw::Application,
    clipboard: &Result<Clipboard, String>,
    encoded: Encoded,
    path: PathBuf,
    image: Option<Arc<RgbaImage>>,
) -> Outcome {
    let file_name = path.file_name().map_or_else(
        || format!("capture.{}", encoded.format.extension()),
        |name| name.to_string_lossy().into_owned(),
    );
    let uploaded = upload::upload(encoded.bytes.clone(), file_name, encoded.format.mime()).await;
    match uploaded {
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
            let copied = copy_through_flash(app, clipboard).await;
            let not_copied = match png_to_copy(&encoded, image).await {
                Ok(png) => provide(copied, &png, app),
                Err(err) => Some(format!("{err:#}")),
            };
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

async fn save(encoded: &Encoded, dir: PathBuf, stem: String) -> anyhow::Result<PathBuf> {
    let bytes = encoded.bytes.clone();
    let extension = encoded.format.extension();
    let path = runtime()
        .spawn_blocking(move || output::save(&bytes, &dir, &stem, extension))
        .await??;
    Ok(path)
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
        let notify = options.notify;
        let result = capture(&app, mode, options).await;
        if notify {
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
