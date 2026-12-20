//! The Preferences dialog (ADR-0011).
//!
//! Each change is written to the config file straight away, through `ConfigEditor`, which keeps
//! the file's comments and layout. The file is read again for every change and watched while the
//! dialog is open, so changes made to it by hand are neither lost nor hidden. A file that can't be
//! read isn't changed at all: the dialog says what's wrong and offers to open it.

use std::{
    any::Any,
    cell::{Cell, RefCell},
    collections::HashSet,
    path::{Path, PathBuf},
    rc::Rc,
};

use adw::{prelude::*, subclass::prelude::*};
use gtk::{gio, glib};
use tidepool_core::{
    config::{
        Config, ConfigError, UploaderConfig,
        edit::{ConfigEditor, Direction},
    },
    file_name::{self, FileNameTemplate, NameContext},
    output::ImageFormat,
    secrets,
    workflow::{self, Workflow},
};

use crate::{
    capture,
    config_file::{self, Naming},
    glib_text,
    hotkeys::{self, Status},
    runtime::runtime,
    uploader_form::UploaderForm,
    workflow_form::WorkflowForm,
};

mod imp {
    use super::*;

    #[derive(Debug, Default, gtk::CompositeTemplate)]
    #[template(resource = "/io/github/jdoiron94/Tidepool/preferences.ui")]
    pub struct TidepoolPreferences {
        #[template_child]
        pub general_banner: TemplateChild<adw::Banner>,
        #[template_child]
        pub workflows_banner: TemplateChild<adw::Banner>,
        #[template_child]
        pub uploaders_banner: TemplateChild<adw::Banner>,
        #[template_child]
        pub general_group: TemplateChild<adw::PreferencesGroup>,
        #[template_child]
        pub capture_group: TemplateChild<adw::PreferencesGroup>,
        #[template_child]
        pub save_folder_row: TemplateChild<adw::ActionRow>,
        #[template_child]
        pub reset_folder_button: TemplateChild<gtk::Button>,
        #[template_child]
        pub file_name_row: TemplateChild<adw::EntryRow>,
        #[template_child]
        pub reset_file_name_button: TemplateChild<gtk::Button>,
        #[template_child]
        pub placeholders_grid: TemplateChild<gtk::Grid>,
        #[template_child]
        pub format_row: TemplateChild<adw::ComboRow>,
        #[template_child]
        pub quality_row: TemplateChild<adw::SpinRow>,
        #[template_child]
        pub confirm_region_row: TemplateChild<adw::SwitchRow>,
        #[template_child]
        pub notifications_row: TemplateChild<adw::SwitchRow>,
        #[template_child]
        pub hotkeys_group: TemplateChild<adw::PreferencesGroup>,
        #[template_child]
        pub hotkeys_row: TemplateChild<adw::SwitchRow>,
        #[template_child]
        pub sway_row: TemplateChild<adw::ActionRow>,
        #[template_child]
        pub hyprland_row: TemplateChild<adw::ActionRow>,
        #[template_child]
        pub workflows_group: TemplateChild<adw::PreferencesGroup>,
        #[template_child]
        pub no_workflows_row: TemplateChild<adw::ActionRow>,
        #[template_child]
        pub uploaders_group: TemplateChild<adw::PreferencesGroup>,
        #[template_child]
        pub no_uploaders_row: TemplateChild<adw::ActionRow>,
        #[template_child]
        pub config_file_row: TemplateChild<adw::ActionRow>,

        /// The config as last read or written, or `None` if the file can't be read.
        pub config: RefCell<Option<Config>>,
        /// The file's text as last read or written, `Some(None)` if there was no file, or `None`
        /// if it couldn't be read. Tells changes made elsewhere from the dialog's own.
        pub text: RefCell<Option<Option<String>>>,
        pub workflow_rows: RefCell<Vec<WorkflowRow>>,
        /// Whether the desktop turned out to have no global shortcuts for apps.
        pub hotkeys_unsupported: Cell<bool>,
        pub uploader_rows: RefCell<Vec<UploaderRow>>,
        /// The names of the secrets stored in the keyring, once it's been read.
        pub stored: RefCell<Option<HashSet<String>>>,
        pub monitor: RefCell<Option<gio::FileMonitor>>,
        /// Set while the widgets are filled in from the config, so that isn't taken for a change.
        pub loading: Cell<bool>,
        /// The form adding or changing a workflow or an uploader, while it's open.
        pub form: RefCell<Option<Rc<dyn Any>>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for TidepoolPreferences {
        const NAME: &'static str = "TidepoolPreferences";
        type Type = super::TidepoolPreferences;
        type ParentType = adw::PreferencesDialog;

        fn class_init(klass: &mut Self::Class) {
            klass.bind_template();
            klass.install_action_async(
                "preferences.open-config",
                None,
                |dialog, _, _| async move {
                    dialog.open_config().await;
                },
            );
            klass.install_action_async(
                "preferences.choose-save-folder",
                None,
                |dialog, _, _| async move { dialog.choose_save_folder().await },
            );
            klass.install_action("preferences.reset-save-folder", None, |dialog, _, _| {
                dialog.edit(|editor| editor.set_save_folder(None));
            });
            klass.install_action("preferences.reset-file-name", None, |dialog, _, _| {
                dialog.edit(|editor| editor.set_file_name(None));
            });
            klass.install_action_async("preferences.import", None, |dialog, _, _| async move {
                dialog.import().await;
            });
            klass.install_action("preferences.add-http", None, |dialog, _, _| {
                dialog.open_uploader_form(UploaderForm::new_http);
            });
            klass.install_action("preferences.add-s3", None, |dialog, _, _| {
                dialog.open_uploader_form(UploaderForm::new_s3);
            });
            klass.install_action("preferences.add-workflow", None, |dialog, _, _| {
                dialog.open_workflow_form(WorkflowForm::new_workflow);
            });
            klass.install_action_async("preferences.copy-sway", None, |dialog, _, _| async move {
                dialog.copy_bindings(workflow::sway_bindings).await;
            });
            klass.install_action_async(
                "preferences.copy-hyprland",
                None,
                |dialog, _, _| async move {
                    dialog.copy_bindings(workflow::hyprland_bindings).await;
                },
            );
        }

        fn instance_init(obj: &glib::subclass::InitializingObject<Self>) {
            obj.init_template();
        }
    }

