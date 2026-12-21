//! The main window: the history of captures (ADR-0013), newest first.
//!
//! Each row's buttons and menu run the window's actions, which take the capture's id. The window
//! follows changes to the history made anywhere in this process, such as a capture finishing
//! while it's open.

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::HashSet;

use adw::{prelude::*, subclass::prelude::*};
use gtk::{gdk, gio, glib};
use tidepool_core::{
    history::{Entry, Upload},
    output,
    upload::Deletion,
};

use crate::{
    capture::{self, Left, Outcome},
    clipboard::Clipboard,
    glib_text,
    history::{self, Change},
    history_row::TidepoolHistoryRow,
    host_paths, upload,
};

mod imp {
    use super::*;

    #[derive(Debug, Default, gtk::CompositeTemplate)]
    #[template(resource = "/io/github/jdoiron94/Tidepool/window.ui")]
    pub struct TidepoolWindow {
        #[template_child]
        pub toast_overlay: TemplateChild<adw::ToastOverlay>,
        #[template_child]
        pub stack: TemplateChild<gtk::Stack>,
        #[template_child]
        pub list_view: TemplateChild<gtk::ListView>,
        #[template_child]
        pub error_page: TemplateChild<adw::StatusPage>,
        /// The captures shown, newest first, each an [`Entry`] in a `BoxedAnyObject`.
        pub entries: OnceCell<gio::ListStore>,
        /// Whether the history has been read, or why it couldn't be.
        pub loaded: RefCell<Option<Result<(), String>>>,
        /// Captures being uploaded from this window.
        pub uploading: RefCell<HashSet<i64>>,
        /// Bumped by each full reload, so a slower, older one is ignored.
        pub generation: Cell<u64>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for TidepoolWindow {
        const NAME: &'static str = "TidepoolWindow";
        type Type = super::TidepoolWindow;
        type ParentType = adw::ApplicationWindow;

        fn class_init(klass: &mut Self::Class) {
            klass.bind_template();
            klass.add_binding_action(gdk::Key::w, gdk::ModifierType::CONTROL_MASK, "window.close");
            klass.install_action("win.clear-history", None, |window, _, _| {
                let window = window.clone();
                glib::spawn_future_local(async move { window.clear().await });
            });
            install_entry_action(klass, "win.copy-image", |window, entry| async move {
                window.copy_image(entry).await;
            });
            install_entry_action(klass, "win.copy-link", |window, entry| async move {
                window.copy_link(entry).await;
            });
            install_entry_action(klass, "win.open-image", |window, entry| async move {
                window.open_image(entry).await;
            });
            install_entry_action(klass, "win.show-file", |window, entry| async move {
                window.show_file(entry).await;
            });
            install_entry_action(klass, "win.open-link", |window, entry| async move {
                if let Some(url) = entry.upload.url() {
                    window.open_uri(url).await;
                }
            });
            install_entry_action(
                klass,
                "win.open-deletion-page",
                |window, entry| async move {
                    if let Upload::Uploaded {
                        deletion: Some(Deletion::Link(link)),
                        ..
                    } = &entry.upload
                    {
                        window.open_uri(link).await;
                    }
                },
            );
            install_entry_action(klass, "win.upload", |window, entry| async move {
                window.upload(entry).await;
            });
            install_entry_action(klass, "win.delete-upload", |window, entry| async move {
                window.delete_upload(entry).await;
            });
            install_entry_action(klass, "win.remove", |window, entry| async move {
                window.remove(entry).await;
            });
        }

        fn instance_init(obj: &glib::subclass::InitializingObject<Self>) {
            obj.init_template();
        }
    }

    impl ObjectImpl for TidepoolWindow {
        fn constructed(&self) {
            self.parent_constructed();
            self.obj().setup();
        }
    }

