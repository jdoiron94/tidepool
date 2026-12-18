//! Changing the config file in place, as the settings window does (ADR-0011). Comments,
//! formatting and every setting not being changed are kept, and each result is read back as a
//! config before it's handed over to be written.
//!
//! Uploaders are picked by name, which is unique, rather than by position, so a change made by
//! hand while the settings window is open can't make it change the wrong uploader. Changing an
//! uploader's settings only touches the ones that changed: a setting written out at its default
//! stays written, and a comment after a value stays when the value changes. Workflows work the same
//! way, except that the default ones aren't in the file: the first change to a workflow writes them
//! all, with that change made.

use std::collections::BTreeMap;

use toml_edit::{Array, ArrayOfTables, DocumentMut, Item, Table, TableLike, Value, value};

use super::{
    Config, ConfigError, DEFAULT_RETRIES, DEFAULT_TIMEOUT, UploaderKind, UploaderSettings, VERSION,
};
use crate::{
    output::ImageFormat,
    upload::{HttpConfig, S3Config},
    workflow::Workflow,
};

/// The key the workflows are under, and what one is called.
const WORKFLOWS: (&str, &str) = ("workflows", "workflow");
const UPLOADERS: (&str, &str) = ("uploaders", "uploader");

/// A config file being changed.
#[derive(Debug, Clone)]
pub struct ConfigEditor {
    doc: DocumentMut,
}

/// Which way to move an uploader in the order they're tried.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    /// Tried sooner.
    Up,
    /// Tried later.
    Down,
}

impl ConfigEditor {
    /// Starts from the file's text, or from an empty config if there's no file yet.
    pub fn new(text: Option<&str>) -> Result<Self, ConfigError> {
        let text = match text {
            Some(text) if !text.trim().is_empty() => text.to_owned(),
            _ => format!("version = {VERSION}\n"),
        };
        let doc = text
            .parse::<DocumentMut>()
            .map_err(|err| ConfigError::Edit(err.to_string()))?;
        Ok(Self { doc })
    }

    /// Sets the folder captures are saved in, or goes back to the default with `None`.
    pub fn set_save_folder(&mut self, folder: Option<&str>) -> Result<(), ConfigError> {
        let general = self.general()?;
        match folder {
            Some(folder) => drop(general.insert("save_folder", value(folder))),
            None => drop(general.remove("save_folder")),
        }
        Ok(())
    }

    /// Sets the template captures are named with, or goes back to the default with `None`.
    pub fn set_file_name(&mut self, template: Option<&str>) -> Result<(), ConfigError> {
        let general = self.general()?;
        match template {
            Some(template) => drop(general.insert("file_name", value(template))),
            None => drop(general.remove("file_name")),
        }
        Ok(())
    }

    pub fn set_format(&mut self, format: ImageFormat) -> Result<(), ConfigError> {
        self.general()?.insert("format", value(format.name()));
        Ok(())
    }

    pub fn set_quality(&mut self, quality: u8) -> Result<(), ConfigError> {
        self.general()?.insert("quality", value(i64::from(quality)));
        Ok(())
    }

    pub fn set_notifications(&mut self, on: bool) -> Result<(), ConfigError> {
        self.general()?.insert("notifications", value(on));
        Ok(())
    }

    pub fn set_confirm_region(&mut self, on: bool) -> Result<(), ConfigError> {
        self.general()?.insert("confirm_region", value(on));
        Ok(())
    }

    pub fn set_hotkeys(&mut self, on: bool) -> Result<(), ConfigError> {
        self.general()?.insert("hotkeys", value(on));
        Ok(())
    }

    /// Adds a workflow after the others.
    pub fn add_workflow(&mut self, workflow: &Workflow) -> Result<(), ConfigError> {
        self.write_default_workflows();
        self.push_workflow(workflow)
    }

    /// Changes the workflow called `name`, which may include its name.
    pub fn update_workflow(&mut self, name: &str, workflow: &Workflow) -> Result<(), ConfigError> {
        self.write_default_workflows();
        let table = self.table(WORKFLOWS, name)?;
        apply(table, workflow_fields(workflow));
        Ok(())
    }

    pub fn remove_workflow(&mut self, name: &str) -> Result<(), ConfigError> {
        self.write_default_workflows();
        let index = self.index_of(WORKFLOWS, name)?;
        let workflows = self.tables(WORKFLOWS)?;
        workflows.remove(index);
        if workflows.is_empty() {
            // Without the key, the default workflows would come back.
            self.doc.insert("workflows", value(Array::new()));
        }
        Ok(())
    }