    impl ObjectImpl for TidepoolPreferences {
        fn constructed(&self) {
            self.parent_constructed();
            self.obj().setup();
        }
    }

    impl WidgetImpl for TidepoolPreferences {}
    impl AdwDialogImpl for TidepoolPreferences {}
    impl PreferencesDialogImpl for TidepoolPreferences {}
}

glib::wrapper! {
    pub struct TidepoolPreferences(ObjectSubclass<imp::TidepoolPreferences>)
        @extends adw::PreferencesDialog, adw::Dialog, gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget, gtk::ShortcutManager;
}

/// An uploader's row in the list, with what it was built from.
#[derive(Debug)]
pub struct UploaderRow {
    name: String,
    summary: String,
    secret_names: Vec<String>,
    row: adw::ActionRow,
    switch: gtk::Switch,
    menu: gtk::MenuButton,
}

/// A workflow's row in the list, with what it was built from.
#[derive(Debug)]
pub struct WorkflowRow {
    workflow: Workflow,
    row: adw::ActionRow,
    /// Shows the keys that run it.
    keys: gtk::Label,
    /// Has the desktop ask which keys should run it.
    choose_keys: gio::SimpleAction,
}

impl Default for TidepoolPreferences {
    fn default() -> Self {
        glib::Object::new()
    }
}

impl TidepoolPreferences {
    pub fn new() -> Self {
        Self::default()
    }

    fn setup(&self) {
        let imp = self.imp();
        // Escape and the close button cancel an open form rather than close Preferences.
        self.connect_close_attempt(|dialog| dialog.close_form());
        imp.config_file_row.set_subtitle(&glib_text(&display_path(
            &config_file::path(),
            &glib::home_dir(),
        )));
        self.setup_saving();
        imp.confirm_region_row.connect_active_notify(glib::clone!(
            #[weak(rename_to = dialog)]
            self,
            move |row| {
                if !dialog.imp().loading.get() {
                    let on = row.is_active();
                    dialog.edit(|editor| editor.set_confirm_region(on));
                }
            }
        ));
        imp.notifications_row.connect_active_notify(glib::clone!(
            #[weak(rename_to = dialog)]
            self,
            move |row| {
                if !dialog.imp().loading.get() {
                    let on = row.is_active();
                    dialog.edit(|editor| editor.set_notifications(on));
                }
            }
        ));
        self.setup_hotkeys();
        imp.monitor.replace(config_file::watch(glib::clone!(
            #[weak(rename_to = dialog)]
            self,
            move || dialog.reload_if_changed()
        )));
        self.reload();
    }

    fn setup_hotkeys(&self) {
        self.imp().hotkeys_row.connect_active_notify(glib::clone!(
            #[weak(rename_to = dialog)]
            self,
            move |row| {
                if !dialog.imp().loading.get() {
                    let on = row.is_active();
                    dialog.edit(|editor| editor.set_hotkeys(on));
                }
            }
        ));
        let dialog = self.downgrade();
        hotkeys::connect_status(move |_| match dialog.upgrade() {
            Some(dialog) => {
                dialog.show_hotkeys();
                glib::ControlFlow::Continue
            }
            None => glib::ControlFlow::Break,
        });
        glib::spawn_future_local(glib::clone!(
            #[weak(rename_to = dialog)]
            self,
            async move {
                dialog
                    .imp()
                    .hotkeys_unsupported
                    .set(!hotkeys::supported().await);
                dialog.show_hotkeys();
            }
        ));
    }

    /// Shows how the hotkeys are doing, and each workflow's keys.
    fn show_hotkeys(&self) {
        let imp = self.imp();
        let status = self.hotkeys_status();
        let unsupported = status == Status::Unsupported;
        let description = match &status {
            _ if unsupported => Some(
                "This desktop doesn't offer global shortcuts to apps. Bind the workflows' \
                 commands to keys in its own settings instead."
                    .to_owned(),
            ),
            Status::Off | Status::Unsupported => None,
            Status::Asking => Some("Your desktop may ask which keys to use".to_owned()),
            Status::On(keys) => Some(format!(
                "{} with Set Shortcut in its menu, or in your desktop's settings.",
                match keys.is_empty() {
                    true => "No keys are chosen yet. Choose a workflow's keys",
                    false => "Change a workflow's keys",
                }
            )),
            Status::Retrying(problem) => Some(format!(
                "The shortcuts aren't working: {problem}. Trying again soon."
            )),
            Status::Failed(problem) => Some(format!("The shortcuts aren't working: {problem}.")),
        };
        imp.hotkeys_group
            .set_description(description.as_deref().map(glib_text).as_deref());
        // It can still be turned off, if it was on before.
        imp.hotkeys_row
            .set_sensitive(!unsupported || imp.hotkeys_row.is_active());
        imp.sway_row.set_visible(unsupported);
        imp.hyprland_row.set_visible(unsupported);
        for row in imp.workflow_rows.borrow().iter() {
            let keys = match &status {
                Status::On(keys) => keys.get(&row.workflow.name),
                _ => None,
            };
            let keys = keys.map(|keys| hotkeys::key_label(keys));
            row.keys
                .set_label(&glib_text(keys.as_deref().unwrap_or_default()));
            row.keys.set_visible(keys.is_some());
            row.choose_keys.set_enabled(matches!(status, Status::On(_)));
        }
        if let Some(form) = self.workflow_form() {
            form.show_keys(&status);
        }
    }

