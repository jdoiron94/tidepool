//! Wayland capture backends for Tidepool, and the geometry for turning a capture into the images
//! the region selector shows.
//!
//! See `docs/adr/0001-wayland-only-capture-backends.md` for the backends and the order they are
//! tried in, and `docs/adr/0004-frozen-frame-region-selection.md` for how captures are split
//! across monitors.

mod desktop;
pub mod geometry;
mod portal;

use std::{future::Future, path::PathBuf};

pub use desktop::{DesktopImage, MonitorImage, MonitorLayout, SplitError};
pub use geometry::{PixelRect, Point, Rect};
pub use portal::PortalBackend;

/// A way of capturing the screen.
pub trait CaptureBackend {
    /// A short name for logs and diagnostics.
    fn name(&self) -> &'static str;

    /// Captures every monitor as a single image covering the whole desktop.
    fn capture_desktop(&self) -> impl Future<Output = Result<DesktopImage, CaptureError>> + Send;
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
}