    /// Writes the default workflows out, if the file doesn't mention workflows yet.
    fn write_default_workflows(&mut self) {
        if !self.doc.contains_key("workflows") {
            for workflow in Workflow::defaults() {
                self.push_workflow(&workflow)
                    .expect("there's nothing in the way");
            }
        }
    }

    fn push_workflow(&mut self, workflow: &Workflow) -> Result<(), ConfigError> {
        let mut table = Table::new();
        apply(&mut table, workflow_fields(workflow));
        self.push(WORKFLOWS, table)
    }

    /// Adds a table to the end of a list, starting the list if there's none.
    fn push(&mut self, list: (&str, &str), table: Table) -> Result<(), ConfigError> {
        let empty = match self.doc.get(list.0) {
            None => true,
            Some(item) => item.as_array().is_some_and(Array::is_empty),
        };
        if empty {
            self.doc.remove(list.0);
            let mut tables = ArrayOfTables::new();
            tables.push(table);
            self.doc.insert(list.0, Item::ArrayOfTables(tables));
        } else {
            self.tables(list)?.push(table);
        }
        Ok(())
    }

    /// Turns an uploader on or off. On is the default, so it's written by leaving the setting
    /// out.
    pub fn set_enabled(&mut self, name: &str, enabled: bool) -> Result<(), ConfigError> {
        let table = self.table(UPLOADERS, name)?;
        match enabled {
            true => drop(table.remove("enabled")),
            false => table["enabled"] = value(false),
        }
        Ok(())
    }

    pub fn move_uploader(&mut self, name: &str, direction: Direction) -> Result<(), ConfigError> {
        let from = self.index_of(UPLOADERS, name)?;
        let uploaders = self.tables(UPLOADERS)?;
        let to = match direction {
            Direction::Up => from.checked_sub(1),
            Direction::Down => Some(from + 1).filter(|to| *to < uploaders.len()),
        }
        .ok_or_else(|| ConfigError::Edit(format!("“{name}” can't move further")))?;
        let table = uploaders.remove(from);
        uploaders.insert(to, table);
        // Tables are written in the order of their positions in the file as it was read. Without
        // positions, the uploaders are written in their new order, where the first one was.
        for table in uploaders.iter_mut() {
            clear_positions(table);
        }
        Ok(())
    }

    /// Adds an uploader after the others, so it's tried last.
    pub fn add_uploader(&mut self, settings: &UploaderSettings) -> Result<(), ConfigError> {
        let mut table = Table::new();
        table.insert("name", value(&settings.name));
        table.insert("type", value(settings.kind.type_name()));
        apply(&mut table, fields(settings));
        self.push(UPLOADERS, table)
    }

    /// Changes the settings of the uploader called `name`, which may include its name. Its type
    /// can't change.
    pub fn update_uploader(
        &mut self,
        name: &str,
        settings: &UploaderSettings,
    ) -> Result<(), ConfigError> {
        let table = self.table(UPLOADERS, name)?;
        let kind = settings.kind.type_name();
        if table.get("type").and_then(Item::as_str) != Some(kind) {
            return Err(ConfigError::Edit(format!(
                "“{name}” isn't a `{kind}` uploader"
            )));
        }
        apply(table, fields(settings));
        Ok(())
    }

    pub fn remove_uploader(&mut self, name: &str) -> Result<(), ConfigError> {
        let index = self.index_of(UPLOADERS, name)?;
        let uploaders = self.tables(UPLOADERS)?;
        uploaders.remove(index);
        if uploaders.is_empty() {
            self.doc.remove("uploaders");
        }
        Ok(())
    }

    /// The changed file's text, with the config it holds.
    pub fn finish(&self) -> Result<(String, Config), ConfigError> {
        let text = self.doc.to_string();
        let config = Config::parse(&text)?;
        Ok((text, config))
    }

    /// The `[general]` table, added before the uploaders if it isn't there.
    fn general(&mut self) -> Result<&mut dyn TableLike, ConfigError> {
        let root = self.doc.as_table_mut();
        if !root.contains_key("general") {
            let mut general = Table::new();
            // Before any table read from the file, which are numbered from 0 up.
            general.set_position(Some(-1));
            root.insert("general", Item::Table(general));
        }
        root.get_mut("general")
            .and_then(Item::as_table_like_mut)
            .ok_or_else(|| ConfigError::Edit("`general` isn't a table".to_owned()))
    }