    /// How the hotkeys are doing, taking into account what's known about the desktop.
    fn hotkeys_status(&self) -> Status {
        match self.imp().hotkeys_unsupported.get() {
            true => Status::Unsupported,
            false => hotkeys::status(),
        }
    }

    /// The workflow form, if that's the form that's open.
    fn workflow_form(&self) -> Option<Rc<WorkflowForm>> {
        let form = self.imp().form.borrow().clone()?;
        form.downcast::<WorkflowForm>().ok()
    }

    /// Connects the file name, format and quality rows. The file name is written when it's
    /// applied, and only if it's valid; until then, the group says what's wrong with it or shows
    /// what a capture would be called.
    fn setup_saving(&self) {
        let imp = self.imp();
        for (row, (placeholder, meaning)) in (0..).zip(file_name::PLACEHOLDERS) {
            let label = |text: &str| {
                gtk::Label::builder()
                    .label(text)
                    .xalign(0.0)
                    .selectable(true)
                    .build()
            };
            let name = label(placeholder);
            name.add_css_class("monospace");
            imp.placeholders_grid.attach(&name, 0, row, 1, 1);
            let meaning = label(meaning);
            meaning.add_css_class("dim-label");
            imp.placeholders_grid.attach(&meaning, 1, row, 1, 1);
        }
        imp.file_name_row.connect_changed(glib::clone!(
            #[weak(rename_to = dialog)]
            self,
            move |_| dialog.show_file_name_example()
        ));
        imp.file_name_row.connect_apply(glib::clone!(
            #[weak(rename_to = dialog)]
            self,
            move |row| {
                let text = row.text();
                if FileNameTemplate::parse(&text).is_err() {
                    return dialog.show_file_name_example();
                }
                let template = (text != file_name::DEFAULT).then_some(text.as_str());
                dialog.edit(|editor| editor.set_file_name(template));
            }
        ));
        imp.format_row.connect_selected_notify(glib::clone!(
            #[weak(rename_to = dialog)]
            self,
            move |row| {
                let format = ImageFormat::ALL.get(row.selected() as usize).copied();
                if let Some(format) = format.filter(|_| !dialog.imp().loading.get()) {
                    dialog.edit(|editor| editor.set_format(format));
                }
            }
        ));
        imp.quality_row.connect_value_notify(glib::clone!(
            #[weak(rename_to = dialog)]
            self,
            move |row| {
                if !dialog.imp().loading.get() {
                    let quality = row.value().round().clamp(1.0, 100.0) as u8;
                    dialog.edit(|editor| editor.set_quality(quality));
                }
            }
        ));
    }

    /// Shows what a capture would be called with the file name typed so far, or why it can't
    /// be called that.
    fn show_file_name_example(&self) {
        let imp = self.imp();
        let row = &*imp.file_name_row;
        let format = ImageFormat::ALL
            .get(imp.format_row.selected() as usize)
            .copied()
            .unwrap_or_default();
        let description = match FileNameTemplate::parse(&row.text()) {
            Ok(template) => {
                row.remove_css_class("error");
                let Ok(time) = capture::now() else {
                    return;
                };
                let name = template.render(&NameContext {
                    time,
                    mode: "region",
                    width: 1920,
                    height: 1080,
                });
                format!("Captures are saved as {name}.{}", format.extension())
            }
            Err(problem) => {
                row.add_css_class("error");
                let mut problem = problem;
                if let Some(first) = problem.get_mut(..1) {
                    first.make_ascii_uppercase();
                }
                problem
            }
        };
        imp.general_group
            .set_description(Some(&glib_text(&description)));
    }

    fn reload_if_changed(&self) {
        let now = config_file::read().ok();
        if *self.imp().text.borrow() != now {
            self.reload();
        }
    }

    /// Shows the config file as it is now.
    fn reload(&self) {
        let imp = self.imp();
        let read = config_file::read();
        let parsed = match &read {
            Ok(text) => text
                .as_deref()
                .map(Config::parse)
                .transpose()
                .map(Option::unwrap_or_default)
                .map_err(|err| first_line(&err.to_string())),
            Err(err) => Err(format!("{err:#}")),
        };
        imp.text.replace(read.ok());
        match parsed {
            Ok(config) => {
                self.show_problem(None);
                self.show(&config);
                self.read_keyring(&config);
            }
            Err(problem) => {
                self.show_problem(Some(&problem));
                imp.config.replace(None);
            }
        }
    }

    /// Says why the file can't be changed, and stops it from being, or clears that with `None`.
    fn show_problem(&self, problem: Option<&str>) {
        let imp = self.imp();
        let title = problem.map(|problem| {
            glib_text(&format!(
                "These settings can't be changed until the config file is fixed: {problem}"
            ))
        });
        for banner in [
            &*imp.general_banner,
            &*imp.workflows_banner,
            &*imp.uploaders_banner,
        ] {
            banner.set_title(title.as_deref().unwrap_or_default());
            banner.set_revealed(problem.is_some());
        }
        self.set_groups_sensitive(problem.is_none());
    }

    fn set_groups_sensitive(&self, sensitive: bool) {
        let imp = self.imp();
        for group in [
            &*imp.general_group,
            &*imp.capture_group,
            &*imp.hotkeys_group,
            &*imp.workflows_group,
            &*imp.uploaders_group,
        ] {
            group.set_sensitive(sensitive);
        }
    }

