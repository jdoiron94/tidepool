//! Secrets for upload providers, kept in the system keyring (ADR-0006): the Secret Service on the
//! host, or the Secret portal inside Flatpak. The config file refers to them by name, as in
//! `{secret:name}`, and never holds them itself.

use std::{collections::HashMap, fmt};

/// The application attribute every Tidepool secret is stored with.
const APPLICATION: &str = "io.github.jdoiron94.Tidepool";

/// Secrets looked up for an upload, by name.
#[derive(Default, Clone)]
pub struct Secrets(HashMap<String, String>);

impl Secrets {
    pub fn get(&self, name: &str) -> Option<&str> {
        self.0.get(name).map(String::as_str)
    }

    pub fn insert(&mut self, name: impl Into<String>, value: impl Into<String>) {
        self.0.insert(name.into(), value.into());
    }
}

impl fmt::Debug for Secrets {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Names only: values must never reach a log.
        f.debug_set().entries(self.0.keys()).finish()
    }
}

#[derive(Debug, thiserror::Error)]
pub enum SecretError {
    #[error("`{0}` isn't a valid secret name: use letters, digits, `-`, `_` and `.`")]
    InvalidName(String),
    #[error("the keyring isn't available: {0}")]
    Keyring(#[from] oo7::Error),
    #[error("the secret `{0}` isn't text")]
    NotText(String),
}

/// Whether `name` can name a secret: letters, digits, `-`, `_` and `.`.
pub fn is_valid_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

/// `text` in lowercase with each run of other characters turned into `-`, for secret names.
pub fn slug(text: &str) -> String {
    let mut slug = String::new();
    for c in text.chars() {
        if c.is_ascii_alphanumeric() {
            slug.push(c.to_ascii_lowercase());
        } else if !slug.ends_with('-') {
            slug.push('-');
        }
    }
    slug.trim_matches('-').to_owned()
}

/// A name for the secret an uploader keeps for one of its settings, such as
/// `my-bucket-secret-access-key`.
pub fn secret_name(uploader: &str, setting: &str) -> String {
    let prefix = slug(uploader);
    let prefix = if prefix.is_empty() {
        "uploader".to_owned()
    } else {
        prefix
    };
    format!("{prefix}-{}", slug(setting))
}

fn attributes(name: &str) -> [(&str, &str); 2] {
    [("application", APPLICATION), ("name", name)]
}

async fn keyring() -> Result<oo7::Keyring, SecretError> {
    let keyring = oo7::Keyring::new().await?;
    // Asks the user to unlock it if it's locked.
    keyring.unlock().await?;
    Ok(keyring)
}

/// Looks up the named secrets. Names with no secret stored are left out, so an upload provider
/// that needs one fails on its own without stopping the others.
pub async fn lookup<'a>(names: impl IntoIterator<Item = &'a str>) -> Result<Secrets, SecretError> {
    let mut names: Vec<&str> = names.into_iter().collect();
    names.sort_unstable();
    names.dedup();
    let mut secrets = Secrets::default();
    if names.is_empty() {
        return Ok(secrets);
    }
    let keyring = keyring().await?;
    for name in names {
        let Some(item) = keyring
            .search_items(&attributes(name))
            .await?
            .into_iter()
            .next()
        else {
            continue;
        };
        let secret = item.secret().await?;
        let value =
            std::str::from_utf8(&secret).map_err(|_| SecretError::NotText(name.to_owned()))?;
        secrets.insert(name, value);
    }
    Ok(secrets)
}

/// Stores `value` as the secret `name`, replacing any stored before.
pub async fn store(name: &str, value: &str) -> Result<(), SecretError> {
    if !is_valid_name(name) {
        return Err(SecretError::InvalidName(name.to_owned()));
    }
    let label = format!("Tidepool upload secret “{name}”");
    keyring()
        .await?
        .create_item(&label, &attributes(name), value, true)
        .await?;
    Ok(())
}

/// Removes the secret `name`. Returns whether there was one.
pub async fn remove(name: &str) -> Result<bool, SecretError> {
    if !is_valid_name(name) {
        return Err(SecretError::InvalidName(name.to_owned()));
    }
    let keyring = keyring().await?;
    let found = !keyring.search_items(&attributes(name)).await?.is_empty();
    if found {
        keyring.delete(&attributes(name)).await?;
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secret_names_come_from_the_uploader_and_setting() {
        assert_eq!(slug("Example Host (2)!"), "example-host-2");
        assert_eq!(
            secret_name("My Bucket", "secret access key"),
            "my-bucket-secret-access-key"
        );
        assert_eq!(secret_name("☁️", "token"), "uploader-token");
        assert!(is_valid_name(&secret_name(
            "R2 (work)",
            "secret_access_key"
        )));
    }

    #[test]
    fn secret_names() {
        for name in ["imgur", "my-host.token", "A_1"] {
            assert!(is_valid_name(name), "{name}");
        }
        for name in ["", "two words", "a/b", "ü"] {
            assert!(!is_valid_name(name), "{name}");
        }
    }

    #[test]
    fn debug_output_hides_values() {
        let mut secrets = Secrets::default();
        secrets.insert("token", "hunter2");
        let shown = format!("{secrets:?}");
        assert!(
            shown.contains("token") && !shown.contains("hunter2"),
            "{shown}"
        );
    }
}
