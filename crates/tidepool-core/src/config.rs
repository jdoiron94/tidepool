//! The config file: TOML in the XDG config directory, with a version number so the format can
//! change without breaking existing files (ADR-0003, ADR-0007). It never holds secrets (ADR-0006).
//!
//! ```toml
//! version = 1
//!
//! [[uploaders]]
//! name = "My host"
//! type = "http"
//! request_url = "https://example.com/upload"
//! url = "{json:data.link}"
//!
//! [[uploaders]]
//! name = "My bucket"
//! type = "s3"
//! endpoint = "https://s3.eu-west-1.amazonaws.com"
//! region = "eu-west-1"
//! bucket = "screenshots"
//! access_key_id = "{secret:aws-key-id}"
//! secret_access_key = "{secret:aws-secret}"
//! ```

use std::{collections::HashSet, path::Path, path::PathBuf, time::Duration};

use serde::Deserialize;

use crate::upload::{Chain, ChainEntry, HttpConfig, HttpUploader, S3Config, S3Uploader, Uploader};

/// The config format this build reads.
pub const VERSION: u32 = 1;

const DEFAULT_TIMEOUT: Duration = Duration::from_secs(60);
const DEFAULT_RETRIES: u32 = 1;

#[derive(Debug, Clone, Default)]
pub struct Config {
    /// In priority order.
    pub uploaders: Vec<UploaderConfig>,
}

#[derive(Debug, Clone)]
pub struct UploaderConfig {
    pub name: String,
    pub enabled: bool,
    pub timeout: Duration,
    pub retries: u32,
    pub uploader: Uploader,
}

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("could not read {path}: {source}")]
    Read {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("{0}")]
    Syntax(#[from] toml::de::Error),
    #[error("the config is version {found}, but this Tidepool reads version {VERSION}")]
    Version { found: u32 },
    #[error("uploader {position} (“{name}”): {problem}")]
    Uploader {
        position: usize,
        name: String,
        problem: String,
    },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawConfig {
    version: u32,
    #[serde(default)]
    uploaders: Vec<toml::Table>,
}

/// The settings every uploader has, whatever its type.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Common {
    name: String,
    #[serde(rename = "type")]
    kind: String,
    #[serde(default = "enabled")]
    enabled: bool,
    /// Seconds.
    timeout: Option<u64>,
    retries: Option<u32>,
}

fn enabled() -> bool {
    true
}

const COMMON_KEYS: [&str; 5] = ["name", "type", "enabled", "timeout", "retries"];

impl Config {
    /// Reads the config at `path`. A missing file is an empty config.
    pub fn load(path: &Path) -> Result<Self, ConfigError> {
        match std::fs::read_to_string(path) {
            Ok(text) => Self::parse(&text),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(source) => Err(ConfigError::Read {
                path: path.to_owned(),
                source,
            }),
        }
    }

    pub fn parse(text: &str) -> Result<Self, ConfigError> {
        let raw: RawConfig = toml::from_str(text)?;
        if raw.version != VERSION {
            return Err(ConfigError::Version { found: raw.version });
        }
        let mut names = HashSet::new();
        let uploaders = raw
            .uploaders
            .into_iter()
            .enumerate()
            .map(|(index, table)| {
                let uploader = parse_uploader(table, index + 1)?;
                if !names.insert(uploader.name.clone()) {
                    return Err(ConfigError::Uploader {
                        position: index + 1,
                        name: uploader.name,
                        problem: "another uploader has the same name".to_owned(),
                    });
                }
                Ok(uploader)
            })
            .collect::<Result<_, _>>()?;
        Ok(Self { uploaders })
    }

    /// The enabled uploaders, in order.
    pub fn chain(&self) -> Chain {
        Chain::new(
            self.uploaders
                .iter()
                .filter(|uploader| uploader.enabled)
                .map(|uploader| ChainEntry {
                    name: uploader.name.clone(),
                    timeout: uploader.timeout,
                    retries: uploader.retries,
                    uploader: uploader.uploader.clone(),
                })
                .collect(),
        )
    }
}