    impl WidgetImpl for TidepoolWindow {}
    impl WindowImpl for TidepoolWindow {}
    impl ApplicationWindowImpl for TidepoolWindow {}
    impl AdwApplicationWindowImpl for TidepoolWindow {}
}

/// Installs an action that takes a capture's id and runs `run` on the capture, if it's still in
/// the window.
fn install_entry_action<F>(
    klass: &mut <imp::TidepoolWindow as ObjectSubclass>::Class,
    name: &str,
    run: fn(TidepoolWindow, Entry) -> F,
) where
    F: Future<Output = ()> + 'static,
{
    klass.install_action(
        name,
        Some(glib::VariantTy::INT64),
        move |window, _, target| {
            let Some(entry) = target
                .and_then(|target| target.get::<i64>())
                .and_then(|id| window.entry(id))
            else {
                return;
            };
            glib::spawn_future_local(run(window.clone(), entry));
        },
    );
}

glib::wrapper! {
    pub struct TidepoolWindow(ObjectSubclass<imp::TidepoolWindow>)
        @extends adw::ApplicationWindow, gtk::ApplicationWindow, gtk::Window, gtk::Widget,
        @implements gio::ActionGroup, gio::ActionMap, gtk::Accessible, gtk::Buildable,
            gtk::ConstraintTarget, gtk::Native, gtk::Root, gtk::ShortcutManager;
}

impl TidepoolWindow {
    pub fn new(app: &adw::Application) -> Self {
        glib::Object::builder().property("application", app).build()
    }

    fn setup(&self) {
        let imp = self.imp();
        // Connected before the window is shown, so the clipboard sees it get keyboard focus and
        // copies can be made straight from it.
        if let Err(err) = Clipboard::get() {
            tracing::debug!("the clipboard is unavailable: {err:#}");
        }

        let entries = gio::ListStore::new::<glib::BoxedAnyObject>();
        let factory = gtk::SignalListItemFactory::new();
        factory.connect_setup(|_, item| {
            if let Some(item) = item.downcast_ref::<gtk::ListItem>() {
                item.set_child(Some(&TidepoolHistoryRow::default()));
            }
        });
        factory.connect_bind(glib::clone!(
            #[weak(rename_to = window)]
            self,
            move |_, item| {
                let Some(item) = item.downcast_ref::<gtk::ListItem>() else {
                    return;
                };
                let (Some(row), Some(entry)) = (
                    item.child().and_downcast::<TidepoolHistoryRow>(),
                    item.item().and_downcast::<glib::BoxedAnyObject>(),
                ) else {
                    return;
                };
                let entry = entry.borrow::<Entry>();
                // A row shown again for the same capture, after a change to it, keeps its thumbnail.
                let same = row.id() == Some(entry.id);
                row.show(&entry, window.imp().uploading.borrow().contains(&entry.id));
                if !same {
                    row.set_thumbnail(None);
                    load_thumbnail(&row, entry.id);
                }
                if host_paths::unasked(&entry.path) {
                    window.learn_path(entry.path.clone());
                }
            }
        ));
        imp.list_view
            .set_model(Some(&gtk::NoSelection::new(Some(entries.clone()))));
        imp.list_view.set_factory(Some(&factory));
        imp.list_view.connect_activate(glib::clone!(
            #[weak(rename_to = window)]
            self,
            move |_, position| {
                if let Some(entry) = window.entry_at(position) {
                    glib::spawn_future_local(async move { window.open_image(entry).await });
                }
            }
        ));
        imp.entries
            .set(entries)
            .expect("the window is only set up once");

        let window = self.downgrade();
        history::connect_changed(move |change| match window.upgrade() {
            Some(window) => {
                window.follow(change);
                glib::ControlFlow::Continue
            }
            None => glib::ControlFlow::Break,
        });
        self.reload();
    }

    fn entries(&self) -> &gio::ListStore {
        self.imp().entries.get().expect("set up on construction")
    }

    fn entry_at(&self, position: u32) -> Option<Entry> {
        self.entries()
            .item(position)
            .and_downcast::<glib::BoxedAnyObject>()
            .map(|entry| entry.borrow::<Entry>().clone())
    }

    fn position(&self, id: i64) -> Option<u32> {
        (0..self.entries().n_items()).find(|&position| {
            self.entries()
                .item(position)
                .and_downcast::<glib::BoxedAnyObject>()
                .is_some_and(|entry| entry.borrow::<Entry>().id == id)
        })
    }

