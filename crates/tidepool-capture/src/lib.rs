//! Wayland capture backends for Tidepool, and the geometry for turning a capture into the images
//! the region selector shows.
//!
//! See `docs/adr/0001-wayland-only-capture-backends.md` for the backends and the order they are
//! tried in, and `docs/adr/0004-frozen-frame-region-selection.md` for how captures are split
//! across monitors.

mod desktop;
pub mod frame;
pub mod geometry;
mod portal;
pub mod stream;
pub mod window;

use std::{future::Future, path::PathBuf, time::Duration};

pub use desktop::{DesktopImage, MonitorImage, MonitorLayout, SplitError};
pub use geometry::{PixelRect, Point, Rect};
use image::RgbaImage;
pub use portal::PortalBackend;

/// A way of capturing the screen.
pub trait CaptureBackend {
    /// A short name for logs and diagnostics.
    fn name(&self) -> &'static str;

    /// Captures every monitor as a single image covering the whole desktop.
    fn capture_desktop(&self) -> impl Future<Output = Result<DesktopImage, CaptureError>> + Send;

    /// Captures a single window. With the portal backend, the user picks it in the desktop's own
    /// window picker.
    fn capture_window(&self) -> impl Future<Output = Result<RgbaImage, CaptureError>> + Send;
}

#[derive(Debug, thiserror::Error)]
pub enum CaptureError {
    #[error("the capture was cancelled")]
    Cancelled,
    #[error("the desktop portal failed: {0}")]
    Portal(#[source] ashpd::Error),
    #[error("the portal returned {0}, which is not a local file")]
    NotAFile(String),
    #[error("could not read the capture at {path}: {source}")]
    Read {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("could not decode the capture: {0}")]
    Decode(#[from] image::ImageError),
    #[error("this desktop's portal can't share single windows")]
    WindowsUnsupported,
    #[error("the portal didn't share a window")]
    NothingShared,
    #[error("PipeWire failed: {0}")]
    PipeWire(#[from] pipewire::Error),
    #[error("the screencast stream failed: {0}")]
    Stream(String),
    #[error("the screencast stream uses the {0} pixel format, which Tidepool can't read")]
    PixelFormat(String),
    #[error("the screencast stream sent no picture within {0:?}")]
    NoFrame(Duration),
    #[error("the screencast stream sent a picture Tidepool couldn't read")]
    BadFrame,
}
