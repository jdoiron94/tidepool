//! The config file: TOML in the XDG config directory, with a version number so the format can
//! change without breaking existing files (ADR-0003, ADR-0007). It never holds secrets (ADR-0006).
//!
//! ```toml
//! version = 1
//!
//! [general]
//! save_folder = "~/Pictures/Screenshots"
//! file_name = "Tidepool_{date}_{time}"
//! format = "png"
//! quality = 90
//! notifications = true
//! confirm_region = false
//! hotkeys = false
//!
//! [[workflows]]
//! name = "region-upload"
//! mode = "region"
//! delay = 0
//! confirm = false
//! steps = ["save", "upload", "copy-link", "notify"]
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

use crate::{
    file_name::FileNameTemplate,
    output::{DEFAULT_QUALITY, ImageFormat},
    workflow::{CaptureMode, Step, Workflow},
};

use crate::upload::{Chain, ChainEntry, HttpConfig, HttpUploader, S3Config, S3Uploader, Uploader};

pub mod edit;

/// The config format this build reads.
pub const VERSION: u32 = 1;

const DEFAULT_TIMEOUT: Duration = Duration::from_secs(60);
const DEFAULT_RETRIES: u32 = 1;

#[derive(Debug, Clone)]
pub struct Config {
    pub general: General,
    /// The workflows in the file, or the default ones if it doesn't mention workflows.
    pub workflows: Vec<Workflow>,
    /// In priority order.
    pub uploaders: Vec<UploaderConfig>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            general: General::default(),
            workflows: Workflow::defaults(),
            uploaders: Vec::new(),
        }
    }
}

/// Settings for every capture, from the `[general]` table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct General {
    /// Where captures are saved, as written: an absolute path, or one starting with `~/`. `None`
    /// is the default, a Tidepool folder in the user's Pictures folder.
    pub save_folder: Option<String>,
    /// What captures are named, without the extension.
    pub file_name: FileNameTemplate,
    pub format: ImageFormat,
    /// From 1 to 100, for the lossy formats.
    pub quality: u8,
    /// Show a notification after each capture.
    pub notifications: bool,
    /// Region capture waits for Enter, so the selection can be adjusted first, rather than
    /// capturing when the mouse button is released.
    pub confirm_region: bool,
    /// Register a global shortcut for each workflow, and keep running in the background for them.
    pub hotkeys: bool,
}

impl Default for General {
    fn default() -> Self {
        Self {
            save_folder: None,
            file_name: FileNameTemplate::default(),
            format: ImageFormat::default(),
            quality: DEFAULT_QUALITY,
            notifications: true,
            confirm_region: false,
            hotkeys: false,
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
    /// The uploader's own settings as written, which `uploader` was built from.
    pub kind: UploaderKind,
}

impl UploaderConfig {
    /// What a form shows for the uploader.
    pub fn settings(&self) -> UploaderSettings {
        UploaderSettings {
            name: self.name.clone(),
            timeout: self.timeout.as_secs(),
            retries: self.retries,
            kind: self.kind.clone(),
        }
    }
}

/// Everything about an uploader that the forms which add and change uploaders show: all of it
/// but whether it's turned on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UploaderSettings {
    pub name: String,
    /// Seconds to wait for each attempt.
    pub timeout: u64,
    pub retries: u32,
    pub kind: UploaderKind,
}

impl UploaderSettings {
    /// Settings for a new uploader, with the default timeout and retries.
    pub fn new(name: impl Into<String>, kind: UploaderKind) -> Self {
        Self {
            name: name.into(),
            timeout: DEFAULT_TIMEOUT.as_secs(),
            retries: DEFAULT_RETRIES,
            kind,
        }
    }
}

/// An uploader's own settings, as written in the config file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UploaderKind {
    Http(HttpConfig),
    S3(S3Config),
}