/// Reads one `[[uploaders]]` table. The common settings and the type's own settings are read
/// separately so that each rejects keys it doesn't know.
fn parse_uploader(mut table: toml::Table, position: usize) -> Result<UploaderConfig, ConfigError> {
    let name_hint = table
        .get("name")
        .and_then(|name| name.as_str())
        .unwrap_or("unnamed")
        .to_owned();
    let problem = |problem: String| ConfigError::Uploader {
        position,
        name: name_hint.clone(),
        problem,
    };
    let common: toml::Table = COMMON_KEYS
        .iter()
        .filter_map(|key| table.remove(*key).map(|value| ((*key).to_owned(), value)))
        .collect();
    let common: Common = common
        .try_into()
        .map_err(|err: toml::de::Error| problem(err.message().to_owned()))?;
    if common.name.trim().is_empty() {
        return Err(problem("the name is empty".to_owned()));
    }

    let uploader = match common.kind.as_str() {
        "http" => {
            let config: HttpConfig = table
                .try_into()
                .map_err(|err: toml::de::Error| problem(err.message().to_owned()))?;
            Uploader::Http(HttpUploader::new(&config).map_err(|err| problem(err.to_string()))?)
        }
        "s3" => {
            let config: S3Config = table
                .try_into()
                .map_err(|err: toml::de::Error| problem(err.message().to_owned()))?;
            Uploader::S3(S3Uploader::new(&config).map_err(|err| problem(err.to_string()))?)
        }
        other => {
            return Err(problem(format!(
                "`{other}` isn't an uploader type; use `http` or `s3`"
            )));
        }
    };
    Ok(UploaderConfig {
        name: common.name,
        enabled: common.enabled,
        timeout: common.timeout.map_or(DEFAULT_TIMEOUT, Duration::from_secs),
        retries: common.retries.unwrap_or(DEFAULT_RETRIES),
        uploader,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn error(text: &str) -> String {
        Config::parse(text).unwrap_err().to_string()
    }

    #[test]
    fn reads_uploaders_in_order_with_defaults() {
        let config = Config::parse(
            r#"
            version = 1

            [[uploaders]]
            name = "first"
            type = "http"
            request_url = "https://a.example/upload"
            timeout = 10
            retries = 3
            headers = { Authorization = "Bearer {secret:a-token}" }

            [[uploaders]]
            name = "second"
            type = "http"
            enabled = false
            request_url = "https://b.example/upload"
            body = "binary"
            url = "{json:link}"
            "#,
        )
        .unwrap();
        let names: Vec<_> = config.uploaders.iter().map(|u| u.name.as_str()).collect();
        assert_eq!(names, ["first", "second"]);
        assert_eq!(config.uploaders[0].timeout, Duration::from_secs(10));
        assert_eq!(config.uploaders[0].retries, 3);
        assert_eq!(config.uploaders[1].timeout, DEFAULT_TIMEOUT);
        assert_eq!(config.uploaders[1].retries, DEFAULT_RETRIES);
        assert!(!config.uploaders[1].enabled);

        let chain = config.chain();
        assert_eq!(chain.secret_names(), ["a-token"]);
    }

    #[test]
    fn an_empty_config_has_no_uploaders() {
        assert!(Config::parse("version = 1").unwrap().chain().is_empty());
    }

    #[test]
    fn a_missing_file_is_an_empty_config() {
        let dir = tempfile::tempdir().unwrap();
        let config = Config::load(&dir.path().join("config.toml")).unwrap();
        assert!(config.uploaders.is_empty());
    }

    #[test]
    fn rejects_other_versions() {
        assert!(error("version = 2").contains("version 2"));
        assert!(error("").contains("version"));
    }

    #[test]
    fn rejects_unknown_keys_and_types() {
        let unknown_key = error(
            r#"
            version = 1
            [[uploaders]]
            name = "typo"
            type = "http"
            request_url = "https://a.example"
            headres = {}
            "#,
        );
        assert!(
            unknown_key.contains("“typo”") && unknown_key.contains("headres"),
            "{unknown_key}"
        );

        let unknown_type = error(
            r#"
            version = 1
            [[uploaders]]
            name = "x"
            type = "ftp"
            "#,
        );
        assert!(
            unknown_type.contains("`ftp` isn't an uploader type"),
            "{unknown_type}"
        );
    }

    #[test]
    fn rejects_bad_templates_and_duplicate_names() {
        let bad_template = error(
            r#"
            version = 1
            [[uploaders]]
            name = "x"
            type = "http"
            request_url = "https://a.example"
            url = "{json:data.link"
            "#,
        );
        assert!(bad_template.contains("never closed"), "{bad_template}");

        let duplicate = error(
            r#"
            version = 1
            [[uploaders]]
            name = "x"
            type = "http"
            request_url = "https://a.example"
            [[uploaders]]
            name = "x"
            type = "http"
            request_url = "https://b.example"
            "#,
        );
        assert!(duplicate.contains("same name"), "{duplicate}");
    }
}
