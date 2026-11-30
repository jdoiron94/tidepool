//! Capture through xdg-desktop-portal: the Screenshot interface for the desktop, and the
//! ScreenCast interface for single windows.
//!
//! These are the only capture methods GNOME offers third-party apps, and the fallback on every
//! other desktop (ADR-0001).
//!
//! - A non-interactive Screenshot request captures every monitor into one image file, which is
//!   read back, decoded and removed. On GNOME 50 the portal answers in about 0.7 seconds and
//!   always writes to `~/Pictures/Screenshot.png`.
//! - For a window, the portal shows the desktop's window picker and shares the chosen window as a
//!   PipeWire stream. Tidepool reads one frame from it and ends the session.

use std::{path::PathBuf, time::Duration, time::Instant};

use ashpd::desktop::{
    PersistMode, ResponseError, Session,
    screencast::{CursorMode, Screencast, SelectSourcesOptions, SourceType},
    screenshot::Screenshot,
};
use image::{ImageFormat, RgbaImage};

use crate::{CaptureBackend, CaptureError, DesktopImage, stream, window};

/// How long a shared window has to send its first frame.
const FRAME_TIMEOUT: Duration = Duration::from_secs(5);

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

    async fn capture_window(&self) -> Result<RgbaImage, CaptureError> {
        let proxy = Screencast::new().await.map_err(portal_error)?;
        let sources = proxy.available_source_types().await.map_err(portal_error)?;
        if !sources.contains(SourceType::WINDOW) {
            return Err(CaptureError::WindowsUnsupported);
        }
        let session = proxy
            .create_session(Default::default())
            .await
            .map_err(portal_error)?;
        let image = share_window(&proxy, &session).await;
        // Ends the screencast, which also removes GNOME's screen-sharing indicator.
        if let Err(err) = session.close().await {
            tracing::debug!(%err, "could not close the screencast session");
        }
        image
    }
}

/// Lets the user pick a window and reads one frame of it.
async fn share_window(
    proxy: &Screencast,
    session: &Session<Screencast>,
) -> Result<RgbaImage, CaptureError> {
    proxy
        .select_sources(
            session,
            SelectSourcesOptions::default()
                .set_sources(SourceType::WINDOW)
                .set_multiple(false)
                .set_cursor_mode(CursorMode::HIDDEN)
                .set_persist_mode(PersistMode::DoNot),
        )
        .await
        .and_then(|request| request.response())
        .map_err(portal_error)?;
    let streams = proxy
        .start(session, None, Default::default())
        .await
        .and_then(|request| request.response())
        .map_err(portal_error)?;
    let shared = streams
        .streams()
        .first()
        .ok_or(CaptureError::NothingShared)?;
    let node_id = shared.pipe_wire_node_id();
    tracing::debug!(node_id, size = ?shared.size(), "the portal shared a window");

    let remote = proxy
        .open_pipe_wire_remote(session, Default::default())
        .await
        .map_err(portal_error)?;
    let started = Instant::now();
    let read =
        tokio::task::spawn_blocking(move || stream::read_frame(remote, node_id, FRAME_TIMEOUT));
    let image = match read.await {
        Ok(image) => image?,
        Err(err) => std::panic::resume_unwind(err.into_panic()),
    };
    tracing::debug!(
        width = image.width(),
        height = image.height(),
        elapsed = ?started.elapsed(),
        "read the window's frame"
    );
    Ok(window::without_shadow(image))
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
