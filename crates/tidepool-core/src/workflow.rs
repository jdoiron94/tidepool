//! Workflows: what to capture and what to do with it, under a name that hotkeys and
//! `tidepool run NAME` use (ADR-0003, ADR-0014).

use std::{borrow::Cow, fmt::Write as _};

use serde::Deserialize;

/// The longest a workflow can wait before capturing, in seconds.
pub const MAX_DELAY: u32 = 60;

/// What a workflow captures.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CaptureMode {
    /// An area the user selects.
    #[default]
    Region,
    /// A window the user picks.
    Window,
    /// The monitor under the pointer.
    Monitor,
    /// Every monitor, as one image.
    Desktop,
}

impl CaptureMode {
    pub const ALL: [Self; 4] = [Self::Region, Self::Window, Self::Monitor, Self::Desktop];

    /// The name the config file and the command line use.
    pub fn name(self) -> &'static str {
        match self {
            Self::Region => "region",
            Self::Window => "window",
            Self::Monitor => "monitor",
            Self::Desktop => "desktop",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Region => "Region",
            Self::Window => "Window",
            Self::Monitor => "Monitor",
            Self::Desktop => "Desktop",
        }
    }
}

/// Something done with a capture. Steps always run in this order, since each can need the ones
/// before it, so the order they're written in doesn't matter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Step {
    /// Save it to the save folder. Without this, it's only kept in the history.
    Save,
    /// Copy the image.
    CopyImage,
    /// Upload it with the uploaders set up in the config.
    Upload,
    /// Copy the link to the upload, or the image if the upload fails.
    CopyLink,
    /// Show a notification when it's done.
    Notify,
}

impl Step {
    /// The name the config file uses.
    pub fn name(self) -> &'static str {
        match self {
            Self::Save => "save",
            Self::CopyImage => "copy-image",
            Self::Upload => "upload",
            Self::CopyLink => "copy-link",
            Self::Notify => "notify",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Save => "save",
            Self::CopyImage => "copy the image",
            Self::Upload => "upload",
            Self::CopyLink => "copy the link",
            Self::Notify => "notify",
        }
    }
}

/// What a capture leaves on the clipboard.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ToCopy {
    #[default]
    Image,
    /// The link to its upload, or the image if the upload fails.
    Link,
    Nothing,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Workflow {
    /// Unique among the workflows.
    pub name: String,
    pub mode: CaptureMode,
    /// Seconds to wait before capturing.
    pub delay: u32,
    /// Whether a region waits for Enter before it's captured, or `None` to do as the general
    /// settings say.
    pub confirm: Option<bool>,
    pub save: bool,
    pub upload: bool,
    pub copy: ToCopy,
    pub notify: bool,
}