    fn tables(&mut self, (key, noun): (&str, &str)) -> Result<&mut ArrayOfTables, ConfigError> {
        self.doc
            .get_mut(key)
            .and_then(Item::as_array_of_tables_mut)
            .ok_or_else(|| {
                ConfigError::Edit(format!("the {noun}s aren't written as [[{key}]] tables"))
            })
    }

    fn index_of(&mut self, list: (&str, &str), name: &str) -> Result<usize, ConfigError> {
        self.tables(list)?
            .iter()
            .position(|table| table.get("name").and_then(Item::as_str) == Some(name))
            .ok_or_else(|| ConfigError::Edit(format!("there's no {} called “{name}”", list.1)))
    }

    /// The table in `list` with this name.
    fn table(&mut self, list: (&str, &str), name: &str) -> Result<&mut Table, ConfigError> {
        let index = self.index_of(list, name)?;
        Ok(self
            .tables(list)?
            .get_mut(index)
            .expect("index_of found it"))
    }
}

/// A setting as a form gives it.
enum Field<'a> {
    Value(Value),
    /// A value that's the default, which is written by leaving the setting out. It stays if it's
    /// written already.
    Default(Value),
    /// An optional setting that's not set.
    Absent,
    Map(&'a BTreeMap<String, String>),
}

impl Field<'_> {
    fn defaulted(value: impl Into<Value>, is_default: bool) -> Self {
        match is_default {
            true => Self::Default(value.into()),
            false => Self::Value(value.into()),
        }
    }

    fn optional(value: Option<&str>) -> Self {
        value.map_or(Self::Absent, |value| Self::Value(value.into()))
    }
}

/// The settings a form shows, in the order a new uploader's are written.
fn fields(settings: &UploaderSettings) -> Vec<(&'static str, Field<'_>)> {
    let mut fields = vec![("name", Field::Value(settings.name.as_str().into()))];
    match &settings.kind {
        UploaderKind::Http(http) => {
            let default = HttpConfig::default();
            fields.extend([
                (
                    "request_url",
                    Field::Value(http.request_url.as_str().into()),
                ),
                (
                    "method",
                    Field::defaulted(http.method.name(), http.method == default.method),
                ),
                ("parameters", Field::Map(&http.parameters)),
                ("headers", Field::Map(&http.headers)),
                (
                    "body",
                    Field::defaulted(http.body.name(), http.body == default.body),
                ),
                ("arguments", Field::Map(&http.arguments)),
                (
                    "file_form_name",
                    Field::defaulted(
                        http.file_form_name.as_str(),
                        http.file_form_name == default.file_form_name,
                    ),
                ),
                (
                    "url",
                    Field::defaulted(http.url.as_str(), http.url == default.url),
                ),
                (
                    "deletion_url",
                    Field::optional(http.deletion_url.as_deref()),
                ),
                (
                    "error_message",
                    Field::optional(http.error_message.as_deref()),
                ),
            ]);
        }
        UploaderKind::S3(s3) => {
            let default = S3Config::default();
            fields.extend([
                ("endpoint", Field::Value(s3.endpoint.as_str().into())),
                (
                    "region",
                    Field::defaulted(s3.region.as_str(), s3.region == default.region),
                ),
                ("bucket", Field::Value(s3.bucket.as_str().into())),
                (
                    "path_style",
                    Field::defaulted(s3.path_style, s3.path_style == default.path_style),
                ),
                (
                    "access_key_id",
                    Field::Value(s3.access_key_id.as_str().into()),
                ),
                (
                    "secret_access_key",
                    Field::Value(s3.secret_access_key.as_str().into()),
                ),
                (
                    "key",
                    Field::defaulted(s3.key.as_str(), s3.key == default.key),
                ),
                ("public_url", Field::optional(s3.public_url.as_deref())),
                ("acl", Field::optional(s3.acl.as_deref())),
            ]);
        }
    }
    fields.extend([
        (
            "timeout",
            Field::defaulted(
                i64::try_from(settings.timeout).unwrap_or(i64::MAX),
                settings.timeout == DEFAULT_TIMEOUT.as_secs(),
            ),
        ),
        (
            "retries",
            Field::defaulted(
                i64::from(settings.retries),
                settings.retries == DEFAULT_RETRIES,
            ),
        ),
    ]);
    fields
}

