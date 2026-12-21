//! Running captures: capture the desktop and keep the part the mode asks for, or capture a window,
//! then save, copy and upload it as the workflow says (ADR-0014). Hotkeys, `tidepool run` and
//! `tidepool capture` all end up here.
//!
//! Captures are named and saved as Preferences say. The clipboard always gets a PNG, whatever
//! format the capture is saved in (ADR-0012). Each capture is added to the history, and its
//! upload recorded there (ADR-0013). A capture that isn't saved to the save folder keeps its image
//! with the history instead.

use std::{
    cell::Cell,
    path::{Path, PathBuf},
    rc::Rc,
    sync::Arc,
    time::Duration,
};

use anyhow::Context as _;
use gtk::{gdk, gio, glib, prelude::*};
use image::RgbaImage;
use tidepool_capture::{
    CaptureBackend, CaptureError, DesktopImage, MonitorImage, MonitorLayout, PortalBackend, Rect,
};
use tidepool_core::{
    config::General,
    file_name::{FileNameTemplate, LocalTime, NameContext},
    output::{self, ImageFormat},
    upload::{Deletion, Success},
    workflow::{CaptureMode, ToCopy, Workflow},
};
use tokio::sync::oneshot;

use crate::{
    clipboard::{Clipboard, Offer},
    config_file,
    flash::Flash,
    glib_text, history, host_paths, notify,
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
    /// `mode`, with a region waiting for Enter if `confirm`.
    pub fn new(mode: CaptureMode, confirm: bool) -> Self {
        match mode {
            CaptureMode::Region if confirm => Self::Region(CaptureOn::Enter),
            CaptureMode::Region => Self::Region(CaptureOn::Release),
            CaptureMode::Window => Self::Window,
            CaptureMode::Monitor => Self::Monitor,
            CaptureMode::Desktop => Self::Desktop,
        }
    }

    /// What `{mode}` gives in a file name.
    fn name(self) -> &'static str {
        match self {
            Self::Region(_) => CaptureMode::Region,
            Self::Desktop => CaptureMode::Desktop,
            Self::Monitor => CaptureMode::Monitor,
            Self::Window => CaptureMode::Window,
        }
        .name()
    }
}

/// What to capture and what to do with it.
#[derive(Debug, Clone)]
pub struct Options {
    pub mode: Mode,
    /// How long to wait first.
    pub delay: Duration,
    pub upload: bool,
    pub copy: ToCopy,
    pub notify: notify::When,
    /// Where to save it, or `None` to only keep it in the history.
    pub save_folder: Option<PathBuf>,
    /// What to name it.
    pub file_name: FileNameTemplate,
    pub format: ImageFormat,
    /// From 1 to 100, for the lossy formats.
    pub quality: u8,
}

impl Options {
    /// What `workflow` does, with the general settings for the rest.
    pub fn for_workflow(workflow: &Workflow, general: &General) -> Self {
        Self {
            mode: Mode::new(
                workflow.mode,
                workflow.confirm.unwrap_or(general.confirm_region),
            ),
            delay: Duration::from_secs(workflow.delay.into()),
            upload: workflow.upload,
            copy: workflow.copy,
            // A workflow run by a hotkey has nowhere else to say that something went wrong.
            notify: match (general.notifications, workflow.notify) {
                (false, _) => notify::When::Never,
                (true, true) => notify::When::Always,
                (true, false) => notify::When::Problems,
            },
            save_folder: workflow.save.then(|| config_file::save_folder(general)),
            file_name: general.file_name.clone(),
            format: general.format,
            quality: general.quality,
        }
    }

    /// What the workflow called `name` does, as the config is now.
    pub fn for_workflow_called(name: &str) -> anyhow::Result<Self> {
        let config = config_file::load()?;
        let workflow = config.workflow(name).with_context(|| {
            let names: Vec<&str> = config.workflows.iter().map(|w| w.name.as_str()).collect();
            match names.is_empty() {
                true => format!("there's no workflow called “{name}”; none are set up"),
                false => format!(
                    "there's no workflow called “{name}”; the workflows are: {}",
                    names.join(", ")
                ),
            }
        })?;
        Ok(Self::for_workflow(workflow, &config.general))
    }
}

thread_local! {
    static CAPTURING: Cell<bool> = const { Cell::new(false) };
}

/// Held while a capture is being taken, since there can only be one at a time. It's let go before
/// the capture is uploaded, so a slow upload doesn't hold up the next capture.
pub struct Capturing(());

