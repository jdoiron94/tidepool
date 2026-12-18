//! The form that adds and changes workflows, shown as a page of Preferences (ADR-0014).

use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;
use tidepool_core::workflow::{CaptureMode, MAX_DELAY, ToCopy, Workflow};

use crate::{
    form::{self, Shell, combo, entry, group, required},
    glib_text,
    hotkeys::{self, Status},
};

const COPIES: [ToCopy; 3] = [ToCopy::Image, ToCopy::Link, ToCopy::Nothing];
const CONFIRMS: [Option<bool>; 3] = [None, Some(true), Some(false)];

pub struct WorkflowForm {
    pub page: adw::NavigationPage,
    pub save_button: gtk::Button,
    pub cancel_button: gtk::Button,
    /// The workflow's name when the form opened, or `None` for a new workflow.
    pub original: Option<String>,
    banner: adw::Banner,
    name: adw::EntryRow,
    keys_group: adw::PreferencesGroup,
    keys_row: adw::ActionRow,
    /// Has the desktop ask which keys should run the workflow.
    pub keys_button: gtk::Button,
    mode: adw::ComboRow,
    delay: adw::SpinRow,
    confirm: adw::ComboRow,
    save: adw::SwitchRow,
    upload: adw::SwitchRow,
    copy: adw::ComboRow,
    notify: adw::SwitchRow,
}

impl WorkflowForm {
    /// A form for a new workflow.
    pub fn new_workflow() -> Rc<Self> {
        Self::new(&Workflow::new(""), false)
    }

    /// A form that changes `workflow`.
    pub fn existing(workflow: &Workflow) -> Rc<Self> {
        Self::new(workflow, true)
    }

    fn new(workflow: &Workflow, exists: bool) -> Rc<Self> {
        let original = exists.then(|| workflow.name.clone());
        let page = adw::PreferencesPage::new();

        let name = entry("Name", &workflow.name);
        page.add(&group(
            None,
            Some(
                "The name is also what “tidepool run” calls it. A workflow that's renamed needs \
                 its keys chosen again.",
            ),
            &[name.upcast_ref()],
        ));

        // Choosing keys doesn't wait for Save: the desktop asks about them straight away.
        let keys_button = gtk::Button::builder()
            .valign(gtk::Align::Center)
            .visible(original.is_some())
            .build();
        let keys_row = adw::ActionRow::builder()
            .title("Keyboard Shortcut")
            .use_markup(false)
            .activatable_widget(&keys_button)
            .build();
        keys_row.add_suffix(&keys_button);
        let keys_group = group(None, None, &[keys_row.upcast_ref()]);
        page.add(&keys_group);

        let mode = combo(
            "Capture",
            &["Region", "Window", "Monitor", "Desktop"],
            CaptureMode::ALL.iter().position(|m| *m == workflow.mode),
        );
        let delay = adw::SpinRow::with_range(0.0, f64::from(MAX_DELAY), 1.0);
        delay.set_title("Delay");
        delay.set_subtitle("Seconds to wait before capturing");
        delay.set_value(f64::from(workflow.delay));
        let confirm = combo(
            "Confirm the Selection",
            &["As in General", "Always", "Never"],
            CONFIRMS.iter().position(|c| *c == workflow.confirm),
        );
        page.add(&group(
            Some("Capture"),
            None,
            &[mode.upcast_ref(), delay.upcast_ref(), confirm.upcast_ref()],
        ));

        let save = switch(
            "Save to the Save Folder",
            "Otherwise the image is only kept in the history",
            workflow.save,
        );
        let upload = switch(
            "Upload",
            "With the first of your uploaders that succeeds",
            workflow.upload,
        );
        let copy = combo(
            "Copy",
            &["The image", "The link", "Nothing"],
            COPIES.iter().position(|c| *c == workflow.copy),
        );
        let notify = switch(
            "Show a Notification",
            "Problems are shown either way, unless notifications are turned off in General",
            workflow.notify,
        );
        page.add(&group(
            Some("After Capturing"),
            None,
            &[
                save.upcast_ref(),
                upload.upcast_ref(),
                copy.upcast_ref(),
                notify.upcast_ref(),
            ],
        ));

        let (title, save_label) = match &original {
            Some(name) => (name.as_str(), "_Save"),
            None => ("Add Workflow", "_Add"),
        };
        let shell = Shell::new(title, save_label, &page);
        let form = Rc::new(Self {
            page: shell.page,
            save_button: shell.save_button,
            cancel_button: shell.cancel_button,
            banner: shell.banner,
            original,
            name,
            keys_group,
            keys_row,
            keys_button,
            mode,
            delay,
            confirm,
            save,
            upload,
            copy,
            notify,
        });
        form.watch();
        form
    }

