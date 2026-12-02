//! The config file: TOML in the XDG config directory, with a version number so the format can
//! change without breaking existing files (ADR-0003, ADR-0007). It never holds secrets (ADR-0006).
//!
//! ```toml
//! version = 1
//!
//! [general]
//! save_folder = "~/Pictures/Screenshots"
//! notifications = true
//! confirm_region = false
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

use serde::{Deserialize, Serialize};

use crate::upload::{Chain, ChainEntry, HttpConfig, HttpUploader, S3Config, S3Uploader, Uploader};

pub mod edit;

/// The config format this build reads.
pub const VERSION: u32 = 1;

const DEFAULT_TIMEOUT: Duration = Duration::from_secs(60);
const DEFAULT_RETRIES: u32 = 1;

#[derive(Debug, Clone, Default)]
pub struct Config {
    pub general: General,
    /// In priority order.
    pub uploaders: Vec<UploaderConfig>,
}

/// Settings for every capture, from the `[general]` table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct General {
    /// Where captures are saved, as written: an absolute path, or one starting with `~/`. `None`
    /// is the default, a Tidepool folder in the user's Pictures folder.
    pub save_folder: Option<String>,
    /// Show a notification after each capture.
    pub notifications: bool,
    /// Region capture waits for Enter, so the selection can be adjusted first, rather than
    /// capturing when the mouse button is released.
    pub confirm_region: bool,
}

impl Default for General {
    fn default() -> Self {
        Self {
            save_folder: None,
            notifications: true,
            confirm_region: false,
        }
    }
}