impl Capturing {
    /// Starts a capture, unless one is being taken already.
    pub fn begin() -> Option<Self> {
        // Not `then_some`, which would make and drop a guard, ending the other capture's turn.
        (!CAPTURING.replace(true)).then(|| Self(()))
    }
}

impl Drop for Capturing {
    fn drop(&mut self) {
        CAPTURING.set(false);
    }
}

/// A capture encoded in the format it's saved in.
#[derive(Debug, Clone)]
struct Encoded {
    bytes: Arc<Vec<u8>>,
    format: ImageFormat,
}

/// A saved capture, to upload.
struct Saved {
    encoded: Encoded,
    path: PathBuf,
    /// The captured image, if it's still at hand, to copy if the upload fails.
    image: Option<Arc<RgbaImage>>,
    /// The capture in the history.
    entry: Option<i64>,
}

/// What a capture left on the clipboard.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Left {
    Image,
    Link,
    /// Nothing was meant to be copied.
    Nothing,
    /// It couldn't be copied, for this reason.
    Failed(String),
}

/// How a capture ended. Wherever a capture was taken, its image is at `path`.
#[derive(Debug)]
pub enum Outcome {
    Saved {
        path: PathBuf,
        left: Left,
    },
    Uploaded {
        path: PathBuf,
        success: Success,
        left: Left,
    },
    /// Every upload failed.
    UploadFailed {
        path: PathBuf,
        error: String,
        left: Left,
    },
    Cancelled,
}

/// What an upload does with the clipboard.
enum CopyAfter {
    /// Copy the link, or the image if every upload fails.
    LinkOrImage,
    /// Copy the link, and nothing if every upload fails.
    Link,
    /// Leave the clipboard as it is, with this on it.
    Leave(Left),
}

/// A copy made, or the reason it couldn't be.
type Copied = Result<Offer, String>;

/// Takes a capture and does what `options` say with it.
pub async fn capture(
    app: &adw::Application,
    options: Options,
    capturing: Capturing,
) -> anyhow::Result<Outcome> {
    if !options.delay.is_zero() {
        glib::timeout_future(options.delay).await;
    }
    let mode = options.mode;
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
    // window closes straight away. An upload's link is copied once it's done instead.
    let copy_image = options.copy == ToCopy::Image;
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
    drop(capturing);

    let taken = glib::DateTime::now_local()?;
    let stem = options.file_name.render(&NameContext {
        time: local_time(&taken),
        mode: mode.name(),
        width: image.width(),
        height: image.height(),
    });
    let image = Arc::new(image);
    let thumbnailing = runtime().spawn_blocking({
        let image = image.clone();
        move || output::thumbnail(&image)
    });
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
    let left = match (copied, png_to_copy) {
        (None, _) => Left::Nothing,
        (Some(copied), Some(png)) => provide(copied, &Arc::new(png.await??), app),
        (Some(copied), None) => provide(copied, &encoded.bytes, app),
    };
    let path = save(&encoded, options.save_folder, stem).await?;
    tracing::info!(path = %host_paths::find(&path).await.display(), "saved the capture");
    let thumbnail = async { anyhow::Ok(thumbnailing.await??) }
        .await
        .inspect_err(|err| tracing::warn!("could not make a thumbnail for the history: {err:#}"))
        .ok();
    let entry = history::add(history::Captured {
        taken_at: taken.to_unix(),
        mode: mode.name(),
        width: image.width(),
        height: image.height(),
        path: path.clone(),
        thumbnail,
    })
    .await;
    if !options.upload {
        return Ok(Outcome::Saved { path, left });
    }

    let saved = Saved {
        encoded,
        path,
        image: Some(image),
        entry,
    };
    let copy = match options.copy {
        ToCopy::Link => CopyAfter::LinkOrImage,
        ToCopy::Image | ToCopy::Nothing => CopyAfter::Leave(left),
    };
    Ok(upload_and_copy(app, &clipboard, saved, copy).await)
}

/// The local time now, for a capture's name.
pub fn now() -> anyhow::Result<LocalTime> {
    Ok(local_time(&glib::DateTime::now_local()?))
}

fn local_time(time: &glib::DateTime) -> LocalTime {
    let field = |value: i32| u32::try_from(value).unwrap_or_default();
    LocalTime {
        year: time.year(),
        month: field(time.month()),
        day: field(time.day_of_month()),
        hour: field(time.hour()),
        minute: field(time.minute()),
        second: field(time.second()),
    }
}