    /// Fills in the widgets from `config`. The uploader rows are only rebuilt if they show
    /// something else, so a switch that was just turned keeps the keyboard focus.
    fn show(&self, config: &Config) {
        let imp = self.imp();
        let general = &config.general;
        imp.loading.set(true);
        imp.save_folder_row.set_subtitle(&glib_text(&display_path(
            &config_file::save_folder(general),
            &glib::home_dir(),
        )));
        imp.reset_folder_button
            .set_visible(general.save_folder.is_some());
        // Text being typed is kept unless the file's name changed, so a reload made for another
        // setting doesn't throw it away.
        let shown = imp
            .config
            .borrow()
            .as_ref()
            .map(|c| c.general.file_name.clone());
        if shown.as_ref() != Some(&general.file_name) {
            imp.file_name_row.set_text(general.file_name.source());
        }
        imp.reset_file_name_button
            .set_visible(general.file_name.source() != file_name::DEFAULT);
        let format = ImageFormat::ALL
            .iter()
            .position(|format| *format == general.format)
            .unwrap_or_default();
        imp.format_row.set_selected(format as u32);
        imp.quality_row.set_value(f64::from(general.quality));
        imp.quality_row.set_visible(general.format.is_lossy());
        self.show_file_name_example();
        imp.confirm_region_row.set_active(general.confirm_region);
        imp.notifications_row.set_active(general.notifications);
        imp.hotkeys_row.set_active(general.hotkeys);
        imp.loading.set(false);
        let shows_workflows = imp
            .workflow_rows
            .borrow()
            .iter()
            .map(|row| &row.workflow)
            .eq(&config.workflows);
        if !shows_workflows {
            self.show_workflows(&config.workflows);
        }
        imp.no_workflows_row
            .set_visible(config.workflows.is_empty());
        if !self.shows_uploaders(config) {
            self.show_uploaders(config);
        }
        imp.config.replace(Some(config.clone()));
    }

    fn show_workflows(&self, workflows: &[Workflow]) {
        let imp = self.imp();
        for row in imp.workflow_rows.take() {
            imp.workflows_group.remove(&row.row);
        }
        let rows: Vec<WorkflowRow> = workflows
            .iter()
            .map(|workflow| self.workflow_row(workflow))
            .collect();
        for row in &rows {
            imp.workflows_group.add(&row.row);
        }
        imp.workflow_rows.replace(rows);
        self.show_hotkeys();
    }

    fn workflow_row(&self, workflow: &Workflow) -> WorkflowRow {
        let row = adw::ActionRow::builder()
            .title(glib_text(&workflow.name))
            .subtitle(workflow.summary())
            .use_markup(false)
            .build();
        let keys = gtk::Label::builder()
            .css_classes(["dim-label"])
            .visible(false)
            .build();
        row.add_suffix(&keys);

        let actions = gio::SimpleActionGroup::new();
        let choose_keys = add_action(
            &actions,
            "choose-keys",
            false,
            glib::clone!(
                #[weak(rename_to = dialog)]
                self,
                #[strong(rename_to = name)]
                workflow.name,
                move || {
                    let name = name.clone();
                    glib::spawn_future_local(async move { dialog.choose_keys(&name).await });
                }
            ),
        );
        add_action(
            &actions,
            "copy-command",
            true,
            glib::clone!(
                #[weak(rename_to = dialog)]
                self,
                #[strong(rename_to = command)]
                workflow.command(&crate::shell_program()),
                move || {
                    let command = command.clone();
                    glib::spawn_future_local(async move {
                        dialog.copy_text(&command, "Command copied").await;
                    });
                }
            ),
        );
        add_action(
            &actions,
            "remove",
            true,
            glib::clone!(
                #[weak(rename_to = dialog)]
                self,
                #[strong(rename_to = name)]
                workflow.name,
                move || {
                    let name = name.clone();
                    glib::spawn_future_local(async move { dialog.remove_workflow(&name).await });
                }
            ),
        );
        add_action(
            &actions,
            "edit",
            true,
            glib::clone!(
                #[weak(rename_to = dialog)]
                self,
                #[strong]
                workflow,
                move || dialog.open_workflow_form(|| WorkflowForm::existing(&workflow))
            ),
        );
        row.insert_action_group("workflow", Some(&actions));
        let menu = gio::Menu::new();
        menu.append(Some("_Set Shortcut…"), Some("workflow.choose-keys"));
        menu.append(Some("_Copy Command"), Some("workflow.copy-command"));
        let removal = gio::Menu::new();
        removal.append(Some("_Remove…"), Some("workflow.remove"));
        menu.append_section(None, &removal);
        row.add_suffix(&more_button(&menu));
        row.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
        row.set_activatable(true);
        row.set_action_name(Some("workflow.edit"));
        WorkflowRow {
            workflow: workflow.clone(),
            row,
            keys,
            choose_keys,
        }
    }

    /// Has the desktop ask which keys should run `name`. If that means it forgets the ones it
    /// has, the user is asked first, since cancelling the desktop's dialog would lose them.
    async fn choose_keys(&self, name: &str) {
        if let Status::On(keys) = self.hotkeys_status() {
            let names: Vec<String> = self
                .imp()
                .workflow_rows
                .borrow()
                .iter()
                .map(|row| row.workflow.name.clone())
                .collect();
            if hotkeys::choosing_forgets(name, &names, &keys) {
                let alert = adw::AlertDialog::new(
                    Some(&glib_text(&format!("Change the Keys for “{name}”?"))),
                    Some(&glib_text(&format!(
                        "Every workflow has keys, so your desktop has to forget {} before it asks \
                         for new ones. If you cancel its dialog, “{name}” will have no keys.",
                        hotkeys::key_label(&keys[name])
                    ))),
                );
                alert.add_responses(&[("cancel", "_Cancel"), ("change", "C_hange")]);
                alert.set_default_response(Some("cancel"));
                alert.set_close_response("cancel");
                if alert.choose_future(Some(self)).await != "change" {
                    return;
                }
            }
        }
        hotkeys::choose_keys(name);
    }

    async fn remove_workflow(&self, name: &str) {
        let body = match hotkeys::status() {
            Status::On(keys) if keys.contains_key(name) => "Its keys won't do anything any more.",
            _ => "It can't be run any more.",
        };
        if self
            .confirm_removal(&format!("Remove “{name}”?"), body)
            .await
            && self.edit(|editor| editor.remove_workflow(name)).is_some()
        {
            self.toast(&format!("Removed “{name}”"));
        }
    }