impl General {
    /// The save folder, with a leading `~` standing for `home`.
    pub fn save_folder_in(&self, home: &Path) -> Option<PathBuf> {
        let folder = self.save_folder.as_deref()?;
        Some(match folder.strip_prefix('~') {
            Some(rest) => home.join(rest.trim_start_matches('/')),
            None => PathBuf::from(folder),
        })
    }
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
    #[error("[general]: {0}")]
    General(String),
    #[error("could not write the uploader as TOML: {0}")]
    Write(#[from] toml::ser::Error),
    #[error("{0}")]
    Edit(String),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawConfig {
    version: u32,
    #[serde(default)]
    general: RawGeneral,
    #[serde(default)]
    uploaders: Vec<toml::Table>,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawGeneral {
    save_folder: Option<String>,
    notifications: Option<bool>,
    confirm_region: Option<bool>,
}

impl RawGeneral {
    fn read(self) -> Result<General, ConfigError> {
        let defaults = General::default();
        if let Some(folder) = &self.save_folder {
            let absolute = folder.starts_with('/') || folder == "~" || folder.starts_with("~/");
            if !absolute {
                return Err(ConfigError::General(format!(
                    "save_folder must be an absolute path or start with ~/, not `{folder}`"
                )));
            }
        }
        Ok(General {
            save_folder: self.save_folder,
            notifications: self.notifications.unwrap_or(defaults.notifications),
            confirm_region: self.confirm_region.unwrap_or(defaults.confirm_region),
        })
    }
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
        let general = raw.general.read()?;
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
        Ok(Self { general, uploaders })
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

/// The text of a config file with an `http` uploader added after the others, so it's tried last.
/// `existing` is the file's current text, or `None` if there's no file yet. The rest of the file,
/// comments included, is kept as it is, and the result is read back to check it.
pub fn add_http_uploader(
    existing: Option<&str>,
    name: &str,
    uploader: &HttpConfig,
) -> Result<String, ConfigError> {
    #[derive(Serialize)]
    struct Entry<'a> {
        name: &'a str,
        #[serde(rename = "type")]
        kind: &'static str,
        #[serde(flatten)]
        uploader: &'a HttpConfig,
    }
    #[derive(Serialize)]
    struct File<'a> {
        uploaders: [Entry<'a>; 1],
    }
    let entry = toml::to_string(&File {
        uploaders: [Entry {
            name,
            kind: "http",
            uploader,
        }],
    })?;
    let start = match existing.map(str::trim_end) {
        Some(text) if !text.is_empty() => text.to_owned(),
        _ => format!("version = {VERSION}"),
    };
    let text = format!("{start}\n\n{entry}");
    Config::parse(&text)?;
    Ok(text)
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
    use std::collections::BTreeMap;

    use super::*;
    use crate::upload::{BodyKind, HttpMethod};

    fn imported() -> HttpConfig {
        HttpConfig {
            request_url: "https://b.example/up".to_owned(),
            method: HttpMethod::Put,
            parameters: BTreeMap::new(),
            headers: BTreeMap::from([
                ("Authorization".to_owned(), "{secret:b-auth}".to_owned()),
                ("X-Album".to_owned(), "shots".to_owned()),
            ]),
            body: BodyKind::Multipart,
            arguments: BTreeMap::new(),
            file_form_name: "image".to_owned(),
            url: "{json:data.link}".to_owned(),
            deletion_url: None,
            error_message: Some("{json:error}".to_owned()),
        }
    }

    const FIRST: &str = "# Mine\nversion = 1\n\n[[uploaders]]\nname = \"first\"\ntype = \"http\"\nrequest_url = \"https://a.example/\"\n";

    #[test]
    fn general_settings_have_defaults() {
        let config = Config::parse("version = 1").unwrap();
        assert_eq!(config.general, General::default());
        assert!(config.general.notifications);
        assert!(!config.general.confirm_region);
        assert_eq!(config.general.save_folder_in(Path::new("/home/me")), None);
    }

    #[test]
    fn save_folders_can_start_with_home() {
        let home = Path::new("/home/me");
        let folder = |text: &str| {
            Config::parse(&format!("version = 1\n[general]\nsave_folder = \"{text}\""))
                .map(|config| config.general.save_folder_in(home))
        };
        assert_eq!(
            folder("~/Shots").unwrap(),
            Some(PathBuf::from("/home/me/Shots"))
        );
        assert_eq!(folder("~").unwrap(), Some(PathBuf::from("/home/me")));
        assert_eq!(
            folder("/srv/shots").unwrap(),
            Some(PathBuf::from("/srv/shots"))
        );
        let relative = folder("Shots").unwrap_err().to_string();
        assert!(relative.contains("absolute path"), "{relative}");
    }

    #[test]
    fn unknown_general_settings_are_mistakes() {
        assert!(Config::parse("version = 1\n[general]\nnotify = true").is_err());
    }

    #[test]
    fn added_uploaders_go_last_and_keep_the_rest_of_the_file() {
        let text = add_http_uploader(Some(FIRST), "second", &imported()).unwrap();
        assert_eq!(
            text,
            format!(
                "{}\n\n{}",
                FIRST.trim_end(),
                r#"[[uploaders]]
name = "second"
type = "http"
request_url = "https://b.example/up"
method = "PUT"
file_form_name = "image"
url = "{json:data.link}"
error_message = "{json:error}"

[uploaders.headers]
Authorization = "{secret:b-auth}"
X-Album = "shots"
"#
            )
        );
        let config = Config::parse(&text).unwrap();
        let names: Vec<_> = config.uploaders.iter().map(|u| u.name.as_str()).collect();
        assert_eq!(names, ["first", "second"]);
    }

    #[test]
    fn adding_to_no_file_starts_one() {
        let text = add_http_uploader(None, "only", &imported()).unwrap();
        assert!(
            text.starts_with("version = 1\n\n[[uploaders]]\nname = \"only\""),
            "{text}"
        );
        assert_eq!(Config::parse(&text).unwrap().uploaders.len(), 1);
    }

    #[test]
    fn added_uploaders_need_their_own_name() {
        let err = add_http_uploader(Some(FIRST), "first", &imported()).unwrap_err();
        assert!(err.to_string().contains("same name"), "{err}");
    }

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