/// Uploads a capture saved at `path` again and copies its link. `entry` is the capture in the
/// history, or `None` for the newest one saved at `path`. If the upload fails and
/// `copy_image_on_failure`, the image is copied instead.
pub async fn upload_saved(
    app: &adw::Application,
    path: &Path,
    entry: Option<i64>,
    copy_image_on_failure: bool,
) -> anyhow::Result<Outcome> {
    // Connected before any Tidepool window opens, so it sees the keyboard focus arrive.
    let clipboard = clipboard();
    let bytes = read_saved(path).await?;
    let entry = match entry {
        Some(entry) => Some(entry),
        None => history::latest_at(path).await,
    };
    let saved = Saved {
        encoded: Encoded {
            format: ImageFormat::of(&bytes).unwrap_or_default(),
            bytes,
        },
        path: path.to_owned(),
        image: None,
        entry,
    };
    let copy = match copy_image_on_failure {
        true => CopyAfter::LinkOrImage,
        false => CopyAfter::Link,
    };
    Ok(upload_and_copy(app, &clipboard, saved, copy).await)
}

/// Copies a capture saved at `path`, after copying it the first time failed.
pub async fn copy_image(app: &adw::Application, path: &Path) -> Result<(), String> {
    let clipboard = clipboard();
    let png = saved_png(path).await.map_err(|err| format!("{err:#}"))?;
    match provide(copy_through_flash(app, &clipboard).await, &png, app) {
        Left::Failed(reason) => Err(reason),
        _ => Ok(()),
    }
}

/// The capture saved at `path`, as a PNG to copy.
pub async fn saved_png(path: &Path) -> anyhow::Result<Arc<Vec<u8>>> {
    let bytes = read_saved(path).await?;
    Ok(Arc::new(
        runtime()
            .spawn_blocking(move || output::png_of(&bytes))
            .await??,
    ))
}

/// Copies a PNG from a Tidepool window, which can copy straight away while it has focus. If it
/// doesn't, such as just after a menu closed, a flash window copies instead.
pub async fn copy_png_from_window(
    app: &adw::Application,
    png: &Arc<Vec<u8>>,
) -> Result<(), String> {
    let clipboard = clipboard();
    let copied = match copy(&clipboard) {
        Ok(offer) => Ok(offer),
        Err(_) => copy_through_flash(app, &clipboard).await,
    };
    match provide(copied, png, app) {
        Left::Failed(reason) => Err(reason),
        _ => Ok(()),
    }
}

