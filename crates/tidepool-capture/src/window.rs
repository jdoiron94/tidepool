//! Trimming the shadow that client-side-decorated windows draw around themselves.
//!
//! A window capture is the window's whole buffer. Apps that draw their own decorations, such as
//! GTK and libadwaita apps, draw their shadow inside that buffer, while the compositor draws the
//! shadow of other windows outside it. Trimming the shadow makes every window capture end at the
//! window's edge. GNOME doesn't report where the window's edge lies in its buffer, so it's found
//! from the pixels: the window is opaque, and its shadow is faint.

use image::{RgbaImage, imageops};

use crate::geometry::PixelRect;

/// The widest shadow trimmed, in pixels. Wider margins are left alone.
const MAX_SHADOW: u32 = 128;
/// The most opaque a shadow pixel can be.
const MAX_SHADOW_ALPHA: u8 = 128;
/// Pixels just outside the window that may be more opaque than a shadow: GTK draws an outline
/// there, and the window's edge is antialiased.
const EDGE: u32 = 2;

/// Returns `image` without the shadow around the window, or unchanged if it has none.
pub fn without_shadow(image: RgbaImage) -> RgbaImage {
    match window_area(&image) {
        Some(area) => {
            tracing::debug!(
                ?area,
                width = image.width(),
                height = image.height(),
                "trimmed the window's shadow"
            );
            imageops::crop_imm(&image, area.x, area.y, area.width, area.height).to_image()
        }
        None => image,
    }
}

/// Where the window lies in `image`, if it's surrounded by a shadow to trim.
///
/// The window is the box around the fully opaque pixels. It's only trimmed to if what lies outside
/// looks like a shadow: no wider than [`MAX_SHADOW`], and faint apart from the [`EDGE`] around the
/// window. A translucent window, whose opaque pixels don't reach its edge, keeps its outline and
/// any opaque parts outside the box, so it isn't trimmed.
fn window_area(image: &RgbaImage) -> Option<PixelRect> {
    let (width, height) = image.dimensions();
    let opaque = |x: u32, y: u32| image.get_pixel(x, y).0[3] == u8::MAX;
    let opaque_row = |y: u32| (0..width).any(|x| opaque(x, y));
    let opaque_column = |x: u32| (0..height).any(|y| opaque(x, y));

    let top = (0..height)
        .take(MAX_SHADOW as usize + 1)
        .find(|&y| opaque_row(y))?;
    let bottom = (0..height)
        .rev()
        .take(MAX_SHADOW as usize + 1)
        .find(|&y| opaque_row(y))?;
    let left = (0..width)
        .take(MAX_SHADOW as usize + 1)
        .find(|&x| opaque_column(x))?;
    let right = (0..width)
        .rev()
        .take(MAX_SHADOW as usize + 1)
        .find(|&x| opaque_column(x))?;
    if (left, top, right, bottom) == (0, 0, width - 1, height - 1) {
        return None;
    }

    let near_edge = |x: u32, y: u32| {
        x + EDGE >= left && x <= right + EDGE && y + EDGE >= top && y <= bottom + EDGE
    };
    let faint_outside = (0..height).all(|y| {
        (0..width).all(|x| near_edge(x, y) || image.get_pixel(x, y).0[3] <= MAX_SHADOW_ALPHA)
    });
    faint_outside.then_some(PixelRect {
        x: left,
        y: top,
        width: right - left + 1,
        height: bottom - top + 1,
    })
}

#[cfg(test)]
mod tests {
    use image::Rgba;

    use super::*;

    const WINDOW: Rgba<u8> = Rgba([200, 200, 200, 255]);

    /// A 40×30 image holding a 20×10 opaque window at (8, 6), surrounded by a shadow that fades
    /// from `shadow_alpha` next to the window to nothing at the image's edges, and with a 1-pixel
    /// outline around the window.
    fn shadowed_window(shadow_alpha: u8) -> RgbaImage {
        let window = PixelRect {
            x: 8,
            y: 6,
            width: 20,
            height: 10,
        };
        RgbaImage::from_fn(40, 30, |x, y| {
            let dx = window
                .x
                .saturating_sub(x)
                .max(x.saturating_sub(window.x + window.width - 1));
            let dy = window
                .y
                .saturating_sub(y)
                .max(y.saturating_sub(window.y + window.height - 1));
            match dx.max(dy) {
                0 => WINDOW,
                1 => Rgba([0, 0, 0, 208]),
                distance => Rgba([0, 0, 0, shadow_alpha.saturating_sub(distance as u8 * 8)]),
            }
        })
    }

    #[test]
    fn trims_a_shadow_to_the_window() {
        let trimmed = without_shadow(shadowed_window(60));
        assert_eq!(trimmed.dimensions(), (20, 10));
        assert!(trimmed.pixels().all(|pixel| *pixel == WINDOW));
    }

    #[test]
    fn keeps_windows_without_a_shadow() {
        let image = RgbaImage::from_pixel(20, 10, WINDOW);
        assert_eq!(without_shadow(image.clone()), image);
    }

    #[test]
    fn keeps_rounded_corners() {
        let mut image = RgbaImage::from_pixel(20, 10, WINDOW);
        for (x, y) in [(0, 0), (1, 0), (0, 1), (19, 0), (18, 0), (19, 1)] {
            image.put_pixel(x, y, Rgba([0, 0, 0, 0]));
        }
        assert_eq!(without_shadow(image.clone()), image);
    }

    #[test]
    fn keeps_margins_too_opaque_to_be_a_shadow() {
        let image = shadowed_window(200);
        assert_eq!(without_shadow(image.clone()), image);
    }

    #[test]
    fn keeps_translucent_windows_whose_opaque_parts_stop_short_of_the_edge() {
        // A translucent window with an outline, whose only opaque pixels are some text.
        let mut image = RgbaImage::from_fn(40, 30, |x, y| match (x, y) {
            (0 | 39, _) | (_, 0 | 29) => Rgba([0, 0, 0, 208]),
            _ => Rgba([0, 0, 0, 100]),
        });
        for x in 10..20 {
            image.put_pixel(x, 12, WINDOW);
        }
        assert_eq!(without_shadow(image.clone()), image);
    }

    #[test]
    fn keeps_images_with_nothing_opaque() {
        let image = RgbaImage::from_pixel(20, 10, Rgba([0, 0, 0, 40]));
        assert_eq!(without_shadow(image.clone()), image);
    }
}
