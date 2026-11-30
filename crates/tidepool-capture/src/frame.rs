//! Converting raw video frames, such as those a screencast stream sends, into RGBA images.

use image::RgbaImage;

use crate::geometry::PixelRect;

/// The pixel layouts Tidepool accepts from a video stream. Each is 8 bits per channel and 4 bytes
/// per pixel, named in memory order; `x` is a padding byte.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PixelFormat {
    Bgra,
    Bgrx,
    Rgba,
    Rgbx,
}

impl PixelFormat {
    const BYTES_PER_PIXEL: usize = 4;

    /// Converts one pixel in this format to RGBA.
    fn to_rgba(self, pixel: &[u8; 4]) -> [u8; 4] {
        match self {
            Self::Bgra => [pixel[2], pixel[1], pixel[0], pixel[3]],
            Self::Bgrx => [pixel[2], pixel[1], pixel[0], u8::MAX],
            Self::Rgba => [pixel[0], pixel[1], pixel[2], pixel[3]],
            Self::Rgbx => [pixel[0], pixel[1], pixel[2], u8::MAX],
        }
    }
}

/// One frame of raw video in memory.
#[derive(Debug, Clone, Copy)]
pub struct RawFrame<'a> {
    pub format: PixelFormat,
    pub width: u32,
    pub height: u32,
    /// Bytes from the start of one row to the start of the next.
    pub stride: usize,
    pub data: &'a [u8],
}

impl RawFrame<'_> {
    /// Copies the frame, or the part of it inside `crop`, into an RGBA image. A crop reaching
    /// outside the frame is trimmed to it. Returns `None` if nothing is left, or if `data` is too
    /// short for the frame's size and stride.
    pub fn to_rgba(&self, crop: Option<PixelRect>) -> Option<RgbaImage> {
        let area = self.visible(crop)?;
        let row_bytes = area.width as usize * PixelFormat::BYTES_PER_PIXEL;
        if self.stride < self.width as usize * PixelFormat::BYTES_PER_PIXEL {
            return None;
        }

        let mut rgba = Vec::with_capacity(row_bytes * area.height as usize);
        for y in area.y..area.y + area.height {
            let start = y as usize * self.stride + area.x as usize * PixelFormat::BYTES_PER_PIXEL;
            let row = self.data.get(start..start + row_bytes)?;
            let (pixels, _) = row.as_chunks::<{ PixelFormat::BYTES_PER_PIXEL }>();
            for pixel in pixels {
                rgba.extend_from_slice(&self.format.to_rgba(pixel));
            }
        }
        RgbaImage::from_raw(area.width, area.height, rgba)
    }

    /// The part of the frame to copy: `crop` trimmed to the frame, or the whole frame.
    fn visible(&self, crop: Option<PixelRect>) -> Option<PixelRect> {
        let whole = PixelRect {
            x: 0,
            y: 0,
            width: self.width,
            height: self.height,
        };
        let area = match crop {
            Some(crop) if !crop.is_empty() => {
                let x = crop.x.min(self.width);
                let y = crop.y.min(self.height);
                PixelRect {
                    x,
                    y,
                    width: crop.width.min(self.width - x),
                    height: crop.height.min(self.height - y),
                }
            }
            _ => whole,
        };
        (!area.is_empty()).then_some(area)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 3×2 BGRx frame with 4 bytes of padding after each row. Each pixel's blue byte is its
    /// index, green is 10 times that, and red 100 more than blue.
    fn bgrx_frame() -> Vec<u8> {
        let mut data = Vec::new();
        for row in 0..2u8 {
            for column in 0..3u8 {
                let index = row * 3 + column;
                data.extend_from_slice(&[index, index * 10, index + 100, 0xEE]);
            }
            data.extend_from_slice(&[0xAA; 4]);
        }
        data
    }

    fn frame(format: PixelFormat, data: &[u8]) -> RawFrame<'_> {
        RawFrame {
            format,
            width: 3,
            height: 2,
            stride: 16,
            data,
        }
    }

    #[test]
    fn bgrx_is_reordered_made_opaque_and_unpadded() {
        let data = bgrx_frame();
        let image = frame(PixelFormat::Bgrx, &data).to_rgba(None).unwrap();
        assert_eq!(image.dimensions(), (3, 2));
        assert_eq!(image.get_pixel(0, 0).0, [100, 0, 0, 255]);
        assert_eq!(image.get_pixel(2, 1).0, [105, 50, 5, 255]);
    }

    #[test]
    fn formats_with_alpha_keep_it() {
        let data = bgrx_frame();
        assert_eq!(
            frame(PixelFormat::Bgra, &data)
                .to_rgba(None)
                .unwrap()
                .get_pixel(1, 0)
                .0,
            [101, 10, 1, 0xEE]
        );
        assert_eq!(
            frame(PixelFormat::Rgba, &data)
                .to_rgba(None)
                .unwrap()
                .get_pixel(1, 0)
                .0,
            [1, 10, 101, 0xEE]
        );
        assert_eq!(
            frame(PixelFormat::Rgbx, &data)
                .to_rgba(None)
                .unwrap()
                .get_pixel(1, 0)
                .0,
            [1, 10, 101, 255]
        );
    }

    #[test]
    fn crops_to_the_given_area() {
        let data = bgrx_frame();
        let crop = PixelRect {
            x: 1,
            y: 1,
            width: 2,
            height: 1,
        };
        let image = frame(PixelFormat::Bgrx, &data).to_rgba(Some(crop)).unwrap();
        assert_eq!(image.dimensions(), (2, 1));
        assert_eq!(image.get_pixel(0, 0).0, [104, 40, 4, 255]);
    }

    #[test]
    fn crops_are_trimmed_to_the_frame_and_empty_ones_ignored() {
        let data = bgrx_frame();
        let frame = frame(PixelFormat::Bgrx, &data);
        let overhanging = PixelRect {
            x: 2,
            y: 0,
            width: 10,
            height: 10,
        };
        assert_eq!(
            frame.to_rgba(Some(overhanging)).unwrap().dimensions(),
            (1, 2)
        );
        let empty = PixelRect {
            x: 1,
            y: 1,
            width: 0,
            height: 0,
        };
        assert_eq!(frame.to_rgba(Some(empty)).unwrap().dimensions(), (3, 2));
        let outside = PixelRect {
            x: 5,
            y: 0,
            width: 2,
            height: 2,
        };
        assert!(frame.to_rgba(Some(outside)).is_none());
    }

    #[test]
    fn short_data_or_stride_is_rejected() {
        let data = bgrx_frame();
        assert!(
            frame(PixelFormat::Bgrx, &data[..20])
                .to_rgba(None)
                .is_none()
        );
        let narrow = RawFrame {
            stride: 8,
            ..frame(PixelFormat::Bgrx, &data)
        };
        assert!(narrow.to_rgba(None).is_none());
    }
}
