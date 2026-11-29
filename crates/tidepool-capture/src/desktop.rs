//! A capture of the whole desktop, and its division into one image per monitor.
//!
//! Some backends, such as the desktop portal on GNOME, return a single image covering every
//! monitor. The region selector shows one frozen image per monitor (ADR-0004), so the desktop
//! image is split using the monitor layout the UI toolkit reports.

use image::{RgbaImage, imageops};

use crate::geometry::{PixelRect, Rect};

/// Where a monitor sits on the desktop, in logical coordinates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MonitorLayout {
    /// The connector name, such as `DP-1`, used to match images back to monitors.
    pub connector: String,
    pub logical: Rect,
}

/// A captured image covering every monitor, in physical pixels.
#[derive(Debug, Clone)]
pub struct DesktopImage {
    pub image: RgbaImage,
}

/// The part of a desktop capture shown on one monitor.
#[derive(Debug, Clone)]
pub struct MonitorImage {
    pub connector: String,
    pub logical: Rect,
    pub image: RgbaImage,
}

#[derive(Debug, thiserror::Error, PartialEq)]
pub enum SplitError {
    #[error("no monitors to split the desktop capture across")]
    NoMonitors,
    #[error(
        "the desktop capture is {image_width}x{image_height} pixels, which doesn't match the \
         monitor layout of {logical_width}x{logical_height} logical units at any single scale"
    )]
    LayoutMismatch {
        image_width: u32,
        image_height: u32,
        logical_width: i32,
        logical_height: i32,
    },
}

/// How far the horizontal and vertical scales may differ before a capture is rejected. Covers
/// rounding at fractional scales.
const SCALE_TOLERANCE: f64 = 0.01;

impl DesktopImage {
    pub fn new(image: RgbaImage) -> Self {
        Self { image }
    }

    /// Splits the capture into one image per monitor.
    ///
    /// The capture is assumed to cover the bounding box of all monitors at a single scale, which
    /// is worked out from the image size.
    pub fn split(&self, monitors: &[MonitorLayout]) -> Result<Vec<MonitorImage>, SplitError> {
        let bounds =
            Rect::bounding(monitors.iter().map(|m| &m.logical)).ok_or(SplitError::NoMonitors)?;
        let scale = self.scale_for(&bounds)?;

        Ok(monitors
            .iter()
            .map(|monitor| {
                let area = monitor.logical.relative_to(&bounds).to_pixels(
                    scale,
                    self.image.width(),
                    self.image.height(),
                );
                MonitorImage {
                    connector: monitor.connector.clone(),
                    logical: monitor.logical,
                    image: crop(&self.image, area),
                }
            })
            .collect())
    }

    fn scale_for(&self, bounds: &Rect) -> Result<f64, SplitError> {
        let mismatch = || SplitError::LayoutMismatch {
            image_width: self.image.width(),
            image_height: self.image.height(),
            logical_width: bounds.width,
            logical_height: bounds.height,
        };
        if bounds.is_empty() || self.image.width() == 0 || self.image.height() == 0 {
            return Err(mismatch());
        }
        let x_scale = f64::from(self.image.width()) / f64::from(bounds.width);
        let y_scale = f64::from(self.image.height()) / f64::from(bounds.height);
        if (x_scale - y_scale).abs() > SCALE_TOLERANCE * x_scale {
            return Err(mismatch());
        }
        Ok(x_scale)
    }
}

impl MonitorImage {
    /// Pixels per logical unit on this monitor.
    pub fn scale(&self) -> f64 {
        if self.logical.width == 0 {
            return 1.0;
        }
        f64::from(self.image.width()) / f64::from(self.logical.width)
    }

    /// Crops a selection given in logical coordinates relative to the monitor's top-left corner.
    /// Returns `None` if the selection is empty or lies outside the monitor.
    pub fn crop(&self, selection: Rect) -> Option<RgbaImage> {
        let monitor_area = Rect::new(0, 0, self.logical.width, self.logical.height);
        let selection = selection.intersection(&monitor_area)?;
        let pixels = selection.to_pixels(self.scale(), self.image.width(), self.image.height());
        (!pixels.is_empty()).then(|| crop(&self.image, pixels))
    }
}

fn crop(image: &RgbaImage, area: PixelRect) -> RgbaImage {
    imageops::crop_imm(image, area.x, area.y, area.width, area.height).to_image()
}

#[cfg(test)]
mod tests {
    use image::Rgba;

    use super::*;