/// A workflow's settings, in the order a new one's are written.
fn workflow_fields(workflow: &Workflow) -> Vec<(&'static str, Field<'static>)> {
    let steps: Array = workflow
        .steps()
        .into_iter()
        .map(|step| step.name())
        .collect();
    vec![
        ("name", Field::Value(workflow.name.as_str().into())),
        ("mode", Field::Value(workflow.mode.name().into())),
        (
            "delay",
            Field::defaulted(i64::from(workflow.delay), workflow.delay == 0),
        ),
        (
            "confirm",
            workflow
                .confirm
                .map_or(Field::Absent, |confirm| Field::Value(confirm.into())),
        ),
        ("steps", Field::Value(steps.into())),
    ]
}

/// Writes the fields into an uploader's or workflow's table, touching only what changed. Settings that aren't
/// fields, such as `enabled`, are left alone.
fn apply(table: &mut Table, fields: Vec<(&str, Field<'_>)>) {
    for (key, field) in fields {
        match field {
            Field::Value(new) => set_value(table, key, new),
            Field::Default(new) => {
                let written = table.get(key).and_then(Item::as_value);
                if !written.is_some_and(|old| same_value(old, &new)) {
                    table.remove(key);
                }
            }
            Field::Absent => drop(table.remove(key)),
            Field::Map(map) => set_map(table, key, map),
        }
    }
}

/// Sets `key` to `new` unless it already has that value, keeping any comment after the old one.
fn set_value(table: &mut dyn TableLike, key: &str, mut new: Value) {
    match table.get_mut(key).and_then(Item::as_value_mut) {
        Some(old) if same_value(old, &new) => {}
        Some(old) => {
            *new.decor_mut() = old.decor().clone();
            *old = new;
        }
        None => drop(table.insert(key, Item::Value(new))),
    }
}

/// Makes the table under `key`, such as `headers`, hold `map`. A table that ends up empty is
/// removed, and a new one is written as its own `[uploaders.KEY]` section.
fn set_map(table: &mut Table, key: &str, map: &BTreeMap<String, String>) {
    if map.is_empty() {
        table.remove(key);
        return;
    }
    let inline = table.get(key).and_then(Item::as_inline_table).is_some();
    match table.get_mut(key).and_then(Item::as_table_like_mut) {
        Some(written) => {
            let stale: Vec<String> = written
                .iter()
                .map(|(name, _)| name.to_owned())
                .filter(|name| !map.contains_key(name))
                .collect();
            let added = map.keys().any(|name| !written.contains_key(name));
            for name in &stale {
                written.remove(name);
            }
            for (name, text) in map {
                set_value(written, name, text.as_str().into());
            }
            // Spacing in `{ ... }` is per entry, so entries added or removed leave it uneven.
            if inline && (added || !stale.is_empty()) {
                written.fmt();
            }
        }
        None => {
            let mut section = Table::new();
            for (name, text) in map {
                section.insert(name, value(text.as_str()));
            }
            table.insert(key, Item::Table(section));
        }
    }
}

/// Whether two values mean the same, however they're written. The only lists are workflows' steps,
/// whose order doesn't matter.
fn same_value(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::String(a), Value::String(b)) => a.value() == b.value(),
        (Value::Integer(a), Value::Integer(b)) => a.value() == b.value(),
        (Value::Boolean(a), Value::Boolean(b)) => a.value() == b.value(),
        (Value::Array(a), Value::Array(b)) => {
            a.len() == b.len() && a.iter().all(|a| b.iter().any(|b| same_value(a, b)))
        }
        _ => false,
    }
}

