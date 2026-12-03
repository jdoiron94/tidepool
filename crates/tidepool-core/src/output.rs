//! Encoding captures and writing them to disk.

use std::{
    fs::{self, File, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
};

use image::{
    RgbImage, RgbaImage,
    codecs::{jpeg::JpegEncoder, png::PngEncoder},
};
use serde::Deserialize;

/// How many numbered names `save` tries before giving up.
const MAX_NAME_ATTEMPTS: u32 = 10_000;

/// The largest width or height a WebP image can have.
const WEBP_MAX_SIDE: u32 = 16_383;

/// The quality JPEG and WebP captures are saved at unless the config says otherwise.
pub const DEFAULT_QUALITY: u8 = 90;

/// The largest a thumbnail is: twice the size the history shows it at, so it's sharp on
/// high-resolution screens too.
pub const THUMBNAIL_SIZE: (u32, u32) = (320, 200);
const THUMBNAIL_QUALITY: u8 = 80;

/// A format captures can be saved in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ImageFormat {
    #[default]
    Png,
    #[serde(alias = "jpg")]
    Jpeg,
    Webp,
}

impl ImageFormat {
    pub const ALL: [Self; 3] = [Self::Png, Self::Jpeg, Self::Webp];

    /// The name the config file uses.
    pub fn name(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Jpeg => "jpeg",
            Self::Webp => "webp",
        }
    }

    /// The name people know it by.
    pub fn label(self) -> &'static str {
        match self {
            Self::Png => "PNG",
            Self::Jpeg => "JPEG",
            Self::Webp => "WebP",
        }
    }

    pub fn extension(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Jpeg => "jpg",
            Self::Webp => "webp",
        }
    }

    pub fn mime(self) -> &'static str {
        match self {
            Self::Png => "image/png",
            Self::Jpeg => "image/jpeg",
            Self::Webp => "image/webp",
        }
    }

    /// Whether it loses detail to make smaller files, as set by a quality.
    pub fn is_lossy(self) -> bool {
        self != Self::Png
    }

    /// The format of an encoded image, from the signature it starts with.
    pub fn of(encoded: &[u8]) -> Option<Self> {
        if encoded.starts_with(b"\x89PNG\r\n\x1a\n") {
            Some(Self::Png)
        } else if encoded.starts_with(&[0xFF, 0xD8, 0xFF]) {
            Some(Self::Jpeg)
        } else if encoded.len() >= 12 && &encoded[..4] == b"RIFF" && &encoded[8..12] == b"WEBP" {
            Some(Self::Webp)
        } else {
            None
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum SaveError {
    #[error("could not create {path}: {source}")]
    Create {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("could not write {path}: {source}")]
    Write {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("could not encode the image as {format}: {detail}")]
    Encode {
        format: &'static str,
        detail: String,
    },
    #[error("could not read the saved image: {0}")]
    Decode(#[source] image::ImageError),
    #[error("no free file name for {stem} in {dir}")]
    NoFreeName { dir: PathBuf, stem: String },
}

/// Encodes `image` as a PNG.
pub fn encode_png(image: &RgbaImage) -> Result<Vec<u8>, SaveError> {
    let mut png = Vec::new();
    image
        .write_with_encoder(PngEncoder::new(&mut png))
        .map_err(|err| encode_error(ImageFormat::Png, err))?;
    Ok(png)
}

/// Encodes `image` in `format`, at `quality` from 1 to 100 if the format is lossy. Returns the
/// encoded image and its format, which is PNG instead of WebP for an image too large for WebP.
/// Nothing but the pixels is written: no metadata.
pub fn encode(
    image: &RgbaImage,
    format: ImageFormat,
    quality: u8,
) -> Result<(Vec<u8>, ImageFormat), SaveError> {
    let quality = quality.clamp(1, 100);
    let encoded = match format {
        ImageFormat::Png => encode_png(image)?,
        ImageFormat::Jpeg => {
            let mut jpeg = Vec::new();
            JpegEncoder::new_with_quality(&mut jpeg, quality)
                .encode_image(&flatten(image))
                .map_err(|err| encode_error(format, err))?;
            jpeg
        }
        ImageFormat::Webp if image.width().max(image.height()) > WEBP_MAX_SIDE => {
            tracing::warn!(
                width = image.width(),
                height = image.height(),
                "the capture is too large for WebP; saving it as PNG"
            );
            return Ok((encode_png(image)?, ImageFormat::Png));
        }
        ImageFormat::Webp => {
            webp::Encoder::from_rgba(image.as_raw(), image.width(), image.height())
                .encode_simple(false, f32::from(quality))
                .map_err(|err| encode_error(format, format!("{err:?}")))?
                .to_vec()
        }
    };
    Ok((encoded, format))
}

/// An encoded image as a PNG, decoding and encoding it again unless it's one already.
pub fn png_of(encoded: &[u8]) -> Result<Vec<u8>, SaveError> {
    if ImageFormat::of(encoded) == Some(ImageFormat::Png) {
        return Ok(encoded.to_vec());
    }
    encode_png(&decode(encoded)?)
}

/// Decodes an image in any format Tidepool saves.
pub fn decode(encoded: &[u8]) -> Result<RgbaImage, SaveError> {
    Ok(image::load_from_memory(encoded)
        .map_err(SaveError::Decode)?
        .into_rgba8())
}

/// A small copy of `image` for the history: a lossy WebP that fits in [`THUMBNAIL_SIZE`]. An
/// image that already fits keeps its size.
pub fn thumbnail(image: &RgbaImage) -> Result<Vec<u8>, SaveError> {
    let (width, height) = fit(image.dimensions(), THUMBNAIL_SIZE);
    let encoded = if (width, height) == image.dimensions() {
        encode(image, ImageFormat::Webp, THUMBNAIL_QUALITY)?
    } else {
        let small = image::imageops::thumbnail(image, width, height);
        encode(&small, ImageFormat::Webp, THUMBNAIL_QUALITY)?
    };
    Ok(encoded.0)
}

/// The size `(width, height)` scaled down, keeping its shape, to fit in `bounds`.
fn fit((width, height): (u32, u32), bounds: (u32, u32)) -> (u32, u32) {
    if width <= bounds.0 && height <= bounds.1 {
        return (width, height);
    }
    let scaled = |side: u32, numerator: u32, denominator: u32| {
        let side = (u64::from(side) * u64::from(numerator) + u64::from(denominator) / 2)
            / u64::from(denominator);
        u32::try_from(side).unwrap_or(u32::MAX).max(1)
    };
    // Compare the shapes without dividing: is the image wider than the bounds?
    if u64::from(width) * u64::from(bounds.1) > u64::from(height) * u64::from(bounds.0) {
        (bounds.0, scaled(height, bounds.0, width))
    } else {
        (scaled(width, bounds.1, height), bounds.1)
    }
}

fn encode_error(format: ImageFormat, err: impl std::fmt::Display) -> SaveError {
    SaveError::Encode {
        format: format.label(),
        detail: err.to_string(),
    }
}

/// `image` without its alpha channel, over white, for formats that can't be transparent.
fn flatten(image: &RgbaImage) -> RgbImage {
    RgbImage::from_fn(image.width(), image.height(), |x, y| {
        let [r, g, b, a] = image.get_pixel(x, y).0;
        let over_white = |c: u8| {
            let (c, a) = (u16::from(c), u16::from(a));
            // Rounded, and at most 255 since c and a are.
            ((c * a + 255 * (255 - a) + 127) / 255) as u8
        };
        image::Rgb([over_white(r), over_white(g), over_white(b)])
    })
}

/// Writes an encoded image to `<stem>.<extension>` in `dir`, creating `dir` if needed.
///
/// Existing files are never overwritten: if the name is taken, `<stem> (2).<extension>`,
/// `<stem> (3).<extension>` and so on are tried instead. Each name is claimed atomically, so two
/// captures saved at the same moment can't collide. Returns the path written.
pub fn save(encoded: &[u8], dir: &Path, stem: &str, extension: &str) -> Result<PathBuf, SaveError> {
    fs::create_dir_all(dir).map_err(|source| SaveError::Create {
        path: dir.to_owned(),
        source,
    })?;
    let (path, mut file) = create_unique(dir, stem, extension)?;
    if let Err(source) = file.write_all(encoded).and_then(|()| file.flush()) {
        let _ = fs::remove_file(&path);
        return Err(SaveError::Write { path, source });
    }
    Ok(path)
}

fn create_unique(dir: &Path, stem: &str, extension: &str) -> Result<(PathBuf, File), SaveError> {
    for n in 1..=MAX_NAME_ATTEMPTS {
        let name = if n == 1 {
            format!("{stem}.{extension}")
        } else {
            format!("{stem} ({n}).{extension}")
        };
        let path = dir.join(name);
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(file) => return Ok((path, file)),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(source) => return Err(SaveError::Create { path, source }),
        }
    }
    Err(SaveError::NoFreeName {
        dir: dir.to_owned(),
        stem: stem.to_owned(),
    })
}

#[cfg(test)]
mod tests {
    use image::Rgba;

    use super::*;

    fn sample_image() -> RgbaImage {
        RgbaImage::from_fn(31, 17, |x, y| Rgba([x as u8, y as u8, 7, 255]))
    }

    fn sample_png() -> Vec<u8> {
        encode_png(&sample_image()).unwrap()
    }

    #[test]
    fn thumbnails_fit_in_their_bounds_and_keep_their_shape() {
        assert_eq!(fit((3840, 2160), (320, 200)), (320, 180));
        assert_eq!(fit((1000, 4000), (320, 200)), (50, 200));
        assert_eq!(fit((320, 200), (320, 200)), (320, 200));
        assert_eq!(fit((100, 50), (320, 200)), (100, 50));
        assert_eq!(fit((100_000, 2), (320, 200)), (320, 1));

        let image = RgbaImage::from_pixel(1920, 1080, Rgba([10, 120, 200, 255]));
        let thumbnail = thumbnail(&image).unwrap();
        assert_eq!(ImageFormat::of(&thumbnail), Some(ImageFormat::Webp));
        assert_eq!(decode(&thumbnail).unwrap().dimensions(), (320, 180));
    }

    #[test]
    fn saves_a_png_that_reads_back_identically() {
        let dir = tempfile::tempdir().unwrap();
        let image = sample_image();

        let png = encode_png(&image).unwrap();
        let path = save(&png, dir.path(), "Tidepool_2026-11-29_18-00-00", "png").unwrap();

        assert_eq!(path, dir.path().join("Tidepool_2026-11-29_18-00-00.png"));
        assert_eq!(image::open(&path).unwrap().into_rgba8(), image);
    }

    #[test]
    fn never_overwrites_existing_files() {
        let dir = tempfile::tempdir().unwrap();
        let existing = dir.path().join("shot.png");
        fs::write(&existing, b"keep me").unwrap();

        let second = save(&sample_png(), dir.path(), "shot", "png").unwrap();
        let third = save(&sample_png(), dir.path(), "shot", "png").unwrap();

        assert_eq!(fs::read(&existing).unwrap(), b"keep me");
        assert_eq!(second, dir.path().join("shot (2).png"));
        assert_eq!(third, dir.path().join("shot (3).png"));
    }

    #[test]
    fn jpeg_and_webp_read_back_close_to_the_original() {
        let image = sample_image();
        for format in [ImageFormat::Jpeg, ImageFormat::Webp] {
            let (encoded, written) = encode(&image, format, 95).unwrap();
            assert_eq!(written, format);
            assert_eq!(ImageFormat::of(&encoded), Some(format));
            let decoded = image::load_from_memory(&encoded).unwrap().into_rgba8();
            assert_eq!(decoded.dimensions(), image.dimensions());
            let worst = decoded
                .pixels()
                .zip(image.pixels())
                .flat_map(|(a, b)| a.0.iter().zip(b.0).map(|(a, b)| a.abs_diff(b)))
                .max()
                .unwrap();
            assert!(worst < 40, "{format:?} differs by up to {worst}");
        }
    }

    #[test]
    fn lower_quality_makes_smaller_files() {
        let image = RgbaImage::from_fn(64, 64, |x, y| {
            Rgba([
                ((x * 7) ^ (y * 13)) as u8,
                (x * y) as u8,
                (x + y) as u8,
                255,
            ])
        });
        for format in [ImageFormat::Jpeg, ImageFormat::Webp] {
            let low = encode(&image, format, 10).unwrap().0;
            let high = encode(&image, format, 100).unwrap().0;
            assert!(low.len() < high.len(), "{format:?}");
        }
    }

    #[test]
    fn jpeg_puts_transparency_over_white() {
        let image = RgbaImage::from_pixel(8, 8, Rgba([0, 0, 0, 0]));
        assert_eq!(flatten(&image).get_pixel(0, 0).0, [255, 255, 255]);
        let half = RgbaImage::from_pixel(1, 1, Rgba([0, 0, 0, 128]));
        assert_eq!(flatten(&half).get_pixel(0, 0).0, [127, 127, 127]);
        let opaque = sample_image();
        assert_eq!(flatten(&opaque).get_pixel(3, 5).0, [3, 5, 7]);
    }

    #[test]
    fn images_too_large_for_webp_are_saved_as_png() {
        let image = RgbaImage::new(WEBP_MAX_SIDE + 1, 1);
        let (encoded, format) = encode(&image, ImageFormat::Webp, 90).unwrap();
        assert_eq!(format, ImageFormat::Png);
        assert_eq!(ImageFormat::of(&encoded), Some(ImageFormat::Png));
    }

    #[test]
    fn saved_images_can_be_copied_as_png() {
        let image = sample_image();
        let png = encode_png(&image).unwrap();
        assert_eq!(png_of(&png).unwrap(), png);
        let (jpeg, _) = encode(&image, ImageFormat::Jpeg, 90).unwrap();
        let copied = png_of(&jpeg).unwrap();
        assert_eq!(ImageFormat::of(&copied), Some(ImageFormat::Png));
        assert!(png_of(b"not an image").is_err());
    }

    #[test]
    fn creates_missing_directories() {
        let dir = tempfile::tempdir().unwrap();
        let nested = dir.path().join("Pictures").join("Tidepool");

        let path = save(&sample_png(), &nested, "shot", "png").unwrap();

        assert!(path.starts_with(&nested));
        assert!(path.is_file());
    }
}
