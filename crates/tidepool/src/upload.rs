//! Uploading captures with the uploaders set up in the config file (ADR-0006).

use std::{path::PathBuf, sync::Arc, sync::OnceLock};

use anyhow::Context as _;
use gtk::glib;
use tidepool_core::{
    config::Config,
    secrets::{self, Secrets},
    upload::{Image, Success},
};

use crate::runtime::runtime;

/// Where the config file lives: `~/.config/tidepool/config.toml` unless `XDG_CONFIG_HOME` says
/// otherwise.
pub fn config_path() -> PathBuf {
    glib::user_config_dir().join("tidepool").join("config.toml")
}

/// Uploads a PNG with the first configured uploader that succeeds.
pub async fn upload(png: Arc<Vec<u8>>, file_name: String) -> anyhow::Result<Success> {
    let path = config_path();
    runtime()
        .spawn(async move {
            let config = Config::load(&path)
                .with_context(|| format!("the config at {} is invalid", path.display()))?;
            let chain = config.chain();
            anyhow::ensure!(
                !chain.is_empty(),
                "no uploaders are set up; add one to {}",
                path.display()
            );
            // Uploaders whose secrets are missing fail on their own, so a keyring problem only
            // stops the ones that need it.
            let secrets = secrets::lookup(chain.secret_names())
                .await
                .unwrap_or_else(|err| {
                    tracing::warn!(%err, "could not read upload secrets");
                    Secrets::default()
                });
            let image = Image {
                bytes: png,
                file_name,
                mime: "image/png",
            };
            Ok(chain.upload(client()?, &image, &secrets).await?)
        })
        .await?
}

fn client() -> anyhow::Result<&'static reqwest::Client> {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    if let Some(client) = CLIENT.get() {
        return Ok(client);
    }
    let client = reqwest::Client::builder()
        .user_agent(concat!("Tidepool/", env!("CARGO_PKG_VERSION")))
        .build()
        .context("could not set up HTTPS")?;
    Ok(CLIENT.get_or_init(|| client))
}