fn clear_positions(table: &mut Table) {
    table.set_position(None);
    for (_, item) in table.iter_mut() {
        match item {
            Item::Table(nested) => clear_positions(nested),
            Item::ArrayOfTables(nested) => nested.iter_mut().for_each(clear_positions),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FILE: &str = r#"# My uploaders
version = 1

# The one I trust most.
[[uploaders]]
name = "a"
type = "http"
request_url = "https://a.example/"

[uploaders.headers]
Authorization = "{secret:a}"

[[uploaders]]
name = "b"
type = "http"
request_url = "https://b.example/" # inline comment
enabled = false

[[uploaders]]
name = "c"
type = "http"
request_url = "https://c.example/"
"#;

    fn edited(change: impl FnOnce(&mut ConfigEditor) -> Result<(), ConfigError>) -> String {
        let mut editor = ConfigEditor::new(Some(FILE)).unwrap();
        change(&mut editor).unwrap();
        editor.finish().unwrap().0
    }

    fn names(text: &str) -> Vec<String> {
        Config::parse(text)
            .unwrap()
            .uploaders
            .into_iter()
            .map(|uploader| uploader.name)
            .collect()
    }

    #[test]
    fn general_settings_go_in_a_table_before_the_uploaders() {
        let text = edited(|editor| {
            editor.set_save_folder(Some("~/Pictures/Shots"))?;
            editor.set_notifications(false)?;
            editor.set_confirm_region(true)
        });
        assert!(text.starts_with("# My uploaders\nversion = 1\n"), "{text}");
        let general = text.find("[general]").unwrap();
        assert!(general < text.find("[[uploaders]]").unwrap(), "{text}");
        let config = Config::parse(&text).unwrap();
        assert_eq!(
            config.general.save_folder.as_deref(),
            Some("~/Pictures/Shots")
        );
        assert!(!config.general.notifications);
        assert!(config.general.confirm_region);
        assert_eq!(names(&text), ["a", "b", "c"]);
        // Changing a setting again replaces it rather than adding another.
        let mut editor = ConfigEditor::new(Some(&text)).unwrap();
        editor.set_notifications(true).unwrap();
        let again = editor.finish().unwrap().0;
        assert_eq!(again.matches("notifications").count(), 1);
        // Going back to the default folder leaves the setting out.
        let mut editor = ConfigEditor::new(Some(&again)).unwrap();
        editor.set_save_folder(None).unwrap();
        let (text, config) = editor.finish().unwrap();
        assert!(!text.contains("save_folder"), "{text}");
        assert_eq!(config.general.save_folder, None);
    }

    #[test]
    fn names_and_formats_are_written_to_the_general_table() {
        let mut editor = ConfigEditor::new(Some("version = 1\n")).unwrap();
        editor.set_file_name(Some("Shot_{date} \\{1\\}")).unwrap();
        editor.set_format(ImageFormat::Webp).unwrap();
        editor.set_quality(80).unwrap();
        let (text, config) = editor.finish().unwrap();
        assert_eq!(
            text,
            "version = 1\n\n[general]\nfile_name = 'Shot_{date} \\{1\\}'\nformat = \"webp\"\nquality = 80\n"
        );
        assert_eq!(config.general.file_name.source(), r"Shot_{date} \{1\}");
        assert_eq!(config.general.format, ImageFormat::Webp);
        assert_eq!(config.general.quality, 80);
        let mut editor = ConfigEditor::new(Some(&text)).unwrap();
        editor.set_file_name(None).unwrap();
        let (text, config) = editor.finish().unwrap();
        assert!(!text.contains("file_name"), "{text}");
        assert_eq!(config.general.file_name, Default::default());
    }

    #[test]
    fn an_invalid_file_name_isnt_written() {
        let mut editor = ConfigEditor::new(Some("version = 1\n")).unwrap();
        editor.set_file_name(Some("{app}")).unwrap();
        let err = editor.finish().unwrap_err().to_string();
        assert!(err.contains("`{app}` isn't a placeholder"), "{err}");
    }

    #[test]
    fn a_missing_file_starts_a_config() {
        let mut editor = ConfigEditor::new(None).unwrap();
        editor.set_notifications(false).unwrap();
        let (text, config) = editor.finish().unwrap();
        assert_eq!(text, "version = 1\n\n[general]\nnotifications = false\n");
        assert!(!config.general.notifications);
    }

    #[test]
    fn uploaders_turn_on_and_off() {
        let text = edited(|editor| {
            editor.set_enabled("a", false)?;
            editor.set_enabled("b", true)
        });
        let config = Config::parse(&text).unwrap();
        assert!(!config.uploaders[0].enabled);
        assert!(config.uploaders[1].enabled);
        assert!(text.contains("request_url = \"https://b.example/\" # inline comment\n"));
        assert!(!text.contains("enabled = true"), "{text}");
    }

    #[test]
    fn uploaders_move_with_their_tables_and_comments() {
        let text = edited(|editor| editor.move_uploader("a", Direction::Down));
        assert_eq!(names(&text), ["b", "a", "c"]);
        // The headers and the comment go with “a”.
        let a = text.find("# The one I trust most.").unwrap();
        let headers = text.find("[uploaders.headers]").unwrap();
        let b = text.find("name = \"b\"").unwrap();
        let c = text.find("name = \"c\"").unwrap();
        assert!(b < a && a < headers && headers < c, "{text}");
        let config = Config::parse(&text).unwrap();
        assert_eq!(config.uploaders[1].uploader.secret_names(), ["a"]);

        let text = edited(|editor| {
            editor.move_uploader("c", Direction::Up)?;
            editor.move_uploader("c", Direction::Up)
        });
        assert_eq!(names(&text), ["c", "a", "b"]);
    }

    #[test]
    fn uploaders_cant_move_past_the_ends() {
        let mut editor = ConfigEditor::new(Some(FILE)).unwrap();
        assert!(editor.move_uploader("a", Direction::Up).is_err());
        assert!(editor.move_uploader("c", Direction::Down).is_err());
        assert!(editor.move_uploader("nope", Direction::Down).is_err());
    }

    #[test]
    fn uploaders_are_removed_by_name() {
        let text = edited(|editor| editor.remove_uploader("b"));
        assert_eq!(names(&text), ["a", "c"]);
        let none = edited(|editor| {
            editor.remove_uploader("a")?;
            editor.remove_uploader("b")?;
            editor.remove_uploader("c")
        });
        assert!(names(&none).is_empty());
        assert!(!none.contains("[[uploaders]]"), "{none}");
    }

    #[test]
    fn changes_that_break_the_config_are_refused() {
        let text = "version = 1\n[general]\nsave_folder = \"/ok\"\n";
        let mut editor = ConfigEditor::new(Some(text)).unwrap();
        editor.set_save_folder(Some("relative/path")).unwrap();
        assert!(editor.finish().is_err());
    }

    fn http(name: &str) -> UploaderSettings {
        UploaderSettings::new(
            name,
            UploaderKind::Http(HttpConfig {
                request_url: "https://d.example/up".to_owned(),
                headers: BTreeMap::from([(
                    "Authorization".to_owned(),
                    "{secret:d-auth}".to_owned(),
                )]),
                url: "{json:data.link}".to_owned(),
                ..HttpConfig::default()
            }),
        )
    }

    fn settings_of(text: &str, name: &str) -> UploaderSettings {
        Config::parse(text)
            .unwrap()
            .uploaders
            .iter()
            .find(|uploader| uploader.name == name)
            .unwrap()
            .settings()
    }

    #[test]
    fn added_uploaders_go_last_with_only_what_isnt_default() {
        let text = edited(|editor| editor.add_uploader(&http("d")));
        assert!(text.starts_with(FILE), "{text}");
        assert_eq!(
            &text[FILE.len()..],
            r#"
[[uploaders]]
name = "d"
type = "http"
request_url = "https://d.example/up"
url = "{json:data.link}"

[uploaders.headers]
Authorization = "{secret:d-auth}"
"#
        );
        assert_eq!(names(&text), ["a", "b", "c", "d"]);
        assert_eq!(settings_of(&text, "d"), http("d"));
    }

    #[test]
    fn adding_to_no_file_starts_one() {
        let mut editor = ConfigEditor::new(None).unwrap();
        editor.add_uploader(&http("only")).unwrap();
        let (text, config) = editor.finish().unwrap();
        assert!(
            text.starts_with("version = 1\n\n[[uploaders]]\nname = \"only\""),
            "{text}"
        );
        assert_eq!(config.uploaders.len(), 1);
    }

    #[test]
    fn added_uploaders_need_their_own_name() {
        let mut editor = ConfigEditor::new(Some(FILE)).unwrap();
        editor.add_uploader(&http("a")).unwrap();
        let err = editor.finish().unwrap_err().to_string();
        assert!(err.contains("same name"), "{err}");
    }

    #[test]
    fn s3_uploaders_are_added_too() {
        let settings = UploaderSettings::new(
            "bucket",
            UploaderKind::S3(S3Config {
                endpoint: "https://s3.example.com".to_owned(),
                bucket: "shots".to_owned(),
                access_key_id: "AKIA".to_owned(),
                secret_access_key: "{secret:bucket-key}".to_owned(),
                path_style: true,
                ..S3Config::default()
            }),
        );
        let text = edited(|editor| editor.add_uploader(&settings));
        assert!(
            text.ends_with(
                "name = \"bucket\"\ntype = \"s3\"\nendpoint = \"https://s3.example.com\"\n\
                 bucket = \"shots\"\npath_style = true\naccess_key_id = \"AKIA\"\n\
                 secret_access_key = \"{secret:bucket-key}\"\n"
            ),
            "{text}"
        );
        assert_eq!(settings_of(&text, "bucket"), settings);
    }

    #[test]
    fn updates_only_touch_what_changed() {
        let file = r#"version = 1

[[uploaders]]
name = "a"
type = "http"
# Where uploads go.
request_url = "https://a.example/" # the old host
timeout = 60
retries = 3
enabled = false

[uploaders.headers]
Authorization = "{secret:a}" # mine
Accept = "*/*"
"#;
        let mut settings = settings_of(file, "a");
        let UploaderKind::Http(http) = &mut settings.kind else {
            panic!("an http uploader")
        };
        http.request_url = "https://new.example/".to_owned();
        http.headers.remove("Accept");
        http.headers
            .insert("X-Album".to_owned(), "shots".to_owned());
        http.deletion_url = Some("{json:delete}".to_owned());
        settings.name = "renamed".to_owned();
        settings.retries = 1;

        let mut editor = ConfigEditor::new(Some(file)).unwrap();
        editor.update_uploader("a", &settings).unwrap();
        let (text, config) = editor.finish().unwrap();
        assert_eq!(
            text,
            r#"version = 1

[[uploaders]]
name = "renamed"
type = "http"
# Where uploads go.
request_url = "https://new.example/" # the old host
timeout = 60
enabled = false
deletion_url = "{json:delete}"

[uploaders.headers]
Authorization = "{secret:a}" # mine
X-Album = "shots"
"#
        );
        assert!(!config.uploaders[0].enabled);
        assert_eq!(config.uploaders[0].settings(), settings);
    }

    #[test]
    fn unchanged_settings_leave_the_file_as_it_is() {
        let mut editor = ConfigEditor::new(Some(FILE)).unwrap();
        for name in ["a", "b", "c"] {
            editor
                .update_uploader(name, &settings_of(FILE, name))
                .unwrap();
        }
        assert_eq!(editor.finish().unwrap().0, FILE);
    }

    #[test]
    fn headers_can_be_added_to_an_uploader_without_any() {
        let mut settings = settings_of(FILE, "c");
        let UploaderKind::Http(http) = &mut settings.kind else {
            panic!("an http uploader")
        };
        http.headers
            .insert("Authorization".to_owned(), "{secret:c}".to_owned());
        let text = edited(|editor| editor.update_uploader("c", &settings));
        assert!(
            text.ends_with(
                "name = \"c\"\ntype = \"http\"\nrequest_url = \"https://c.example/\"\n\n\
                 [uploaders.headers]\nAuthorization = \"{secret:c}\"\n"
            ),
            "{text}"
        );
        assert_eq!(settings_of(&text, "c"), settings);
    }

    #[test]
    fn inline_headers_stay_inline() {
        let file = "version = 1\n[[uploaders]]\nname = \"a\"\ntype = \"http\"\nrequest_url = \"https://a.example/\"\nheaders = { A = \"1\", B = \"2\" }\n";
        let mut settings = settings_of(file, "a");
        let UploaderKind::Http(http) = &mut settings.kind else {
            panic!("an http uploader")
        };
        http.headers.remove("A");
        http.headers.insert("C".to_owned(), "3".to_owned());
        let mut editor = ConfigEditor::new(Some(file)).unwrap();
        editor.update_uploader("a", &settings).unwrap();
        let text = editor.finish().unwrap().0;
        assert!(
            text.contains("headers = { B = \"2\", C = \"3\" }"),
            "{text}"
        );
    }

    #[test]
    fn the_type_cant_change() {
        let mut editor = ConfigEditor::new(Some(FILE)).unwrap();
        let mut settings = UploaderSettings::new("a", UploaderKind::S3(S3Config::default()));
        settings.name = "a".to_owned();
        let err = editor
            .update_uploader("a", &settings)
            .unwrap_err()
            .to_string();
        assert!(err.contains("isn't a `s3` uploader"), "{err}");
    }

    #[test]
    fn inline_uploaders_are_reported() {
        let text = "version = 1\nuploaders = []\n";
        let mut editor = ConfigEditor::new(Some(text)).unwrap();
        let err = editor.remove_uploader("a").unwrap_err().to_string();
        assert!(err.contains("[[uploaders]]"), "{err}");
    }

    const WORKFLOW_FILE: &str = r#"version = 1

[[workflows]]
name = "one"
mode = "region"
steps = ["notify", "copy-image", "save"] # in my order

# For the wiki.
[[workflows]]
name = "two"
mode = "window"
steps = ["upload", "copy-link"]

[[uploaders]]
name = "a"
type = "http"
request_url = "https://a.example/"
"#;

    fn workflow_names(text: &str) -> Vec<String> {
        let config = Config::parse(text).unwrap();
        config.workflows.into_iter().map(|w| w.name).collect()
    }

    #[test]
    fn workflows_are_added_changed_and_removed() {
        let mut editor = ConfigEditor::new(Some(WORKFLOW_FILE)).unwrap();
        let config = Config::parse(WORKFLOW_FILE).unwrap();
        // Nothing changed, so neither does the file, even though the steps are out of order.
        for workflow in &config.workflows {
            editor.update_workflow(&workflow.name, workflow).unwrap();
        }
        assert_eq!(editor.finish().unwrap().0, WORKFLOW_FILE);

        let mut changed = config.workflows[0].clone();
        changed.name = "first".to_owned();
        changed.delay = 5;
        changed.confirm = Some(true);
        changed.notify = false;
        editor.update_workflow("one", &changed).unwrap();
        let added = Workflow::new("three");
        editor.add_workflow(&added).unwrap();
        let (text, config) = editor.finish().unwrap();
        assert_eq!(config.workflows[0], changed);
        assert_eq!(config.workflows[2], added);
        assert_eq!(
            text,
            r#"version = 1

[[workflows]]
name = "first"
mode = "region"
steps = ["save", "copy-image"] # in my order
delay = 5
confirm = true

# For the wiki.
[[workflows]]
name = "two"
mode = "window"
steps = ["upload", "copy-link"]

[[workflows]]
name = "three"
mode = "region"
steps = ["save", "copy-image", "notify"]

[[uploaders]]
name = "a"
type = "http"
request_url = "https://a.example/"
"#
        );

        editor.remove_workflow("two").unwrap();
        let text = editor.finish().unwrap().0;
        assert_eq!(workflow_names(&text), ["first", "three"]);
        assert!(!text.contains("wiki"), "{text}");
        assert!(editor.remove_workflow("two").is_err());
    }

    #[test]
    fn the_first_change_to_a_workflow_writes_the_default_ones() {
        let mut editor = ConfigEditor::new(Some(FILE)).unwrap();
        editor.add_workflow(&Workflow::new("mine")).unwrap();
        let (text, config) = editor.finish().unwrap();
        let mut expected = Workflow::defaults();
        expected.push(Workflow::new("mine"));
        assert_eq!(config.workflows, expected);
        assert!(text.starts_with(FILE), "{text}");

        let mut editor = ConfigEditor::new(None).unwrap();
        editor.remove_workflow("window-save").unwrap();
        let names = workflow_names(&editor.finish().unwrap().0);
        assert_eq!(names.len(), expected.len() - 2);
        assert!(!names.contains(&"window-save".to_owned()));
    }

    #[test]
    fn removing_every_workflow_doesnt_bring_the_default_ones_back() {
        let mut editor = ConfigEditor::new(Some(WORKFLOW_FILE)).unwrap();
        editor.remove_workflow("one").unwrap();
        editor.remove_workflow("two").unwrap();
        let (text, config) = editor.finish().unwrap();
        assert!(config.workflows.is_empty(), "{text}");
        // The file can still be added to.
        let mut editor = ConfigEditor::new(Some(&text)).unwrap();
        editor.add_workflow(&Workflow::new("again")).unwrap();
        editor.set_hotkeys(true).unwrap();
        let (text, config) = editor.finish().unwrap();
        assert_eq!(workflow_names(&text), ["again"]);
        assert!(config.general.hotkeys);
        assert_eq!(config.uploaders.len(), 1);
    }

    #[test]
    fn workflows_need_their_own_name() {
        let mut editor = ConfigEditor::new(None).unwrap();
        editor.add_workflow(&Workflow::new("region-save")).unwrap();
        let err = editor.finish().unwrap_err().to_string();
        assert!(err.contains("same name"), "{err}");
    }
}
