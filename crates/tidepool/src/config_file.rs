//! The config file on disk (ADR-0011): where it is, reading it, writing it back in one step, and
//! importing ShareX uploaders into it. The CLI and the settings window share these.

use std::{
    collections::HashSet,
    io::Write as _,
    path::{Path, PathBuf},
};

use anyhow::Context as _;
use gtk::{gio, glib, prelude::*};
use tidepool_core::{
    config::{Config, ConfigError, General, UploaderKind, UploaderSettings, edit::ConfigEditor},
    secrets, sxcu,
};

/// Where the config file lives: `~/.config/tidepool/config.toml` unless `XDG_CONFIG_HOME` says
/// otherwise.
pub fn path() -> PathBuf {
    glib::user_config_dir().join("tidepool").join("config.toml")
}

/// The file's text, or `None` if there's no file yet.
pub fn read() -> anyhow::Result<Option<String>> {
    let path = path();
    match std::fs::read_to_string(&path) {
        Ok(text) => Ok(Some(text)),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err).context(format!("could not read {}", path.display())),
    }
}

/// The config as it is now. A missing file is the default config.
pub fn load() -> anyhow::Result<Config> {
    let path = path();
    Config::load(&path).with_context(|| format!("the config at {} is invalid", path.display()))
}

/// Makes a change to the file as it is now, and returns its new text and what that means. Nothing
/// is written if the result isn't a valid config.
pub fn edit(
    change: impl FnOnce(&mut ConfigEditor) -> Result<(), ConfigError>,
) -> anyhow::Result<(String, Config)> {
    let edited = try_edit(change)?;
    write(&edited.0)?;
    Ok(edited)
}

/// Makes a change as [`edit`] does, without writing it.
pub fn try_edit(
    change: impl FnOnce(&mut ConfigEditor) -> Result<(), ConfigError>,
) -> anyhow::Result<(String, Config)> {
    let mut editor = ConfigEditor::new(read()?.as_deref())?;
    change(&mut editor)?;
    Ok(editor.finish()?)
}

/// Calls `on_change` on the main thread when the file changes, for as long as the monitor is kept.
/// The file that's watched is the one a symlink points to, since that's the one written.
pub fn watch(on_change: impl Fn() + 'static) -> Option<gio::FileMonitor> {
    let path = path();
    let watched = std::fs::canonicalize(&path).unwrap_or(path);
    let monitor = gio::File::for_path(&watched)
        .monitor_file(gio::FileMonitorFlags::WATCH_MOVES, gio::Cancellable::NONE)
        .inspect_err(|err| tracing::warn!(%err, "could not watch the config file"))
        .ok()?;
    monitor.connect_changed(move |_, _, _, _| on_change());
    Some(monitor)
}

/// The general settings. A config that can't be read gives the defaults, so captures still work,
/// along with why it couldn't be.
pub fn general() -> (General, Option<String>) {
    let path = path();
    match Config::load(&path) {
        Ok(config) => (config.general, None),
        Err(err) => (
            General::default(),
            Some(format!(
                "the config at {} is invalid: {err}",
                path.display()
            )),
        ),
    }
}

/// Where captures are saved.
pub fn save_folder(general: &General) -> PathBuf {
    general
        .save_folder_in(&glib::home_dir())
        .unwrap_or_else(default_save_folder)
}

pub fn default_save_folder() -> PathBuf {
    glib::user_special_dir(glib::UserDirectory::Pictures)
        .unwrap_or_else(|| glib::home_dir().join("Pictures"))
        .join("Tidepool")
}

/// Replaces the file's contents in one step, so a crash can't leave half a file. A symlink is
/// followed, so a config kept with the user's dotfiles stays where it is.
pub fn write(text: &str) -> anyhow::Result<()> {
    let path = path();
    replace(&path, text).with_context(|| format!("could not write {}", path.display()))
}

fn replace(path: &Path, text: &str) -> std::io::Result<()> {
    let target = match std::fs::canonicalize(path) {
        Ok(target) => target,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => path.to_owned(),
        Err(err) => return Err(err),
    };
    let dir = target
        .parent()
        .map_or_else(|| PathBuf::from("."), Path::to_owned);
    std::fs::create_dir_all(&dir)?;
    let mut temp_name = target.file_name().unwrap_or_default().to_owned();
    temp_name.push(".new");
    let temp = dir.join(temp_name);
    let written = (|| {
        let mut file = std::fs::File::create(&temp)?;
        file.write_all(text.as_bytes())?;
        if let Ok(metadata) = std::fs::metadata(&target) {
            file.set_permissions(metadata.permissions())?;
        }
        file.sync_all()?;
        std::fs::rename(&temp, &target)
    })();
    if written.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    written
}

