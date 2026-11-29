//! Writing captures to disk.

use std::{
    fs::{self, File, OpenOptions},
    io::{self, BufWriter, Write},
    path::{Path, PathBuf},
};

use image::{RgbaImage, codecs::png::PngEncoder};

/// How many numbered names `save_png` tries before giving up.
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

/// Saves `image` as a PNG named `<stem>.png` in `dir`, creating `dir` if needed.
///
/// Existing files are never overwritten: if the name is taken, `<stem> (2).png`, `<stem> (3).png`
/// and so on are tried instead. Each name is claimed atomically, so two captures saved at the same
/// moment can't collide. Returns the path written.
pub fn save_png(image: &RgbaImage, dir: &Path, stem: &str) -> Result<PathBuf, SaveError> {
    fs::create_dir_all(dir).map_err(|source| SaveError::Create {
        path: dir.to_owned(),
        source,
    })?;
    let (path, file) = create_unique(dir, stem, "png")?;

    let mut writer = BufWriter::new(file);
    let written = image
        .write_with_encoder(PngEncoder::new(&mut writer))
        .map_err(SaveError::from)
        .and_then(|()| {
            writer.flush().map_err(|source| SaveError::Write {
                path: path.clone(),
                source,
            })
        });
    if let Err(err) = written {
        let _ = fs::remove_file(&path);
        return Err(err);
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

    #[test]
    fn saves_a_png_that_reads_back_identically() {
        let dir = tempfile::tempdir().unwrap();
        let image = sample_image();

        let path = save_png(&image, dir.path(), "Tidepool_2026-11-29_18-00-00").unwrap();

        assert_eq!(path, dir.path().join("Tidepool_2026-11-29_18-00-00.png"));
        assert_eq!(image::open(&path).unwrap().into_rgba8(), image);
    }

    #[test]
    fn never_overwrites_existing_files() {
        let dir = tempfile::tempdir().unwrap();
        let existing = dir.path().join("shot.png");
        fs::write(&existing, b"keep me").unwrap();

        let second = save_png(&sample_image(), dir.path(), "shot").unwrap();
        let third = save_png(&sample_image(), dir.path(), "shot").unwrap();

        assert_eq!(fs::read(&existing).unwrap(), b"keep me");
        assert_eq!(second, dir.path().join("shot (2).png"));
        assert_eq!(third, dir.path().join("shot (3).png"));
    }

    #[test]
    fn creates_missing_directories() {
        let dir = tempfile::tempdir().unwrap();
        let nested = dir.path().join("Pictures").join("Tidepool");

        let path = save_png(&sample_image(), &nested, "shot").unwrap();

        assert!(path.starts_with(&nested));
        assert!(path.is_file());
    }
}