    /// Asks before removing something. Returns whether the user agreed.
    async fn confirm_removal(&self, heading: &str, body: &str) -> bool {
        let alert = adw::AlertDialog::new(Some(&glib_text(heading)), Some(body));
        alert.add_responses(&[("cancel", "_Cancel"), ("remove", "_Remove")]);
        alert.set_response_appearance("remove", adw::ResponseAppearance::Destructive);
        alert.set_default_response(Some("cancel"));
        alert.set_close_response("cancel");
        alert.choose_future(Some(self)).await == "remove"
    }

    /// Copies lines that bind the workflows to keys in a compositor's config.
    async fn copy_bindings(&self, bindings: fn(&[Workflow], &str) -> String) {
        let workflows = self
            .imp()
            .config
            .borrow()
            .as_ref()
            .map(|config| config.workflows.clone());
        if let Some(workflows) = workflows {
            let lines = bindings(&workflows, &crate::shell_program());
            self.copy_text(&lines, "Lines copied").await;
        }
    }

    async fn copy_text(&self, text: &str, done: &str) {
        let app = self
            .window()
            .and_then(|window| window.application())
            .and_downcast::<adw::Application>();
        let Some(app) = app else { return };
        match capture::copy_text_from_window(&app, text).await {
            Ok(()) => self.toast(done),
            Err(reason) => self.report("It Wasn't Copied", &reason),
        }
    }

    fn shows_uploaders(&self, config: &Config) -> bool {
        let rows = self.imp().uploader_rows.borrow();
        rows.len() == config.uploaders.len()
            && rows.iter().zip(&config.uploaders).all(|(row, uploader)| {
                row.name == uploader.name
                    && row.switch.is_active() == uploader.enabled
                    && row.summary == uploader.uploader.summary()
                    && row.secret_names == secret_names(uploader)
            })
    }

    fn show_uploaders(&self, config: &Config) {
        let imp = self.imp();
        for row in imp.uploader_rows.take() {
            imp.uploaders_group.remove(&row.row);
        }
        let count = config.uploaders.len();
        imp.no_uploaders_row.set_visible(count == 0);
        let rows: Vec<UploaderRow> = config
            .uploaders
            .iter()
            .enumerate()
            .map(|(index, uploader)| self.uploader_row(uploader, index, count))
            .collect();
        for row in &rows {
            imp.uploaders_group.add(&row.row);
        }
        imp.uploader_rows.replace(rows);
        self.show_secret_status();
    }

    fn uploader_row(&self, uploader: &UploaderConfig, index: usize, count: usize) -> UploaderRow {
        let name = uploader.name.clone();
        let summary = uploader.uploader.summary();
        let secret_names = secret_names(uploader);
        let row = adw::ActionRow::builder()
            .title(glib_text(&name))
            .subtitle(glib_text(&summary))
            .use_markup(false)
            .build();

        let switch = gtk::Switch::builder()
            .active(uploader.enabled)
            .valign(gtk::Align::Center)
            .tooltip_text("Use This Uploader")
            .build();
        switch.update_property(&[gtk::accessible::Property::Label(&glib_text(&format!(
            "Use {name}"
        )))]);
        switch.connect_active_notify(glib::clone!(
            #[weak(rename_to = dialog)]
            self,
            #[strong]
            name,
            move |switch| {
                let on = switch.is_active();
                dialog.edit(|editor| editor.set_enabled(&name, on));
            }
        ));
        row.add_suffix(&switch);

        // Acted on once the menu has closed, since the row it belongs to may be replaced.
        let actions = gio::SimpleActionGroup::new();
        let later = |run: fn(&Self, String)| {
            glib::clone!(
                #[weak(rename_to = dialog)]
                self,
                #[strong]
                name,
                move || {
                    let (dialog, name) = (dialog.clone(), name.clone());
                    glib::idle_add_local_once(move || run(&dialog, name));
                }
            )
        };
        add_action(
            &actions,
            "move-up",
            index > 0,
            later(|dialog, name| dialog.move_uploader(&name, Direction::Up)),
        );
        add_action(
            &actions,
            "move-down",
            index + 1 < count,
            later(|dialog, name| dialog.move_uploader(&name, Direction::Down)),
        );
        add_action(
            &actions,
            "remove",
            true,
            later(|dialog, name| {
                let dialog = dialog.clone();
                glib::spawn_future_local(async move { dialog.remove_uploader(&name).await });
            }),
        );
        row.insert_action_group("uploader", Some(&actions));
        let menu = gio::Menu::new();
        menu.append(Some("Move _Up"), Some("uploader.move-up"));
        menu.append(Some("Move _Down"), Some("uploader.move-down"));
        let removal = gio::Menu::new();
        removal.append(Some("_Remove…"), Some("uploader.remove"));
        menu.append_section(None, &removal);
        let menu_button = more_button(&menu);
        row.add_suffix(&menu_button);

        add_action(
            &actions,
            "edit",
            true,
            glib::clone!(
                #[weak(rename_to = dialog)]
                self,
                #[strong]
                name,
                move || dialog.edit_uploader(&name)
            ),
        );
        row.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
        row.set_activatable(true);
        row.set_action_name(Some("uploader.edit"));

        UploaderRow {
            name,
            summary,
            secret_names,
            row,
            switch,
            menu: menu_button,
        }
    }

    /// Reads which of the secrets the uploaders refer to are stored, to point out missing ones.
    fn read_keyring(&self, config: &Config) {
        let mut names: Vec<String> = config.uploaders.iter().flat_map(secret_names).collect();
        names.sort_unstable();
        names.dedup();
        if names.is_empty() {
            self.imp().stored.replace(Some(HashSet::new()));
            return;
        }
        glib::spawn_future_local(glib::clone!(
            #[weak(rename_to = dialog)]
            self,
            async move {
                let lookup = runtime().spawn(async move {
                    let found = secrets::lookup(names.iter().map(String::as_str)).await?;
                    let stored: HashSet<String> = names
                        .into_iter()
                        .filter(|name| found.get(name).is_some())
                        .collect();
                    Ok::<_, secrets::SecretError>(stored)
                });
                match lookup.await {
                    Ok(Ok(stored)) => {
                        dialog.imp().stored.replace(Some(stored));
                        dialog.show_secret_status();
                    }
                    Ok(Err(err)) => tracing::warn!(%err, "could not read the keyring"),
                    Err(err) => tracing::warn!(%err, "reading the keyring failed"),
                }
            }
        ));
    }