/// Copies `text` from a Tidepool window, as [`copy_png_from_window`] copies an image.
pub async fn copy_text_from_window(app: &adw::Application, text: &str) -> Result<(), String> {
    let clipboard = clipboard();
    if let Ok(connected) = &clipboard
        && connected.copy_text(text, app.hold())
    {
        return Ok(());
    }
    copy_text_through_flash(app, &clipboard, text).await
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

/// Uploads a saved capture, records how it went in the history, and copies what `copy` says to. An
/// image is copied as a PNG, made from the captured image if that's at hand.
async fn upload_and_copy(
    app: &adw::Application,
    clipboard: &Result<Clipboard, String>,
    saved: Saved,
    copy: CopyAfter,
) -> Outcome {
    let Saved {
        encoded,
        path,
        image,
        entry,
    } = saved;
    let file_name = path.file_name().map_or_else(
        || format!("capture.{}", encoded.format.extension()),
        |name| name.to_string_lossy().into_owned(),
    );
    let uploaded = upload::upload(encoded.bytes.clone(), file_name, encoded.format.mime())
        .await
        .map_err(|err| format!("{err:#}"));
    if let Some(entry) = entry {
        history::record_upload(entry, uploaded.as_ref().map_err(String::as_str)).await;
    }
    match uploaded {
        Ok(success) => {
            let left = match copy {
                CopyAfter::Leave(left) => left,
                CopyAfter::LinkOrImage | CopyAfter::Link => {
                    match copy_text_through_flash(app, clipboard, &success.uploaded.url).await {
                        Ok(()) => Left::Link,
                        Err(reason) => Left::Failed(reason),
                    }
                }
            };
            Outcome::Uploaded {
                path,
                success,
                left,
            }
        }
        Err(error) => {
            let left = match copy {
                CopyAfter::Leave(left) => left,
                CopyAfter::Link => Left::Nothing,
                // The capture still ends up on the clipboard, as an image. The PNG is made before
                // the clipboard is claimed, so a paste never waits for one that can't be made.
                CopyAfter::LinkOrImage => match png_to_copy(&encoded, image).await {
                    Ok(png) => provide(copy_through_flash(app, clipboard).await, &png, app),
                    Err(err) => Left::Failed(format!("{err:#}")),
                },
            };
            Outcome::UploadFailed { path, error, left }
        }
    }
}

/// Hands the encoded image to the copy made for it, if there is one.
fn provide(copied: Copied, png: &Arc<Vec<u8>>, app: &adw::Application) -> Left {
    match copied {
        Ok(offer) => {
            offer.provide(png.clone(), app.hold());
            Left::Image
        }
        Err(reason) => Left::Failed(reason),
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

/// Saves a capture to `folder`, or with the history if there's none.
async fn save(encoded: &Encoded, folder: Option<PathBuf>, stem: String) -> anyhow::Result<PathBuf> {
    let bytes = encoded.bytes.clone();
    let extension = encoded.format.extension();
    runtime()
        .spawn_blocking(move || {
            let folder = match folder {
                Some(folder) => folder,
                None => history::create_captures_folder()?,
            };
            Ok(output::save(&bytes, &folder, &stem, extension)?)
        })
        .await?
}

/// Runs the workflow called `name` for its hotkey or the tray's menu, waiting at least `wait`
/// before capturing. A notification says how it went, if the workflow shows one or something goes
/// wrong.
pub fn run_in_background(app: &adw::Application, name: &str, wait: Duration) {
    let Some(capturing) = Capturing::begin() else {
        tracing::info!(
            name,
            "a capture is already in progress, so the workflow isn't run"
        );
        return;
    };
    let options = Options::for_workflow_called(name).map(|options| Options {
        delay: options.delay.max(wait),
        ..options
    });
    let when = match &options {
        Ok(options) => options.notify,
        Err(_) => notify::When::Problems,
    };
    let app = app.clone();
    let hold = app.hold();
    let name = name.to_owned();
    glib::spawn_future_local(async move {
        let _hold = hold;
        let result = match options {
            Ok(options) => capture(&app, options, capturing).await,
            Err(err) => Err(err),
        };
        if let Err(err) = &result {
            tracing::warn!(name, "the workflow failed: {err:#}");
        }
        notify::outcome(&app, &result, when);
    });
}

/// Runs a capture for a command line, reporting the result to it.
pub fn run_for_command_line(
    app: &adw::Application,
    cmdline: &gio::ApplicationCommandLine,
    options: Options,
    capturing: Capturing,
    on_finished: impl FnOnce(u8) + 'static,
) {
    let app = app.clone();
    let cmdline = cmdline.clone();
    // Keep running while the portal captures, before any window exists. Taken before spawning:
    // GLib exits as soon as the command-line handler returns if nothing holds the app.
    let hold = app.hold();
    glib::spawn_future_local(async move {
        let _hold = hold;
        let report_copy = |left: Left| {
            if let Left::Failed(reason) = left {
                cmdline.printerr_literal(&glib_text(&format!(
                    "tidepool: nothing was copied to the clipboard: {reason}\n"
                )));
            }
        };
        let when = options.notify;
        let result = capture(&app, options, capturing).await;
        notify::outcome(&app, &result, when);
        let status: u8 = match result {
            Ok(Outcome::Saved { path, left }) => {
                let shown = host_paths::find(&path).await;
                cmdline.print_literal(&glib_text(&format!("{}\n", shown.display())));
                report_copy(left);
                0
            }
            Ok(Outcome::Uploaded {
                path,
                success,
                left,
            }) => {
                // Only the link goes to standard output, so scripts can use it directly.
                cmdline.print_literal(&format!("{}\n", success.uploaded.url));
                let shown = host_paths::find(&path).await;
                tracing::info!(uploader = success.uploader, path = %shown.display(), "uploaded");
                match &success.uploaded.deletion {
                    Some(Deletion::Link(link)) => {
                        cmdline.printerr_literal(&format!("tidepool: delete it with {link}\n"));
                    }
                    Some(Deletion::Object { .. }) => cmdline
                        .printerr_literal("tidepool: delete it from Tidepool's history window\n"),
                    None => {}
                }
                report_copy(left);
                0
            }
            Ok(Outcome::UploadFailed { path, error, left }) => {
                let shown = host_paths::find(&path).await;
                cmdline.print_literal(&glib_text(&format!("{}\n", shown.display())));
                let fallback = match left {
                    Left::Image => "; the image was copied",
                    _ => "",
                };
                cmdline.printerr_literal(&glib_text(&format!(
                    "tidepool: the upload failed{fallback}: {error}\n"
                )));
                report_copy(left);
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