    fn entry(&self, id: i64) -> Option<Entry> {
        self.entry_at(self.position(id)?)
    }

    /// Reads the whole history again.
    fn reload(&self) {
        let generation = self.imp().generation.get() + 1;
        self.imp().generation.set(generation);
        let window = self.downgrade();
        glib::spawn_future_local(async move {
            let entries = history::with(|history| Ok(history.entries()?)).await;
            let Some(window) = window.upgrade() else {
                return;
            };
            if window.imp().generation.get() != generation {
                return;
            }
            let loaded = match entries {
                Ok(entries) => {
                    let objects: Vec<glib::BoxedAnyObject> =
                        entries.into_iter().map(glib::BoxedAnyObject::new).collect();
                    let store = window.entries();
                    store.splice(0, store.n_items(), &objects);
                    Ok(())
                }
                Err(err) => {
                    tracing::warn!("could not read the history: {err:#}");
                    Err(format!("{err:#}"))
                }
            };
            window.imp().loaded.replace(Some(loaded));
            window.show_page();
        });
    }

    /// Shows a change to the history.
    fn follow(&self, change: Change) {
        match change {
            Change::Added(id) | Change::Updated(id) => {
                let window = self.downgrade();
                glib::spawn_future_local(async move {
                    let entry = history::with(move |history| Ok(history.entry(id)?)).await;
                    let Some(window) = window.upgrade() else {
                        return;
                    };
                    match entry {
                        Ok(Some(entry)) => window.put(entry),
                        Ok(None) => window.take_out(id),
                        Err(err) => tracing::warn!("could not read the history: {err:#}"),
                    }
                    window.show_page();
                });
            }
            Change::Removed(id) => self.take_out(id),
            Change::Cleared => self.entries().remove_all(),
        }
        self.show_page();
    }

    /// Shows `entry` in its place, newest first, replacing the capture with its id if that's
    /// shown.
    fn put(&self, entry: Entry) {
        let store = self.entries();
        if let Some(position) = self.position(entry.id) {
            store.splice(position, 1, &[glib::BoxedAnyObject::new(entry)]);
            return;
        }
        let key = (entry.taken_at, entry.id);
        let position = (0..store.n_items())
            .find(|&position| {
                self.entry_at(position)
                    .is_some_and(|shown| (shown.taken_at, shown.id) < key)
            })
            .unwrap_or(store.n_items());
        store.insert(position, &glib::BoxedAnyObject::new(entry));
    }

    /// Shows capture `id` again, after something about it the row shows has changed. The list
    /// only binds its row again for a new item, so the entry goes back in a new one.
    fn refresh(&self, id: i64) {
        if let Some(position) = self.position(id)
            && let Some(entry) = self.entry_at(position)
        {
            self.entries()
                .splice(position, 1, &[glib::BoxedAnyObject::new(entry)]);
        }
    }

    /// Asks the document portal for the own path of the shared folder `path` is in, then shows
    /// again the captures in it with that path.
    fn learn_path(&self, path: std::path::PathBuf) {
        let window = self.downgrade();
        glib::spawn_future_local(async move {
            if host_paths::learn(&path).await
                && let Some(window) = window.upgrade()
            {
                window.refresh_shared();
            }
        });
    }

    /// Shows again each capture that's shown with another path than its own, after the document
    /// portal gave the path of a folder it shares.
    fn refresh_shared(&self) {
        let store = self.entries();
        for position in 0..store.n_items() {
            if let Some(entry) = self.entry_at(position)
                && host_paths::shown(&entry.path) != entry.path
            {
                store.splice(position, 1, &[glib::BoxedAnyObject::new(entry)]);
            }
        }
    }

    fn take_out(&self, id: i64) {
        if let Some(position) = self.position(id) {
            self.entries().remove(position);
        }
    }

    fn show_page(&self) {
        let imp = self.imp();
        let page = match &*imp.loaded.borrow() {
            None => "loading",
            Some(Err(err)) => {
                imp.error_page.set_description(Some(&glib_text(err)));
                "error"
            }
            Some(Ok(())) if self.entries().n_items() == 0 => "empty",
            Some(Ok(())) => "history",
        };
        imp.stack.set_visible_child_name(page);
        self.action_set_enabled("win.clear-history", page == "history");
    }