    fn show_secret_status(&self) {
        let imp = self.imp();
        let stored = imp.stored.borrow();
        for row in imp.uploader_rows.borrow().iter() {
            let missing = stored.as_ref().map_or(0, |stored| {
                row.secret_names
                    .iter()
                    .filter(|name| !stored.contains(*name))
                    .count()
            });
            let subtitle = match missing {
                0 => row.summary.clone(),
                1 => format!("{} · A secret isn't stored", row.summary),
                n => format!("{} · {n} secrets aren't stored", row.summary),
            };
            row.row.set_subtitle(&glib_text(&subtitle));
        }
    }

    /// Makes a change to the config file as it is now and shows the result. A change that can't
    /// be made is reported, and the file is shown as it is.
    fn edit(
        &self,
        change: impl FnOnce(&mut ConfigEditor) -> Result<(), ConfigError>,
    ) -> Option<Config> {
        match config_file::edit(change) {
            Ok((text, config)) => {
                self.imp().text.replace(Some(Some(text)));
                self.show(&config);
                hotkeys::refresh();
                Some(config)
            }
            Err(err) => {
                self.report("Couldn't Change the Setting", &format!("{err:#}"));
                self.reload();
                None
            }
        }
    }

    fn move_uploader(&self, name: &str, direction: Direction) {
        if self
            .edit(|editor| editor.move_uploader(name, direction))
            .is_some()
            && let Some(row) = self
                .imp()
                .uploader_rows
                .borrow()
                .iter()
                .find(|row| row.name == name)
        {
            // The menu it was moved with was replaced along with its row.
            row.menu.grab_focus();
        }
    }

    async fn remove_uploader(&self, name: &str) {
        let confirmed = self
            .confirm_removal(
                &format!("Remove “{name}”?"),
                "Uploads won't go to it any more. Secrets that only it uses are removed from the \
                 keyring too.",
            )
            .await;
        if !confirmed {
            return;
        }

        let used: Vec<String> = self
            .imp()
            .uploader_rows
            .borrow()
            .iter()
            .find(|row| row.name == name)
            .map(|row| row.secret_names.clone())
            .unwrap_or_default();
        let Some(config) = self.edit(|editor| editor.remove_uploader(name)) else {
            return;
        };
        if let Err(err) = self.remove_unused_secrets(used, &config).await {
            let body = format!("{err}. Remove them with “tidepool secret remove”.");
            return self.report("Couldn't Remove Its Secrets", &body);
        }
        self.toast(&format!("Removed “{name}”"));
    }

    /// Removes the secrets in `used` that no uploader in `config` refers to any more, so no
    /// credential is left in the keyring with nothing to use it. Returns how many it removed.
    async fn remove_unused_secrets(
        &self,
        used: Vec<String>,
        config: &Config,
    ) -> Result<usize, String> {
        let still_used: HashSet<String> = config.uploaders.iter().flat_map(secret_names).collect();
        let unused: Vec<String> = used
            .into_iter()
            .filter(|secret| !still_used.contains(secret))
            .collect();
        if unused.is_empty() {
            return Ok(0);
        }
        let names = unused.clone();
        let removed = runtime().spawn(async move {
            for name in &names {
                secrets::remove(name).await?;
            }
            Ok::<_, secrets::SecretError>(())
        });
        match removed.await {
            Ok(Ok(())) => {}
            Ok(Err(err)) => return Err(err.to_string()),
            Err(err) => return Err(err.to_string()),
        }
        if let Some(stored) = self.imp().stored.borrow_mut().as_mut() {
            for name in &unused {
                stored.remove(name);
            }
        }
        Ok(unused.len())
    }

    fn edit_uploader(&self, name: &str) {
        let settings = self
            .imp()
            .config
            .borrow()
            .as_ref()
            .and_then(|config| config.uploaders.iter().find(|u| u.name == name))
            .map(UploaderConfig::settings);
        match settings {
            Some(settings) => {
                self.open_uploader_form(move || UploaderForm::existing(settings));
            }
            None => self.reload(),
        }
    }

    fn open_uploader_form(&self, build: impl FnOnce() -> Rc<UploaderForm>) {
        if self.imp().form.borrow().is_some() {
            return;
        }
        let form = build();
        let weak = Rc::downgrade(&form);
        form.save_button.connect_clicked(glib::clone!(
            #[weak(rename_to = dialog)]
            self,
            move |_| {
                if let Some(form) = weak.upgrade() {
                    let dialog = dialog.clone();
                    glib::spawn_future_local(async move { dialog.save_form(&form).await });
                }
            }
        ));
        self.show_form(&form.page, &form.cancel_button, form.clone());
    }

    fn open_workflow_form(&self, build: impl FnOnce() -> Rc<WorkflowForm>) {
        if self.imp().form.borrow().is_some() {
            return;
        }
        let form = build();
        form.show_keys(&self.hotkeys_status());
        if let Some(name) = form.original.clone() {
            form.keys_button.connect_clicked(glib::clone!(
                #[weak(rename_to = dialog)]
                self,
                move |_| {
                    let name = name.clone();
                    glib::spawn_future_local(async move { dialog.choose_keys(&name).await });
                }
            ));
        }
        let weak = Rc::downgrade(&form);
        form.save_button.connect_clicked(glib::clone!(
            #[weak(rename_to = dialog)]
            self,
            move |_| {
                if let Some(form) = weak.upgrade() {
                    dialog.save_workflow(&form);
                }
            }
        ));
        self.show_form(&form.page, &form.cancel_button, form.clone());
    }

