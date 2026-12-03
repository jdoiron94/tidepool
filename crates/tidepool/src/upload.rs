//! Uploading captures with the uploaders set up in the config file (ADR-0006).

use std::{sync::Arc, sync::OnceLock};

use anyhow::Context as _;
use tidepool_core::{
    config::Config,
    secrets::{self, Secrets},
    upload::{Image, Success},
};

use crate::{config_file, runtime::runtime};

/// Uploads an encoded image with the first configured uploader that succeeds.
pub async fn upload(
    bytes: Arc<Vec<u8>>,
    file_name: String,
    mime: &'static str,
) -> anyhow::Result<Success> {
    let path = config_file::path();
    runtime()
        .spawn(async move {
            let config = Config::load(&path)
                .with_context(|| format!("the config at {} is invalid", path.display()))?;
            let chain = config.chain();
            anyhow::ensure!(
                !chain.is_empty(),
                "no uploaders are set up; add one in Preferences or {}",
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
                bytes,
                file_name,
                mime,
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