    fn app(&self) -> Option<adw::Application> {
        self.application().and_downcast::<adw::Application>()
    }

    fn toast(&self, title: &str) {
        self.imp()
            .toast_overlay
            .add_toast(adw::Toast::new(&glib_text(title)));
    }

    /// Shows a problem that needs more room than a toast.
    fn show_problem(&self, heading: &str, problem: &str) {
        let dialog = adw::AlertDialog::new(Some(heading), Some(&glib_text(problem)));
        dialog.add_response("close", "_Close");
        dialog.present(Some(self));
    }

    /// Asks before doing something that can't be undone. Returns whether the user agreed.
    async fn confirm(&self, heading: &str, body: &str, action: &str) -> bool {
        let dialog = adw::AlertDialog::new(Some(heading), Some(&glib_text(body)));
        dialog.add_responses(&[("cancel", "_Cancel"), ("confirm", action)]);
        dialog.set_response_appearance("confirm", adw::ResponseAppearance::Destructive);
        dialog.set_default_response(Some("cancel"));
        dialog.set_close_response("cancel");
        dialog.choose_future(Some(self)).await == "confirm"
    }

    /// The capture's file, or `None` after saying it's gone.
    fn existing_file(&self, entry: &Entry) -> Option<gio::File> {
        if entry.path.exists() {
            Some(gio::File::for_path(&entry.path))
        } else {
            let shown = host_paths::shown(&entry.path);
            self.toast(&format!("{} was moved or deleted", shown.display()));
            None
        }
    }

    async fn copy_image(&self, entry: Entry) {
        let Some(app) = self.app() else { return };
        if self.existing_file(&entry).is_none() {
            return;
        }
        let copied = match capture::saved_png(&entry.path).await {
            Ok(png) => capture::copy_png_from_window(&app, &png).await,
            Err(err) => Err(format!("{err:#}")),
        };
        match copied {
            Ok(()) => self.toast("Image copied"),
            Err(reason) => self.show_problem("The Image Wasn't Copied", &reason),
        }
    }

    async fn copy_link(&self, entry: Entry) {
        let (Some(app), Some(url)) = (self.app(), entry.upload.url()) else {
            return;
        };
        match capture::copy_text_from_window(&app, url).await {
            Ok(()) => self.toast("Link copied"),
            Err(reason) => self.show_problem("The Link Wasn't Copied", &reason),
        }
    }

    async fn open_image(&self, entry: Entry) {
        let Some(file) = self.existing_file(&entry) else {
            return;
        };
        if let Err(err) = gtk::FileLauncher::new(Some(&file))
            .launch_future(Some(self))
            .await
        {
            self.launch_failed(&err);
        }
    }

    async fn show_file(&self, entry: Entry) {
        let Some(file) = self.existing_file(&entry) else {
            return;
        };
        if let Err(err) = gtk::FileLauncher::new(Some(&file))
            .open_containing_folder_future(Some(self))
            .await
        {
            self.launch_failed(&err);
        }
    }

    async fn open_uri(&self, uri: &str) {
        if let Err(err) = gtk::UriLauncher::new(uri).launch_future(Some(self)).await {
            self.launch_failed(&err);
        }
    }

    fn launch_failed(&self, err: &glib::Error) {
        // Closing the app chooser isn't a failure.
        if !err.matches(gtk::DialogError::Dismissed) && !err.matches(gtk::DialogError::Cancelled) {
            self.show_problem("It Couldn't Be Opened", err.message());
        }
    }