    /// Shows a form's page, keeping `form` until it closes.
    fn show_form(&self, page: &adw::NavigationPage, cancel: &gtk::Button, form: Rc<dyn Any>) {
        cancel.connect_clicked(glib::clone!(
            #[weak(rename_to = dialog)]
            self,
            move |_| dialog.close_form()
        ));
        self.push_subpage(page);
        self.set_can_close(false);
        self.imp().form.replace(Some(form));
    }

    fn save_workflow(&self, form: &WorkflowForm) {
        let workflow = match form.answer() {
            Ok(workflow) => workflow,
            Err(problem) => return form.show_problem(Some(&problem)),
        };
        let change = |editor: &mut ConfigEditor| match &form.original {
            Some(name) => editor.update_workflow(name, &workflow),
            None => editor.add_workflow(&workflow),
        };
        if let Err(err) = config_file::try_edit(change) {
            return form.show_problem(Some(&first_line(&format!("{err:#}"))));
        }
        form.show_problem(None);
        if self.edit(change).is_some() {
            self.close_form();
            let verb = match form.original {
                Some(_) => "Saved",
                None => "Added",
            };
            self.toast(&format!("{verb} “{}”", workflow.name));
        }
    }

    fn close_form(&self) {
        if self.imp().form.take().is_some() {
            self.pop_subpage();
        }
        self.set_can_close(true);
    }

    /// Stores the form's secrets and writes its settings. The change is tried before any secret
    /// is stored, so a mistake in the form leaves the keyring alone.
    async fn save_form(&self, form: &Rc<UploaderForm>) {
        let answer = match form.answer() {
            Ok(answer) => answer,
            Err(problem) => return form.show_problem(Some(&problem)),
        };
        let change = |editor: &mut ConfigEditor| match &form.original {
            Some(name) => editor.update_uploader(name, &answer.settings),
            None => editor.add_uploader(&answer.settings),
        };
        if let Err(err) = config_file::try_edit(change) {
            return form.show_problem(Some(&first_line(&format!("{err:#}"))));
        }
        form.show_problem(None);

        form.save_button.set_sensitive(false);
        let secrets = answer.secrets.clone();
        let stored = runtime().spawn(async move {
            for (name, value) in &secrets {
                secrets::store(name, value).await?;
            }
            Ok::<_, secrets::SecretError>(())
        });
        let failed = match stored.await {
            Ok(Ok(())) => None,
            Ok(Err(err)) => Some(err.to_string()),
            Err(err) => Some(err.to_string()),
        };
        form.save_button.set_sensitive(true);
        if let Some(err) = failed {
            return form.show_problem(Some(&format!("Couldn't store a secret: {err}")));
        }

        // What the uploader used before, to remove what it no longer does.
        let used: Vec<String> = form
            .original
            .as_ref()
            .and_then(|name| {
                let rows = self.imp().uploader_rows.borrow();
                let row = rows.iter().find(|row| &row.name == name)?;
                Some(row.secret_names.clone())
            })
            .unwrap_or_default();
        // Read again, in case the file changed while the secrets were stored.
        let Some(config) = self.edit(change) else {
            return;
        };
        self.close_form();
        let verb = if form.original.is_some() {
            "Saved"
        } else {
            "Added"
        };
        let name = &answer.settings.name;
        match self.remove_unused_secrets(used, &config).await {
            Ok(0) => self.toast(&format!("{verb} “{name}”")),
            Ok(1) => self.toast(&format!(
                "{verb} “{name}” and removed the secret it no longer uses"
            )),
            Ok(n) => self.toast(&format!(
                "{verb} “{name}” and removed {n} secrets it no longer uses"
            )),
            Err(err) => self.report(
                "Couldn't Remove Unused Secrets",
                &format!("{err}. Remove them with “tidepool secret remove”."),
            ),
        }
        // The uploader may now refer to secrets that weren't looked up before.
        self.read_keyring(&config);
    }

    async fn import(&self) {
        let filter = gtk::FileFilter::new();
        filter.set_name(Some("ShareX Custom Uploaders"));
        filter.add_suffix("sxcu");
        let filters = gio::ListStore::new::<gtk::FileFilter>();
        filters.append(&filter);
        let chooser = gtk::FileDialog::builder()
            .title("Import a ShareX Custom Uploader")
            .modal(true)
            .filters(&filters)
            .default_filter(&filter)
            .build();
        let file = match chooser.open_future(self.window().as_ref()).await {
            Ok(file) => file,
            Err(err) => {
                if !dismissed(&err) {
                    self.report("Couldn't Import the Uploader", err.message());
                }
                return;
            }
        };
        let Some(path) = file.path() else {
            self.report(
                "Couldn't Import the Uploader",
                "Only files on this computer can be imported.",
            );
            return;
        };

        // Nothing else may change the file while the import does.
        self.set_groups_sensitive(false);
        let imported = runtime()
            .spawn(config_file::import(path, Naming::Unique))
            .await;
        self.reload();
        let imported = match imported {
            Ok(Ok(imported)) => imported,
            Ok(Err(err)) => {
                self.report("Couldn't Import the Uploader", &format!("{err:#}"));
                return;
            }
            Err(err) => {
                self.report("Couldn't Import the Uploader", &err.to_string());
                return;
            }
        };

        let mut notes: Vec<String> = imported
            .secrets
            .iter()
            .filter(|secret| secret.replaced)
            .map(|secret| {
                format!(
                    "Moved {} into the keyring as “{}”, replacing the secret stored under that name.",
                    secret.source, secret.name
                )
            })
            .collect();
        notes.extend(
            imported
                .ignored
                .iter()
                .map(|ignored| format!("Left out {ignored}.")),
        );
        let heading = format!("Imported “{}”", imported.name);
        match notes.is_empty() {
            true => self.toast(&heading),
            false => self.report(&heading, &notes.join("\n\n")),
        }
    }