impl Workflow {
    /// A workflow that saves and copies a region, for a form to start from.
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            mode: CaptureMode::Region,
            delay: 0,
            confirm: None,
            save: true,
            upload: false,
            copy: ToCopy::Image,
            notify: true,
        }
    }

    /// The workflows there are until the config file has its own.
    pub fn defaults() -> Vec<Self> {
        [
            CaptureMode::Region,
            CaptureMode::Window,
            CaptureMode::Monitor,
        ]
        .into_iter()
        .flat_map(|mode| {
            let save = Self {
                mode,
                ..Self::new(format!("{}-save", mode.name()))
            };
            let upload = Self {
                name: format!("{}-upload", mode.name()),
                upload: true,
                copy: ToCopy::Link,
                ..save.clone()
            };
            [save, upload]
        })
        .collect()
    }

    /// The steps to write in the config file, in the order they run.
    pub fn steps(&self) -> Vec<Step> {
        [
            (Step::Save, self.save),
            (Step::CopyImage, self.copy == ToCopy::Image),
            (Step::Upload, self.upload),
            (Step::CopyLink, self.copy == ToCopy::Link),
            (Step::Notify, self.notify),
        ]
        .into_iter()
        .filter_map(|(step, included)| included.then_some(step))
        .collect()
    }

    /// Takes on the steps listed in the config file.
    pub(crate) fn set_steps(&mut self, steps: &[Step]) -> Result<(), String> {
        let has = |step| steps.contains(&step);
        if let Some(step) = steps
            .iter()
            .enumerate()
            .find_map(|(index, step)| steps[..index].contains(step).then_some(step))
        {
            return Err(format!("the step `{}` is listed twice", step.name()));
        }
        self.save = has(Step::Save);
        self.upload = has(Step::Upload);
        self.notify = has(Step::Notify);
        self.copy = match (has(Step::CopyImage), has(Step::CopyLink)) {
            (true, true) => {
                return Err(
                    "`copy-image` and `copy-link` can't both be steps: the clipboard holds one \
                     or the other"
                        .to_owned(),
                );
            }
            (true, false) => ToCopy::Image,
            (false, true) => ToCopy::Link,
            (false, false) => ToCopy::Nothing,
        };
        Ok(())
    }

    /// Checks that the workflow makes sense, or says why it doesn't.
    pub fn check(&self) -> Result<(), String> {
        if self.name.trim().is_empty() {
            return Err("the name is empty".to_owned());
        }
        if self.name.starts_with('-') {
            // `tidepool run` would take it for an option.
            return Err("the name can't start with a hyphen".to_owned());
        }
        if self.name.chars().any(char::is_control) {
            return Err("the name can't contain control characters".to_owned());
        }
        if self.delay > MAX_DELAY {
            return Err(format!(
                "the delay must be from 0 to {MAX_DELAY} seconds, not {}",
                self.delay
            ));
        }
        if self.confirm.is_some() && self.mode != CaptureMode::Region {
            return Err("only a region can be confirmed".to_owned());
        }
        if self.copy == ToCopy::Link && !self.upload {
            return Err("copying the link needs the capture to be uploaded".to_owned());
        }
        if !self.save && !self.upload && self.copy == ToCopy::Nothing {
            return Err("the capture has to be saved, uploaded or copied".to_owned());
        }
        Ok(())
    }

    /// What it does, such as “Region after 3 seconds · save, upload, copy the link, notify”.
    pub fn summary(&self) -> String {
        let mut summary = self.mode.label().to_owned();
        match self.delay {
            0 => {}
            1 => summary.push_str(" after 1 second"),
            delay => {
                let _ = write!(summary, " after {delay} seconds");
            }
        }
        let steps: Vec<&str> = self.steps().into_iter().map(Step::label).collect();
        let _ = write!(summary, " · {}", steps.join(", "));
        summary
    }

    /// The command that runs it, to bind to a key where the desktop has no global shortcuts for
    /// apps. `program` is what starts Tidepool from a shell: `tidepool`, or `flatpak run` and the
    /// app ID for the Flatpak.
    pub fn command(&self, program: &str) -> String {
        format!("{program} run {}", shell_quote(&self.name))
    }
}

/// Lines for Sway's config that bind each workflow to a key. They're commented out, since the
/// keys are the user's to choose.
pub fn sway_bindings(workflows: &[Workflow], program: &str) -> String {
    bindings(workflows, program, "$mod+Print", |command| {
        format!("bindsym KEY exec {command}")
    })
}

/// Lines for Hyprland's config that bind each workflow to a key, as [`sway_bindings`] does for
/// Sway.
pub fn hyprland_bindings(workflows: &[Workflow], program: &str) -> String {
    bindings(workflows, program, "SUPER, Print", |command| {
        format!("bind = KEY, exec, {command}")
    })
}

fn bindings(
    workflows: &[Workflow],
    program: &str,
    example: &str,
    line: impl Fn(&str) -> String,
) -> String {
    let mut text = format!(
        "# Tidepool: remove the # in front of a workflow and change KEY, such as to {example}\n"
    );
    for workflow in workflows {
        let _ = writeln!(text, "# {}", line(&workflow.command(program)));
    }
    text
}

