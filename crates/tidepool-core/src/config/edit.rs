//! Changing the config file in place, as the settings window does (ADR-0011). Comments,
//! formatting and every setting not being changed are kept, and each result is read back as a
//! config before it's handed over to be written.
//!
//! Uploaders are picked by name, which is unique, rather than by position, so a change made by
//! hand while the settings window is open can't make it change the wrong uploader.

use toml_edit::{ArrayOfTables, DocumentMut, Item, Table, TableLike, value};

use super::{Config, ConfigError, VERSION};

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

    pub fn set_notifications(&mut self, on: bool) -> Result<(), ConfigError> {
        self.general()?.insert("notifications", value(on));
        Ok(())
    }

    pub fn set_confirm_region(&mut self, on: bool) -> Result<(), ConfigError> {
        self.general()?.insert("confirm_region", value(on));
        Ok(())
    }

    /// Turns an uploader on or off. On is the default, so it's written by leaving the setting
    /// out.
    pub fn set_enabled(&mut self, name: &str, enabled: bool) -> Result<(), ConfigError> {
        let table = self.uploader(name)?;
        match enabled {
            true => drop(table.remove("enabled")),
            false => table["enabled"] = value(false),
        }
        Ok(())
    }

    pub fn move_uploader(&mut self, name: &str, direction: Direction) -> Result<(), ConfigError> {
        let from = self.index_of(name)?;
        let uploaders = self.uploaders()?;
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

    pub fn remove_uploader(&mut self, name: &str) -> Result<(), ConfigError> {
        let index = self.index_of(name)?;
        let uploaders = self.uploaders()?;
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

    fn uploaders(&mut self) -> Result<&mut ArrayOfTables, ConfigError> {
        self.doc
            .get_mut("uploaders")
            .and_then(Item::as_array_of_tables_mut)
            .ok_or_else(|| {
                ConfigError::Edit("the uploaders aren't written as [[uploaders]] tables".to_owned())
            })
    }

    fn index_of(&mut self, name: &str) -> Result<usize, ConfigError> {
        self.uploaders()?
            .iter()
            .position(|table| table.get("name").and_then(Item::as_str) == Some(name))
            .ok_or_else(|| ConfigError::Edit(format!("there's no uploader called “{name}”")))
    }

    fn uploader(&mut self, name: &str) -> Result<&mut Table, ConfigError> {
        let index = self.index_of(name)?;
        Ok(self.uploaders()?.get_mut(index).expect("index_of found it"))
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

    #[test]
    fn inline_uploaders_are_reported() {
        let text = "version = 1\nuploaders = []\n";
        let mut editor = ConfigEditor::new(Some(text)).unwrap();
        let err = editor.remove_uploader("a").unwrap_err().to_string();
        assert!(err.contains("[[uploaders]]"), "{err}");
    }
}
