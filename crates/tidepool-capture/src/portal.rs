//! Desktop capture through the xdg-desktop-portal Screenshot interface.
//!
//! This is the only capture method GNOME offers third-party apps, and the fallback on every other
//! desktop (ADR-0001). A non-interactive request captures every monitor into one image file, which
//! is read back, decoded and removed. On GNOME 50 the portal answers in about 0.7 seconds and
//! always writes to `~/Pictures/Screenshot.png`.

use std::{path::PathBuf, time::Instant};

use ashpd::desktop::{ResponseError, screenshot::Screenshot};
use image::ImageFormat;

use crate::{CaptureBackend, CaptureError, DesktopImage};

/// Captures through the desktop portal's Screenshot interface.
#[derive(Debug, Default, Clone, Copy)]
pub struct PortalBackend;

impl PortalBackend {
    pub fn new() -> Self {
        Self
    }
}

impl CaptureBackend for PortalBackend {
    fn name(&self) -> &'static str {
        "xdg-desktop-portal"
    }

    async fn capture_desktop(&self) -> Result<DesktopImage, CaptureError> {
        let started = Instant::now();
        let screenshot = Screenshot::request()
            .interactive(false)
            .modal(false)
            .send()
            .await
            .and_then(|request| request.response())
            .map_err(portal_error)?;

        let path = file_path(screenshot.uri().as_str())?;
        tracing::debug!(path = %path.display(), elapsed = ?started.elapsed(), "portal saved the capture");

        let bytes = std::fs::read(&path).map_err(|source| CaptureError::Read {
            path: path.clone(),
            source,
        })?;
        // The file is only a hand-off from the portal. GNOME writes it to a fixed path in the
        // user's Pictures folder, so leaving it would clutter that folder.
        if let Err(err) = std::fs::remove_file(&path) {
            tracing::warn!(path = %path.display(), %err, "could not remove the portal's capture file");
        }
        let image = image::load_from_memory_with_format(&bytes, ImageFormat::Png)?.into_rgba8();
        tracing::debug!(
            width = image.width(),
            height = image.height(),
            elapsed = ?started.elapsed(),
            "decoded the portal capture"
        );
        Ok(DesktopImage::new(image))
    }
}

fn portal_error(err: ashpd::Error) -> CaptureError {
    match err {
        ashpd::Error::Response(ResponseError::Cancelled) => CaptureError::Cancelled,
        other => CaptureError::Portal(other),
    }
}

/// Converts the `file://` URI the portal returns into a local path.
fn file_path(uri: &str) -> Result<PathBuf, CaptureError> {
    url::Url::parse(uri)
        .ok()
        .filter(|url| url.scheme() == "file")
        .and_then(|url| url.to_file_path().ok())
        .ok_or_else(|| CaptureError::NotAFile(uri.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_uris_are_decoded_to_paths() {
        assert_eq!(
            file_path("file:///home/me/Pictures/Screenshot%20From%202026-11-29.png").unwrap(),
            PathBuf::from("/home/me/Pictures/Screenshot From 2026-11-29.png")
        );
    }

    #[test]
    fn non_file_uris_are_rejected() {
        assert!(matches!(
            file_path("https://example.com/shot.png"),
            Err(CaptureError::NotAFile(_))
        ));
        assert!(matches!(
            file_path("not a uri"),
            Err(CaptureError::NotAFile(_))
        ));
    }
}
