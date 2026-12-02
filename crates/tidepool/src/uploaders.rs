//! `tidepool uploader`: adding uploaders to the config file.
//!
//! Like `tidepool secret`, these run in the process they're typed in rather than being forwarded
//! to a running instance, since an import may store secrets.

use std::{
    collections::HashSet,
    io::Write as _,
    path::{Path, PathBuf},
};

use anyhow::Context as _;
use gtk::glib;
use tidepool_core::{
    config::{self, Config},
    secrets, sxcu,
};

use crate::{cli::UploaderAction, runtime::runtime, upload::config_path};

pub fn run(action: UploaderAction) -> glib::ExitCode {
    let result = match action {
        UploaderAction::Import { file, name } => import(&file, name.as_deref()),
    };
    match result {
        Ok(()) => glib::ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("tidepool: {err:#}");
            glib::ExitCode::FAILURE
        }
    }
}

/// Adds the ShareX uploader in `file` to the config, after the uploaders already there, and
/// stores the credentials taken out of it in the keyring.
fn import(file: &Path, name: Option<&str>) -> anyhow::Result<()> {
    let text = std::fs::read_to_string(file)
        .with_context(|| format!("could not read {}", file.display()))?;
    let stem = file.file_stem().map_or_else(
        || "imported".to_owned(),
        |stem| stem.to_string_lossy().into_owned(),
    );
    let imported = sxcu::import(&text, name, &stem)
        .with_context(|| format!("could not import {}", file.display()))?;

    let path = config_path();
    let existing = match std::fs::read_to_string(&path) {
        Ok(text) => Some(text),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
        Err(err) => return Err(err).context(format!("could not read {}", path.display())),
    };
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
    anyhow::ensure!(
        !config.uploaders.iter().any(|u| u.name == imported.name),
        "{} already has an uploader called “{}”; pick another name with --name",
        path.display(),
        imported.name
    );
    let in_use: HashSet<&str> = config
        .uploaders
        .iter()
        .flat_map(|u| u.uploader.secret_names())
        .collect();
    if let Some(taken) = imported
        .secrets
        .iter()
        .find(|s| in_use.contains(s.name.as_str()))
    {
        anyhow::bail!(
            "another uploader already uses the secret “{}”; pick another name with --name",
            taken.name
        );
    }
    let updated = config::add_http_uploader(existing.as_deref(), &imported.name, &imported.config)?;

    // Secrets first: if the config can't be written, they're removed again.
    let replaced = store_secrets(&imported.secrets)?;
    if let Err(err) = write_config(&path, &updated) {
        let names: Vec<&str> = imported.secrets.iter().map(|s| s.name.as_str()).collect();
        runtime().block_on(async {
            for name in names {
                let _ = secrets::remove(name).await;
            }
        });
        return Err(err).context(format!("could not write {}", path.display()));
    }

    let order = match config.uploaders.is_empty() {
        true => "",
        false => "; it's tried after the uploaders already there",
    };
    eprintln!(
        "tidepool: added “{}” to {}{order}",
        imported.name,
        path.display()
    );
    for secret in &imported.secrets {
        let note = match replaced.contains(&secret.name) {
            true => ", replacing the secret stored under that name",
            false => "",
        };
        eprintln!(
            "tidepool: moved {} into the keyring as “{}”{note}",
            secret.source, secret.name
        );
    }
    for ignored in &imported.ignored {
        eprintln!("tidepool: left out {ignored}");
    }
    Ok(())
}

/// Stores each secret in the keyring, and returns the names that replaced a different value.
fn store_secrets(extracted: &[sxcu::ExtractedSecret]) -> anyhow::Result<HashSet<String>> {
    if extracted.is_empty() {
        return Ok(HashSet::new());
    }
    runtime().block_on(async {
        let stored = secrets::lookup(extracted.iter().map(|s| s.name.as_str()))
            .await
            .context("could not read the keyring")?;
        let replaced = extracted
            .iter()
            .filter(|s| stored.get(&s.name).is_some_and(|value| value != s.value))
            .map(|s| s.name.clone())
            .collect();
        for secret in extracted {
            secrets::store(&secret.name, &secret.value)
                .await
                .with_context(|| format!("could not store “{}” in the keyring", secret.name))?;
        }
        Ok(replaced)
    })
}

/// Replaces the config file's contents in one step, so a crash can't leave half a file. A
/// symlink is followed, so a config kept with the user's dotfiles stays where it is.
fn write_config(path: &Path, text: &str) -> std::io::Result<()> {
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