    /// Keeps the rows that depend on each other in step.
    fn watch(&self) {
        self.name
            .connect_changed(|row| row.remove_css_class("error"));
        let show_mode = |row: &adw::ComboRow, confirm: &adw::ComboRow| {
            let mode = pick(row, &CaptureMode::ALL);
            row.set_subtitle(match mode {
                CaptureMode::Region => "The area you select",
                CaptureMode::Window => "The window you pick",
                CaptureMode::Monitor => "The monitor the pointer is on",
                CaptureMode::Desktop => "Every monitor, as one image",
            });
            confirm.set_visible(mode == CaptureMode::Region);
        };
        show_mode(&self.mode, &self.confirm);
        self.mode.connect_selected_notify(glib::clone!(
            #[weak(rename_to = confirm)]
            self.confirm,
            move |mode| show_mode(mode, &confirm)
        ));
        // Someone uploading usually wants the link, and without an upload there isn't one.
        self.upload.connect_active_notify(glib::clone!(
            #[weak(rename_to = copy)]
            self.copy,
            move |upload| {
                let (from, to) = match upload.is_active() {
                    true => (ToCopy::Image, ToCopy::Link),
                    false => (ToCopy::Link, ToCopy::Image),
                };
                if pick(&copy, &COPIES) == from {
                    let position = COPIES.iter().position(|c| *c == to).unwrap_or_default();
                    copy.set_selected(position as u32);
                }
            }
        ));
    }

    /// The workflow in the form, or what to fix.
    pub fn answer(&self) -> Result<Workflow, String> {
        let name = required(&self.name, "Enter a name for the workflow")?;
        let mode = pick(&self.mode, &CaptureMode::ALL);
        let workflow = Workflow {
            name,
            mode,
            delay: self.delay.value() as u32,
            confirm: match mode {
                CaptureMode::Region => pick(&self.confirm, &CONFIRMS),
                _ => None,
            },
            save: self.save.is_active(),
            upload: self.upload.is_active(),
            copy: pick(&self.copy, &COPIES),
            notify: self.notify.is_active(),
        };
        workflow
            .check()
            .map_err(|problem| format!("This can't be saved: {problem}"))?;
        Ok(workflow)
    }

    pub fn show_problem(&self, problem: Option<&str>) {
        form::show_problem(&self.banner, problem);
    }

    /// Shows which keys run the workflow, and whether they can be chosen now.
    pub fn show_keys(&self, status: &Status) {
        let keys = match (status, &self.original) {
            (Status::On(keys), Some(name)) => keys.get(name).map(|keys| hotkeys::key_label(keys)),
            _ => None,
        };
        let subtitle = match (status, &self.original) {
            (Status::Unsupported, _) => None,
            (Status::On(_) | Status::Asking, None) => {
                Some("Your desktop asks which keys to use once it's added")
            }
            (_, None) => None,
            (Status::Off, _) => Some("Keyboard shortcuts are turned off"),
            (Status::Asking, _) => Some("Waiting for your desktop"),
            (Status::Retrying(_) | Status::Failed(_), _) => {
                Some("Keyboard shortcuts aren't working")
            }
            (Status::On(_), _) => Some(keys.as_deref().unwrap_or("None")),
        };
        self.keys_group.set_visible(subtitle.is_some());
        self.keys_row
            .set_subtitle(&glib_text(subtitle.unwrap_or_default()));
        self.keys_button.set_label(match keys {
            Some(_) => "Change…",
            None => "Set…",
        });
        self.keys_button
            .set_sensitive(matches!(status, Status::On(_)));
    }
}

fn switch(title: &str, subtitle: &str, active: bool) -> adw::SwitchRow {
    adw::SwitchRow::builder()
        .title(title)
        .subtitle(subtitle)
        .active(active)
        .build()
}

/// The choice selected in `row`, whose items are named after `choices`.
fn pick<T: Copy>(row: &adw::ComboRow, choices: &[T]) -> T {
    choices[(row.selected() as usize).min(choices.len() - 1)]
}
