//! Encoding captures and writing them to disk.

use std::{
    fs::{self, File, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
};

use image::{RgbaImage, codecs::png::PngEncoder};

/// How many numbered names `save` tries before giving up.
const MAX_NAME_ATTEMPTS: u32 = 10_000;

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
    #[error("could not encode the image as PNG: {0}")]
    Encode(#[from] image::ImageError),
    #[error("no free file name for {stem} in {dir}")]
    NoFreeName { dir: PathBuf, stem: String },
}

/// Encodes `image` as a PNG.
pub fn encode_png(image: &RgbaImage) -> Result<Vec<u8>, SaveError> {
    let mut png = Vec::new();
    image.write_with_encoder(PngEncoder::new(&mut png))?;
    Ok(png)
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
    fn creates_missing_directories() {
        let dir = tempfile::tempdir().unwrap();
        let nested = dir.path().join("Pictures").join("Tidepool");

        let path = save(&sample_png(), &nested, "shot", "png").unwrap();

        assert!(path.starts_with(&nested));
        assert!(path.is_file());
    }
}