/// What importing an uploader did.
#[derive(Debug)]
pub struct Imported {
    pub name: String,
    /// Whether other uploaders were already set up, which are tried first.
    pub after_others: bool,
    pub secrets: Vec<MovedSecret>,
    /// Settings left out, each with why.
    pub ignored: Vec<String>,
}

#[derive(Debug)]
pub struct MovedSecret {
    /// Such as “the `Authorization` header”.
    pub source: String,
    pub name: String,
    /// Whether a different value was stored under the name before.
    pub replaced: bool,
}

/// What to call an imported uploader.
#[derive(Debug, Clone, Copy)]
pub enum Naming<'a> {
    /// This name, or the name in the file if `None`, and fail if an uploader already has it.
    Exactly(Option<&'a str>),
    /// The name in the file, with a number added if an uploader already has it.
    Unique,
}

/// Adds the ShareX uploader in `file` to the config, after the uploaders already there, and
/// stores the credentials taken out of it in the keyring. Runs on the Tokio runtime.
pub async fn import(file: PathBuf, naming: Naming<'_>) -> anyhow::Result<Imported> {
    let text = std::fs::read_to_string(&file)
        .with_context(|| format!("could not read {}", file.display()))?;
    let stem = file.file_stem().map_or_else(
        || "imported".to_owned(),
        |stem| stem.to_string_lossy().into_owned(),
    );
    let failed = || format!("could not import {}", file.display());

    let path = path();
    let existing = read()?;
    let config = existing
        .as_deref()
        .map(Config::parse)
        .transpose()
        .with_context(|| {
            format!(
                "the config at {} is invalid; fix it before importing",
                path.display()
            )
        })?
        .unwrap_or_default();
    let taken: HashSet<&str> = config.uploaders.iter().map(|u| u.name.as_str()).collect();
    let hint = match naming {
        Naming::Exactly(_) => "; pick another name with --name",
        Naming::Unique => "",
    };
    let imported = match naming {
        Naming::Exactly(name) => {
            let imported = sxcu::import(&text, name, &stem).with_context(failed)?;
            anyhow::ensure!(
                !taken.contains(imported.name.as_str()),
                "{} already has an uploader called “{}”{hint}",
                path.display(),
                imported.name
            );
            imported
        }
        Naming::Unique => {
            let imported = sxcu::import(&text, None, &stem).with_context(failed)?;
            match taken.contains(imported.name.as_str()) {
                false => imported,
                true => {
                    let free = (2..)
                        .map(|n| format!("{} {n}", imported.name))
                        .find(|name| !taken.contains(name.as_str()))
                        .expect("some number is free");
                    sxcu::import(&text, Some(&free), &stem).with_context(failed)?
                }
            }
        }
    };
    let in_use: HashSet<&str> = config
        .uploaders
        .iter()
        .flat_map(|u| u.uploader.secret_names())
        .collect();
    if let Some(clash) = imported
        .secrets
        .iter()
        .find(|s| in_use.contains(s.name.as_str()))
    {
        anyhow::bail!(
            "another uploader already uses the secret “{}”{hint}",
            clash.name
        );
    }
    let mut editor = ConfigEditor::new(existing.as_deref())?;
    editor.add_uploader(&UploaderSettings::new(
        &imported.name,
        UploaderKind::Http(imported.config.clone()),
    ))?;
    let (updated, _) = editor.finish()?;

    // Secrets first: if the config can't be written, they're removed again.
    let stored = match imported.secrets.is_empty() {
        true => Default::default(),
        false => secrets::lookup(imported.secrets.iter().map(|s| s.name.as_str()))
            .await
            .context("could not read the keyring")?,
    };
    for secret in &imported.secrets {
        secrets::store(&secret.name, &secret.value)
            .await
            .with_context(|| format!("could not store “{}” in the keyring", secret.name))?;
    }
    if let Err(err) = write(&updated) {
        for secret in &imported.secrets {
            let _ = secrets::remove(&secret.name).await;
        }
        return Err(err);
    }

    Ok(Imported {
        after_others: !config.uploaders.is_empty(),
        secrets: imported
            .secrets
            .iter()
            .map(|secret| MovedSecret {
                source: secret.source.clone(),
                name: secret.name.clone(),
                replaced: stored
                    .get(&secret.name)
                    .is_some_and(|value| value != secret.value),
            })
            .collect(),
        ignored: imported.ignored,
        name: imported.name,
    })
}