impl UploaderKind {
    /// The uploader's `type` in the config file.
    pub fn type_name(&self) -> &'static str {
        match self {
            Self::Http(_) => "http",
            Self::S3(_) => "s3",
        }
    }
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
    #[error("workflow {position} (“{name}”): {problem}")]
    Workflow {
        position: usize,
        name: String,
        problem: String,
    },
    #[error("[general]: {0}")]
    General(String),
    #[error("{0}")]
    Edit(String),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawConfig {
    version: u32,
    #[serde(default)]
    general: RawGeneral,
    workflows: Option<Vec<toml::Table>>,
    #[serde(default)]
    uploaders: Vec<toml::Table>,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawGeneral {
    save_folder: Option<String>,
    file_name: Option<String>,
    format: Option<ImageFormat>,
    quality: Option<i64>,
    notifications: Option<bool>,
    confirm_region: Option<bool>,
    hotkeys: Option<bool>,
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
        let file_name = match &self.file_name {
            Some(template) => FileNameTemplate::parse(template)
                .map_err(|problem| ConfigError::General(format!("file_name: {problem}")))?,
            None => defaults.file_name,
        };
        let quality = match self.quality {
            Some(quality) => u8::try_from(quality)
                .ok()
                .filter(|quality| (1..=100).contains(quality))
                .ok_or_else(|| {
                    ConfigError::General(format!("quality must be from 1 to 100, not {quality}"))
                })?,
            None => defaults.quality,
        };
        Ok(General {
            save_folder: self.save_folder,
            file_name,
            format: self.format.unwrap_or(defaults.format),
            quality,
            notifications: self.notifications.unwrap_or(defaults.notifications),
            confirm_region: self.confirm_region.unwrap_or(defaults.confirm_region),
            hotkeys: self.hotkeys.unwrap_or(defaults.hotkeys),
        })
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawWorkflow {
    name: String,
    mode: CaptureMode,
    /// Seconds.
    #[serde(default)]
    delay: u32,
    confirm: Option<bool>,
    steps: Vec<Step>,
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
        let workflows = match raw.workflows {
            Some(tables) => parse_workflows(tables)?,
            None => Workflow::defaults(),
        };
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
        Ok(Self {
            general,
            workflows,
            uploaders,
        })
    }

    pub fn workflow(&self, name: &str) -> Option<&Workflow> {
        self.workflows.iter().find(|workflow| workflow.name == name)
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

/// Reads the `[[workflows]]` tables.
fn parse_workflows(tables: Vec<toml::Table>) -> Result<Vec<Workflow>, ConfigError> {
    let mut workflows: Vec<Workflow> = Vec::new();
    for (index, table) in tables.into_iter().enumerate() {
        let name = name_hint(&table);
        let parsed = parse_workflow(table).and_then(|workflow| {
            match workflows.iter().any(|other| other.name == workflow.name) {
                true => Err("another workflow has the same name".to_owned()),
                false => Ok(workflow),
            }
        });
        workflows.push(parsed.map_err(|problem| ConfigError::Workflow {
            position: index + 1,
            name,
            problem,
        })?);
    }
    Ok(workflows)
}

fn parse_workflow(table: toml::Table) -> Result<Workflow, String> {
    let raw: RawWorkflow = table
        .try_into()
        .map_err(|err: toml::de::Error| err.message().to_owned())?;
    let mut workflow = Workflow {
        mode: raw.mode,
        delay: raw.delay,
        confirm: raw.confirm,
        ..Workflow::new(raw.name)
    };
    workflow.set_steps(&raw.steps)?;
    workflow.check()?;
    Ok(workflow)
}

/// What to call a table in an error message, before it's known to be valid.
fn name_hint(table: &toml::Table) -> String {
    table
        .get("name")
        .and_then(|name| name.as_str())
        .unwrap_or("unnamed")
        .to_owned()
}

/// Reads one `[[uploaders]]` table. The common settings and the type's own settings are read
/// separately so that each rejects keys it doesn't know.
fn parse_uploader(mut table: toml::Table, position: usize) -> Result<UploaderConfig, ConfigError> {
    let name_hint = name_hint(&table);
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

    let (uploader, kind) = match common.kind.as_str() {
        "http" => {
            let config: HttpConfig = table
                .try_into()
                .map_err(|err: toml::de::Error| problem(err.message().to_owned()))?;
            let uploader = HttpUploader::new(&config).map_err(|err| problem(err.to_string()))?;
            (Uploader::Http(uploader), UploaderKind::Http(config))
        }
        "s3" => {
            let config: S3Config = table
                .try_into()
                .map_err(|err: toml::de::Error| problem(err.message().to_owned()))?;
            let uploader = S3Uploader::new(&config).map_err(|err| problem(err.to_string()))?;
            (Uploader::S3(uploader), UploaderKind::S3(config))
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
        kind,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workflow::ToCopy;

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
    fn captures_can_be_named_and_saved_in_other_formats() {
        let config = Config::parse(
            "version = 1\n[general]\nfile_name = \"{mode}_{random}\"\nformat = \"jpg\"\nquality = 75",
        )
        .unwrap();
        assert_eq!(config.general.file_name.source(), "{mode}_{random}");
        assert_eq!(config.general.format, ImageFormat::Jpeg);
        assert_eq!(config.general.quality, 75);
        let defaults = Config::parse("version = 1").unwrap().general;
        assert_eq!(defaults.file_name.source(), crate::file_name::DEFAULT);
        assert_eq!(defaults.format, ImageFormat::Png);
        assert_eq!(defaults.quality, DEFAULT_QUALITY);
    }

    #[test]
    fn bad_names_formats_and_qualities_are_reported() {
        let general = |line: &str| error(&format!("version = 1\n[general]\n{line}"));
        let name = general("file_name = \"{app}\"");
        assert!(name.starts_with("[general]: file_name: `{app}`"), "{name}");
        let format = general("format = \"gif\"");
        assert!(format.contains("unknown variant `gif`"), "{format}");
        for quality in ["0", "101", "-5", "1000"] {
            let problem = general(&format!("quality = {quality}"));
            assert!(
                problem.contains(&format!("quality must be from 1 to 100, not {quality}")),
                "{problem}"
            );
        }
    }

    #[test]
    fn unknown_general_settings_are_mistakes() {
        assert!(Config::parse("version = 1\n[general]\nnotify = true").is_err());
    }

    #[test]
    fn a_config_without_workflows_has_the_default_ones() {
        let defaults = Workflow::defaults();
        assert_eq!(Config::default().workflows, defaults);
        assert_eq!(Config::parse("version = 1").unwrap().workflows, defaults);
        assert!(!Config::default().general.hotkeys);
        // Having none is a choice too.
        let none = Config::parse("version = 1\nworkflows = []").unwrap();
        assert!(none.workflows.is_empty());
    }

    #[test]
    fn workflows_are_read_whatever_order_their_steps_are_in() {
        let config = Config::parse(
            r#"
            version = 1
            [general]
            hotkeys = true

            [[workflows]]
            name = "quick link"
            mode = "region"
            delay = 3
            confirm = true
            steps = ["copy-link", "upload"]

            [[workflows]]
            name = "everything"
            mode = "desktop"
            steps = ["save"]
            "#,
        )
        .unwrap();
        assert!(config.general.hotkeys);
        assert_eq!(
            config.workflow("quick link").unwrap(),
            &Workflow {
                name: "quick link".to_owned(),
                mode: CaptureMode::Region,
                delay: 3,
                confirm: Some(true),
                save: false,
                upload: true,
                copy: ToCopy::Link,
                notify: false,
            }
        );
        let everything = config.workflow("everything").unwrap();
        assert_eq!(everything.mode, CaptureMode::Desktop);
        assert_eq!(everything.steps(), [Step::Save]);
        assert_eq!(config.workflow("nope"), None);
    }

    #[test]
    fn mistakes_in_workflows_are_reported_with_their_name() {
        let workflow = |lines: &str| {
            error(&format!(
                "version = 1\n[[workflows]]\nname = \"mine\"\n{lines}"
            ))
        };
        let region = |steps: &str| workflow(&format!("mode = \"region\"\nsteps = {steps}"));
        for (problem, expected) in [
            (workflow("mode = \"screen\"\nsteps = []"), "`screen`"),
            (workflow("mode = \"region\""), "`steps`"),
            (region("[\"preview\"]"), "`preview`"),
            (region("[]"), "saved, uploaded or copied"),
            (
                region("[\"copy-link\"]"),
                "needs the capture to be uploaded",
            ),
            (
                region("[\"copy-image\", \"copy-link\", \"upload\"]"),
                "can't both",
            ),
            (region("[\"save\", \"save\"]"), "twice"),
            (region("[\"save\"]\ndelay = 90"), "0 to 60 seconds, not 90"),
            (region("[\"save\"]\ndelay = -1"), "-1"),
            (region("[\"save\"]\nkey = \"x\""), "`key`"),
        ] {
            assert!(
                problem.starts_with("workflow 1 (“mine”): ") && problem.contains(expected),
                "{problem}"
            );
        }
        let duplicate = error(
            "version = 1\n[[workflows]]\nname = \"x\"\nmode = \"region\"\nsteps = [\"save\"]\n\
             [[workflows]]\nname = \"x\"\nmode = \"window\"\nsteps = [\"save\"]",
        );
        assert!(
            duplicate.starts_with("workflow 2 (“x”)") && duplicate.contains("same name"),
            "{duplicate}"
        );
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