    async fn upload(&self, entry: Entry) {
        let Some(app) = self.app() else { return };
        if self.existing_file(&entry).is_none() {
            return;
        }
        if !self.imp().uploading.borrow_mut().insert(entry.id) {
            self.toast("It's already uploading");
            return;
        }
        self.refresh(entry.id);
        let outcome = capture::upload_saved(&app, &entry.path, Some(entry.id), false).await;
        self.imp().uploading.borrow_mut().remove(&entry.id);
        self.refresh(entry.id);
        match outcome {
            Ok(Outcome::Uploaded {
                left: Left::Failed(reason),
                ..
            }) => self.show_problem("Uploaded, but the Link Wasn't Copied", &reason),
            Ok(Outcome::Uploaded { .. }) => self.toast("Uploaded, and the link copied"),
            Ok(Outcome::UploadFailed { error, .. }) => self.show_problem("Upload Failed", &error),
            Ok(Outcome::Saved { .. } | Outcome::Cancelled) => {}
            Err(err) => self.show_problem("Upload Failed", &format!("{err:#}")),
        }
    }

    async fn delete_upload(&self, entry: Entry) {
        let Upload::Uploaded {
            uploader,
            url,
            deletion: Some(deletion @ Deletion::Object { .. }),
        } = entry.upload
        else {
            return;
        };
        let body = format!(
            "{url} will be deleted from {uploader}, and links to it will stop working. The saved \
             screenshot stays."
        );
        if !self.confirm("Delete the Upload?", &body, "_Delete").await {
            return;
        }
        if let Err(err) = upload::delete(uploader, deletion).await {
            self.show_problem("The Upload Wasn't Deleted", &format!("{err:#}"));
            return;
        }
        let id = entry.id;
        match history::with(move |history| Ok(history.record_upload_deleted(id)?)).await {
            Ok(_) => history::changed(Change::Updated(id)),
            Err(err) => tracing::warn!("could not record the deletion in the history: {err:#}"),
        }
        self.toast("Upload deleted");
    }

    async fn remove(&self, entry: Entry) {
        let kept = history::keeps(&entry.path) && entry.path.exists();
        // Once it's gone, so is the only way to delete its upload from Tidepool.
        let upload = match &entry.upload {
            Upload::Uploaded {
                url,
                deletion: Some(_),
                ..
            } => Some(url),
            _ => None,
        };
        let warning = match (kept, upload) {
            (false, None) => None,
            (true, None) => Some(
                "The screenshot wasn't saved anywhere else, so its image will be deleted."
                    .to_owned(),
            ),
            (false, Some(url)) => Some(format!(
                "Tidepool won't be able to delete the upload at {url} any more. The saved \
                 screenshot and the upload stay."
            )),
            (true, Some(url)) => Some(format!(
                "The screenshot wasn't saved anywhere else, so its image will be deleted. The \
                 upload at {url} stays, but Tidepool won't be able to delete it any more."
            )),
        };
        if let Some(warning) = warning
            && !self
                .confirm("Remove from History?", &warning, "_Remove")
                .await
        {
            return;
        }
        if let Err(err) = history::remove(entry.id, entry.path).await {
            self.show_problem("It Wasn't Removed", &format!("{err:#}"));
        }
    }

    async fn clear(&self) {
        let confirmed = self
            .confirm(
                "Clear the History?",
                "Every screenshot will be removed from the history, along with the links to its \
                 upload and the means to delete it. The saved screenshots and the uploads stay, \
                 but screenshots that were only kept here are deleted.",
                "_Clear",
            )
            .await;
        if !confirmed {
            return;
        }
        if let Err(err) = history::clear().await {
            self.show_problem("The History Wasn't Cleared", &format!("{err:#}"));
        }
    }
}

/// Loads capture `id`'s thumbnail into `row`, if the row still shows that capture by then.
fn load_thumbnail(row: &TidepoolHistoryRow, id: i64) {
    let row = row.downgrade();
    glib::spawn_future_local(async move {
        let image = history::with(move |history| {
            history
                .thumbnail(id)?
                .map(|bytes| output::decode(&bytes))
                .transpose()
                .map_err(Into::into)
        })
        .await;
        let Some(row) = row.upgrade().filter(|row| row.id() == Some(id)) else {
            return;
        };
        match image {
            Ok(Some(image)) => row.set_thumbnail(Some(capture::texture(&image).upcast_ref())),
            Ok(None) => {}
            Err(err) => tracing::debug!("could not load a thumbnail: {err:#}"),
        }
    });
}