/// `text` as one word of a shell command.
fn shell_quote(text: &str) -> Cow<'_, str> {
    let plain = |c: char| c.is_ascii_alphanumeric() || "-_./:@%+".contains(c);
    if !text.is_empty() && text.chars().all(plain) {
        Cow::Borrowed(text)
    } else {
        Cow::Owned(format!("'{}'", text.replace('\'', r"'\''")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_defaults_save_or_upload_each_kind_of_capture() {
        let defaults = Workflow::defaults();
        let names: Vec<&str> = defaults.iter().map(|w| w.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "region-save",
                "region-upload",
                "window-save",
                "window-upload",
                "monitor-save",
                "monitor-upload"
            ]
        );
        for workflow in &defaults {
            workflow.check().unwrap();
        }
        assert_eq!(
            defaults[0].steps(),
            [Step::Save, Step::CopyImage, Step::Notify]
        );
        assert_eq!(
            defaults[1].steps(),
            [Step::Save, Step::Upload, Step::CopyLink, Step::Notify]
        );
    }

    #[test]
    fn workflows_that_make_no_sense_are_refused() {
        let problem = |change: fn(&mut Workflow)| {
            let mut workflow = Workflow::new("test");
            change(&mut workflow);
            workflow.check().unwrap_err()
        };
        assert!(problem(|w| w.name = "  ".to_owned()).contains("empty"));
        assert!(problem(|w| w.name = "-x".to_owned()).contains("hyphen"));
        assert!(problem(|w| w.name = "a\nb".to_owned()).contains("control"));
        assert!(problem(|w| w.delay = 61).contains("0 to 60"));
        assert!(problem(|w| w.copy = ToCopy::Link).contains("uploaded"));
        assert!(
            problem(|w| {
                w.save = false;
                w.copy = ToCopy::Nothing;
            })
            .contains("saved, uploaded or copied")
        );
        assert!(
            problem(|w| {
                w.mode = CaptureMode::Window;
                w.confirm = Some(true);
            })
            .contains("region")
        );
    }

    #[test]
    fn summaries_say_what_happens_in_order() {
        let mut workflow = Workflow::new("x");
        assert_eq!(workflow.summary(), "Region · save, copy the image, notify");
        workflow.mode = CaptureMode::Desktop;
        workflow.delay = 3;
        workflow.save = false;
        workflow.upload = true;
        workflow.copy = ToCopy::Link;
        workflow.notify = false;
        assert_eq!(
            workflow.summary(),
            "Desktop after 3 seconds · upload, copy the link"
        );
    }

    #[test]
    fn commands_quote_names_that_need_it() {
        let command = |name: &str| Workflow::new(name).command("tidepool");
        assert_eq!(command("region-upload"), "tidepool run region-upload");
        assert_eq!(command("Upload a region"), "tidepool run 'Upload a region'");
        assert_eq!(command("it's $HOME"), r"tidepool run 'it'\''s $HOME'");
    }

    #[test]
    fn commands_start_tidepool_the_way_they_are_told() {
        let flatpak = "flatpak run io.github.jdoiron94.Tidepool";
        assert_eq!(
            Workflow::new("Upload a region").command(flatpak),
            "flatpak run io.github.jdoiron94.Tidepool run 'Upload a region'"
        );
        assert!(
            sway_bindings(&[Workflow::new("region-save")], flatpak).contains(
                "\n# bindsym KEY exec flatpak run io.github.jdoiron94.Tidepool run region-save\n"
            )
        );
    }

    #[test]
    fn compositor_bindings_do_nothing_until_a_key_is_chosen() {
        let workflows = [Workflow::new("region-save"), Workflow::new("two words")];
        assert_eq!(
            sway_bindings(&workflows, "tidepool"),
            "# Tidepool: remove the # in front of a workflow and change KEY, such as to \
             $mod+Print\n\
             # bindsym KEY exec tidepool run region-save\n\
             # bindsym KEY exec tidepool run 'two words'\n"
        );
        assert!(
            hyprland_bindings(&workflows, "tidepool")
                .contains("\n# bind = KEY, exec, tidepool run region-save\n")
        );
    }
}
