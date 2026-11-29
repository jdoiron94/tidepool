//! The region capture workflow: capture the desktop, let the user select an area over the frozen
//! frame, copy the selection to the clipboard and save it as a PNG.
//!
//! Until workflows and settings exist (ADR-0003), every region capture is copied and saved to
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
    runtime::runtime,
    selector::{self, CaptureOn},
};

#[derive(Debug)]
pub enum Outcome {
    /// The selection was copied to the clipboard and saved at this path.
    Saved(PathBuf),
    Cancelled,
}

pub async fn region(app: &adw::Application, capture_on: CaptureOn) -> anyhow::Result<Outcome> {
    let display = gdk::Display::default().context("there is no display to capture")?;
    let monitors = monitors(&display);
    anyhow::ensure!(!monitors.is_empty(), "no monitors are connected");
    let layouts: Vec<MonitorLayout> = monitors.iter().enumerate().map(layout).collect();

    let backend = PortalBackend::new();
    tracing::debug!(backend = backend.name(), ?layouts, "capturing the desktop");
    let frames = runtime()
        .spawn(async move {
            let desktop = backend.capture_desktop().await?;
            anyhow::Ok(desktop.split(&layouts)?)
        })
        .await??;
    let frames = Rc::new(frames);

    let (selected, selection) = oneshot::channel();
    let clipboard = display.clipboard();
    selector::show(
        app,
        &monitors,
        &frames,
        capture_on,
        glib::clone!(
            #[strong]
            frames,
            #[strong]
            clipboard,
            move |selection| {
                let image =
                    selection.and_then(|s| copy_selection(&clipboard, &frames[s.monitor], s.rect));
                let _ = selected.send(image);
            }
        ),
    );
    let Some(image) = selection.await.ok().flatten() else {
        return Ok(Outcome::Cancelled);
    };
    keep_serving_clipboard(app, &clipboard);

    let dir = save_dir();
    let stem = glib::DateTime::now_local()?.format("Tidepool_%Y-%m-%d_%H-%M-%S")?;
    let path = runtime()
        .spawn_blocking(move || tidepool_core::output::save_png(&image, &dir, &stem))
        .await??;
    tracing::info!(path = %path.display(), "saved the capture and copied it to the clipboard");
    Ok(Outcome::Saved(path))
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

/// Runs a region capture for a command line, reporting the result to it.
pub fn run_for_command_line(
    app: &adw::Application,
    cmdline: &gio::ApplicationCommandLine,
    capture_on: CaptureOn,
    on_finished: impl FnOnce(u8) + 'static,
) {
    let app = app.clone();
    let cmdline = cmdline.clone();
    // Keep running while the portal captures, before any window exists. Taken before spawning:
    // GLib exits as soon as the command-line handler returns if nothing holds the app.
    let hold = app.hold();
    glib::spawn_future_local(async move {
        let _hold = hold;
        let status: u8 = match region(&app, capture_on).await {
            Ok(Outcome::Saved(path)) => {
                cmdline.print_literal(&format!("{}\n", path.display()));
                0
            }
            Ok(Outcome::Cancelled) => {
                cmdline.printerr_literal("tidepool: capture cancelled\n");
                1
            }
            Err(err) => {
                tracing::debug!("region capture failed: {err:?}");
                cmdline.printerr_literal(&format!("tidepool: {err:#}\n"));
                1
            }
        };
        cmdline.set_exit_code(glib::ExitCode::from(status));
        cmdline.done();
        on_finished(status);
    });
}