    async fn choose_save_folder(&self) {
        let chooser = gtk::FileDialog::builder()
            .title("Choose a Save Folder")
            .accept_label("_Select")
            .modal(true)
            .build();
        let current = self
            .imp()
            .config
            .borrow()
            .as_ref()
            .map(|config| config_file::save_folder(&config.general));
        if let Some(folder) = current.filter(|folder| folder.is_dir()) {
            chooser.set_initial_folder(Some(&gio::File::for_path(folder)));
        }
        let folder = match chooser.select_folder_future(self.window().as_ref()).await {
            Ok(folder) => folder,
            Err(err) => {
                if !dismissed(&err) {
                    self.report("Couldn't Choose the Folder", err.message());
                }
                return;
            }
        };
        let setting = folder
            .path()
            .and_then(|path| folder_setting(&path, &glib::home_dir()));
        match setting {
            Some(setting) => drop(self.edit(|editor| editor.set_save_folder(Some(&setting)))),
            None => self.report(
                "Couldn't Use the Folder",
                "Only folders on this computer whose names are valid UTF-8 can be used.",
            ),
        }
    }

    async fn open_config(&self) {
        let path = config_file::path();
        if !path.exists()
            && let Err(err) = config_file::write("version = 1\n")
        {
            self.report("Couldn't Open the Config File", &format!("{err:#}"));
            return;
        }
        let launcher = gtk::FileLauncher::new(Some(&gio::File::for_path(&path)));
        if let Err(err) = launcher.launch_future(self.window().as_ref()).await
            && !dismissed(&err)
        {
            self.report("Couldn't Open the Config File", err.message());
        }
    }

    fn window(&self) -> Option<gtk::Window> {
        self.root().and_downcast()
    }

    fn toast(&self, title: &str) {
        self.add_toast(
            adw::Toast::builder()
                .title(glib_text(title))
                .use_markup(false)
                .build(),
        );
    }

    fn report(&self, heading: &str, body: &str) {
        let alert = adw::AlertDialog::new(Some(&glib_text(heading)), Some(&glib_text(body)));
        alert.add_response("close", "_Close");
        alert.present(Some(self));
    }
}

/// A button that opens a row's menu.
fn more_button(menu: &gio::Menu) -> gtk::MenuButton {
    gtk::MenuButton::builder()
        .icon_name("view-more-symbolic")
        .menu_model(menu)
        .valign(gtk::Align::Center)
        .tooltip_text("More Options")
        .css_classes(["flat"])
        .build()
}

fn add_action(
    group: &gio::SimpleActionGroup,
    name: &str,
    enabled: bool,
    activate: impl Fn() + 'static,
) -> gio::SimpleAction {
    let action = gio::SimpleAction::new(name, None);
    action.set_enabled(enabled);
    action.connect_activate(move |_, _| activate());
    group.add_action(&action);
    action
}

/// The secrets an uploader refers to, each once, in the order they appear.
fn secret_names(uploader: &UploaderConfig) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for name in uploader.uploader.secret_names() {
        if !names.iter().any(|seen| seen == name) {
            names.push(name.to_owned());
        }
    }
    names
}

fn dismissed(err: &glib::Error) -> bool {
    err.matches(gtk::DialogError::Dismissed) || err.matches(gtk::DialogError::Cancelled)
}

fn first_line(text: &str) -> String {
    text.lines().next().unwrap_or_default().to_owned()
}

/// `path` with the home folder written as `~`, for showing.
fn display_path(path: &Path, home: &Path) -> String {
    match path.strip_prefix(home) {
        Ok(rest) if rest.as_os_str().is_empty() => "~".to_owned(),
        Ok(rest) => format!("~/{}", rest.display()),
        Err(_) => path.display().to_string(),
    }
}

/// How the config file names a folder: from `~` if it's in the home folder, so the setting still
/// works if the home folder moves. `None` if the name isn't valid UTF-8.
fn folder_setting(path: &Path, home: &Path) -> Option<String> {
    let setting = match path.strip_prefix(home) {
        Ok(rest) if rest.as_os_str().is_empty() => PathBuf::from("~"),
        Ok(rest) => Path::new("~").join(rest),
        Err(_) => path.to_owned(),
    };
    setting.into_os_string().into_string().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folders_in_home_are_written_from_tilde() {
        let home = Path::new("/home/me");
        let setting = |path: &str| folder_setting(Path::new(path), home);
        assert_eq!(
            setting("/home/me/Pictures/Shots").as_deref(),
            Some("~/Pictures/Shots")
        );
        assert_eq!(setting("/home/me").as_deref(), Some("~"));
        assert_eq!(setting("/home/meow").as_deref(), Some("/home/meow"));
        assert_eq!(setting("/srv/shots").as_deref(), Some("/srv/shots"));
    }

    #[test]
    fn folder_names_that_arent_utf8_cant_be_written() {
        use std::{ffi::OsStr, os::unix::ffi::OsStrExt as _};
        let path = Path::new(OsStr::from_bytes(b"/srv/\xff"));
        assert_eq!(folder_setting(path, Path::new("/home/me")), None);
    }

    #[test]
    fn paths_in_home_are_shown_from_tilde() {
        let home = Path::new("/home/me");
        let shown = |path: &str| display_path(Path::new(path), home);
        assert_eq!(
            shown("/home/me/.config/tidepool/config.toml"),
            "~/.config/tidepool/config.toml"
        );
        assert_eq!(shown("/home/me"), "~");
        assert_eq!(shown("/etc/tidepool"), "/etc/tidepool");
    }

    #[test]
    fn folder_settings_round_trip_through_the_config() {
        // What the dialog writes is read back as the same folder.
        let home = Path::new("/home/me");
        let path = Path::new("/home/me/Pictures/Shots");
        let setting = folder_setting(path, home).unwrap();
        let text = format!("version = 1\n[general]\nsave_folder = \"{setting}\"\n");
        let config = Config::parse(&text).unwrap();
        assert_eq!(config.general.save_folder_in(home).as_deref(), Some(path));
    }
}