    /// An image where every pixel encodes its own coordinates, so crops can be checked exactly.
    fn coordinate_image(width: u32, height: u32) -> RgbaImage {
        RgbaImage::from_fn(width, height, |x, y| {
            Rgba([
                (x % 256) as u8,
                (y % 256) as u8,
                (x / 256) as u8,
                (y / 256) as u8,
            ])
        })
    }

    fn pixel_at(image: &RgbaImage, x: u32, y: u32) -> (u32, u32) {
        let Rgba([lx, ly, hx, hy]) = *image.get_pixel(x, y);
        (
            u32::from(hx) * 256 + u32::from(lx),
            u32::from(hy) * 256 + u32::from(ly),
        )
    }

    fn monitor(connector: &str, x: i32, y: i32, width: i32, height: i32) -> MonitorLayout {
        MonitorLayout {
            connector: connector.to_owned(),
            logical: Rect::new(x, y, width, height),
        }
    }

    #[test]
    fn single_monitor_split_is_the_whole_image() {
        let desktop = DesktopImage::new(coordinate_image(2560, 1440));
        let parts = desktop.split(&[monitor("DP-1", 0, 0, 2560, 1440)]).unwrap();
        assert_eq!(parts.len(), 1);
        assert_eq!(parts[0].image.dimensions(), (2560, 1440));
        assert_eq!(parts[0].scale(), 1.0);
    }

    #[test]
    fn side_by_side_monitors_with_vertical_offset() {
        // A 1920x1080 monitor, and a 1280x1024 one to its right, 100 units lower.
        let desktop = DesktopImage::new(coordinate_image(3200, 1124));
        let parts = desktop
            .split(&[
                monitor("HDMI-1", 0, 0, 1920, 1080),
                monitor("DP-2", 1920, 100, 1280, 1024),
            ])
            .unwrap();

        assert_eq!(parts[0].image.dimensions(), (1920, 1080));
        assert_eq!(pixel_at(&parts[0].image, 0, 0), (0, 0));
        assert_eq!(parts[1].image.dimensions(), (1280, 1024));
        assert_eq!(pixel_at(&parts[1].image, 0, 0), (1920, 100));
    }

    #[test]
    fn monitors_left_of_and_above_the_origin() {
        let desktop = DesktopImage::new(coordinate_image(400, 300));
        let parts = desktop
            .split(&[
                monitor("A", -200, -100, 200, 300),
                monitor("B", 0, 0, 200, 200),
            ])
            .unwrap();
        assert_eq!(pixel_at(&parts[0].image, 0, 0), (0, 0));
        assert_eq!(pixel_at(&parts[1].image, 0, 0), (200, 100));
    }

    #[test]
    fn hidpi_capture_is_split_at_its_scale() {
        // Two monitors laid out at 1440x900 logical each, captured at 200%.
        let desktop = DesktopImage::new(coordinate_image(5760, 1800));
        let parts = desktop
            .split(&[
                monitor("A", 0, 0, 1440, 900),
                monitor("B", 1440, 0, 1440, 900),
            ])
            .unwrap();
        assert_eq!(parts[1].image.dimensions(), (2880, 1800));
        assert_eq!(parts[1].scale(), 2.0);
        assert_eq!(pixel_at(&parts[1].image, 0, 0), (2880, 0));
    }

    #[test]
    fn mismatched_layout_is_rejected() {
        let desktop = DesktopImage::new(coordinate_image(1920, 1920));
        let err = desktop
            .split(&[monitor("A", 0, 0, 1920, 1080)])
            .unwrap_err();
        assert!(matches!(err, SplitError::LayoutMismatch { .. }));
        assert_eq!(desktop.split(&[]).unwrap_err(), SplitError::NoMonitors);
    }

    #[test]
    fn crop_maps_logical_selection_to_pixels() {
        let desktop = DesktopImage::new(coordinate_image(2880, 1800));
        let part = &desktop.split(&[monitor("A", 0, 0, 1440, 900)]).unwrap()[0];

        let cropped = part.crop(Rect::new(100, 50, 20, 10)).unwrap();
        assert_eq!(cropped.dimensions(), (40, 20));
        assert_eq!(pixel_at(&cropped, 0, 0), (200, 100));
    }

    #[test]
    fn crop_clips_to_the_monitor_and_rejects_empty_selections() {
        let desktop = DesktopImage::new(coordinate_image(100, 100));
        let part = &desktop.split(&[monitor("A", 0, 0, 100, 100)]).unwrap()[0];

        assert_eq!(
            part.crop(Rect::new(90, 90, 50, 50)).unwrap().dimensions(),
            (10, 10)
        );
        assert!(part.crop(Rect::new(10, 10, 0, 5)).is_none());
        assert!(part.crop(Rect::new(200, 200, 5, 5)).is_none());
    }
}
