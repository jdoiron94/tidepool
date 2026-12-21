//! A capture in the history window: its thumbnail, when and how it was taken, its link or file,
//! a button that copies it and a menu of everything else that can be done with it.

use std::{cell::Cell, path::Path};

use adw::subclass::prelude::*;
use gtk::{gdk, gio, glib, prelude::*};
use tidepool_core::{
    history::{Entry, Upload},
    upload::Deletion,
};

use crate::{glib_text, history, host_paths};

mod imp {
    use super::*;

    #[derive(Debug, Default, gtk::CompositeTemplate)]
    #[template(resource = "/io/github/jdoiron94/Tidepool/history-row.ui")]
    pub struct TidepoolHistoryRow {
        #[template_child]
        pub thumbnail: TemplateChild<gtk::Picture>,
        #[template_child]
        pub title: TemplateChild<gtk::Label>,
        #[template_child]
        pub details: TemplateChild<gtk::Label>,
        #[template_child]
        pub status: TemplateChild<gtk::Label>,
        #[template_child]
        pub copy_button: TemplateChild<gtk::Button>,
        #[template_child]
        pub menu_button: TemplateChild<gtk::MenuButton>,
        /// The capture shown, once one is.
        pub id: Cell<Option<i64>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for TidepoolHistoryRow {
        const NAME: &'static str = "TidepoolHistoryRow";
        type Type = super::TidepoolHistoryRow;
        type ParentType = gtk::Box;

        fn class_init(klass: &mut Self::Class) {
            klass.bind_template();
        }

        fn instance_init(obj: &glib::subclass::InitializingObject<Self>) {
            obj.init_template();
        }
    }

    impl ObjectImpl for TidepoolHistoryRow {}
    impl WidgetImpl for TidepoolHistoryRow {}
    impl BoxImpl for TidepoolHistoryRow {}
}

glib::wrapper! {
    pub struct TidepoolHistoryRow(ObjectSubclass<imp::TidepoolHistoryRow>)
        @extends gtk::Box, gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget, gtk::Orientable;
}

impl Default for TidepoolHistoryRow {
    fn default() -> Self {
        glib::Object::new()
    }
}

impl TidepoolHistoryRow {
    /// The capture shown.
    pub fn id(&self) -> Option<i64> {
        self.imp().id.get()
    }

    /// Shows `entry`, which is being uploaded if `uploading`. The thumbnail is left as it is, for
    /// the caller to load.
    pub fn show(&self, entry: &Entry, uploading: bool) {
        let imp = self.imp();
        imp.id.set(Some(entry.id));
        imp.title.set_label(&when(entry.taken_at));
        imp.details.set_label(&format!(
            "{} · {} × {}",
            mode_label(&entry.mode),
            entry.width,
            entry.height
        ));

        let (status, tooltip, is_error) = match uploading {
            true => ("Uploading…".to_owned(), None, false),
            false => status(
                entry,
                &host_paths::shown(&entry.path),
                entry.path.exists(),
                history::keeps(&entry.path),
            ),
        };
        // A link is cut in the middle, keeping its host and file name; anything else at the end.
        imp.status.set_ellipsize(match entry.upload.url() {
            Some(url) if status == url => gtk::pango::EllipsizeMode::Middle,
            _ => gtk::pango::EllipsizeMode::End,
        });
        imp.status.set_label(&glib_text(&status));
        imp.status
            .set_tooltip_text(tooltip.map(|tooltip| glib_text(&tooltip)).as_deref());
        if is_error {
            imp.status.add_css_class("error");
            imp.status.remove_css_class("dim-label");
        } else {
            imp.status.remove_css_class("error");
            imp.status.add_css_class("dim-label");
        }

        let (action, label) = match entry.upload.url() {
            Some(_) => ("win.copy-link", "Copy Link"),
            None => ("win.copy-image", "Copy Image"),
        };
        imp.copy_button.set_action_name(Some(action));
        imp.copy_button
            .set_action_target_value(Some(&entry.id.to_variant()));
        imp.copy_button.set_tooltip_text(Some(label));
        imp.copy_button
            .update_property(&[gtk::accessible::Property::Label(label)]);
        imp.menu_button.set_menu_model(Some(&menu(entry)));
    }

    pub fn set_thumbnail(&self, texture: Option<&gdk::Texture>) {
        self.imp().thumbnail.set_paintable(texture);
    }
}

/// When a capture was taken, such as “Today, 09:01:43” or “2 December 2026, 09:01:43”.
fn when(taken_at: i64) -> String {
    let (Ok(time), Ok(now)) = (
        glib::DateTime::from_unix_local(taken_at),
        glib::DateTime::now_local(),
    ) else {
        return String::new();
    };
    let day = |time: &glib::DateTime| (time.year(), time.day_of_year());
    let date = if day(&time) == day(&now) {
        "Today".to_owned()
    } else if now
        .add_days(-1)
        .is_ok_and(|yesterday| day(&yesterday) == day(&time))
    {
        "Yesterday".to_owned()
    } else {
        time.format("%-d %B %Y")
            .map(String::from)
            .unwrap_or_default()
    };
    let clock = time.format("%X").map(String::from).unwrap_or_default();
    format!("{date}, {clock}")
}

fn mode_label(mode: &str) -> &str {
    match mode {
        "region" => "Region",
        "window" => "Window",
        "monitor" => "Monitor",
        "desktop" => "Desktop",
        other => other,
    }
}

/// The line about where a capture is: its link, its file, or what went wrong. `shown` is the
/// path to show for its file, and `kept` is whether its image is only kept in the history.
/// Returns the line, a tooltip with more, and whether it reports a problem.
fn status(
    entry: &Entry,
    shown: &Path,
    file_exists: bool,
    kept: bool,
) -> (String, Option<String>, bool) {
    let file = match kept {
        true => "Not saved, only kept here".to_owned(),
        false => shown.file_name().map_or_else(
            || shown.display().to_string(),
            |name| name.to_string_lossy().into_owned(),
        ),
    };
    match &entry.upload {
        Upload::Uploaded { url, uploader, .. } => (
            url.clone(),
            Some(format!("Uploaded with {uploader}")),
            false,
        ),
        Upload::Failed { error } => (format!("Upload failed: {error}"), Some(error.clone()), true),
        _ if !file_exists => (
            "The file was moved or deleted".to_owned(),
            Some(shown.display().to_string()),
            true,
        ),
        Upload::Deleted { uploader, .. } => (
            format!("{file} · upload deleted from {uploader}"),
            Some(shown.display().to_string()),
            false,
        ),
        Upload::None => (file, Some(shown.display().to_string()), false),
    }
}

/// The row's menu. Each item runs a window action on the capture.
fn menu(entry: &Entry) -> gio::Menu {
    let target = entry.id.to_variant();
    let section = |items: &[(&str, &str)]| {
        let section = gio::Menu::new();
        for (label, action) in items {
            let item = gio::MenuItem::new(Some(label), None);
            item.set_action_and_target_value(Some(action), Some(&target));
            section.append_item(&item);
        }
        section
    };
    let has_link = entry.upload.url().is_some();

    let mut copy = vec![("Copy Image", "win.copy-image")];
    let mut open = vec![("Open Image", "win.open-image")];
    if has_link {
        copy.push(("Copy Link", "win.copy-link"));
        open.push(("Open Link", "win.open-link"));
    }
    open.push(("Show in Files", "win.show-file"));
    let upload: &[(&str, &str)] = match &entry.upload {
        Upload::None => &[("Upload", "win.upload")],
        Upload::Failed { .. } => &[("Retry Upload", "win.upload")],
        Upload::Deleted { .. } => &[("Upload Again", "win.upload")],
        Upload::Uploaded {
            deletion: Some(Deletion::Object { .. }),
            ..
        } => &[("Delete Upload…", "win.delete-upload")],
        Upload::Uploaded {
            deletion: Some(Deletion::Link(_)),
            ..
        } => &[("Open Deletion Page", "win.open-deletion-page")],
        Upload::Uploaded { deletion: None, .. } => &[],
    };

    let menu = gio::Menu::new();
    menu.append_section(None, &section(&copy));
    menu.append_section(None, &section(&open));
    if !upload.is_empty() {
        menu.append_section(None, &section(upload));
    }
    menu.append_section(None, &section(&[("Remove from History", "win.remove")]));
    menu
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    fn entry(upload: Upload) -> Entry {
        Entry {
            id: 1,
            taken_at: 0,
            mode: "region".to_owned(),
            width: 10,
            height: 10,
            path: PathBuf::from("/shots/a.png"),
            upload,
        }
    }

    /// The path shown for the file of an `entry`.
    fn a_png() -> &'static Path {
        Path::new("/shots/a.png")
    }

    #[test]
    fn the_status_shows_the_link_the_file_or_the_problem() {
        let uploaded = entry(Upload::Uploaded {
            uploader: "host".to_owned(),
            url: "https://i.example/a.png".to_owned(),
            deletion: None,
        });
        assert_eq!(
            status(&uploaded, a_png(), false, false).0,
            "https://i.example/a.png"
        );

        let failed = entry(Upload::Failed {
            error: "offline".to_owned(),
        });
        assert_eq!(
            status(&failed, a_png(), true, false),
            (
                "Upload failed: offline".to_owned(),
                Some("offline".to_owned()),
                true
            )
        );

        assert_eq!(
            status(&entry(Upload::None), a_png(), true, false).0,
            "a.png"
        );
        assert_eq!(
            status(&entry(Upload::None), a_png(), true, true).0,
            "Not saved, only kept here"
        );
        let missing = status(&entry(Upload::None), a_png(), false, false);
        assert_eq!(missing.0, "The file was moved or deleted");
        assert!(missing.2);

        let deleted = entry(Upload::Deleted {
            uploader: "host".to_owned(),
            url: "https://i.example/a.png".to_owned(),
        });
        assert_eq!(
            status(&deleted, a_png(), true, false).0,
            "a.png · upload deleted from host"
        );
    }

    #[test]
    fn the_status_shows_the_path_it_is_given() {
        // Such as a shared folder's own path, for a capture saved in it through the document
        // portal.
        let mut saved = entry(Upload::None);
        saved.path = PathBuf::from("/run/user/1000/doc/5434dcf5/Shots/b.png");
        let shown = Path::new("/home/me/Shots/b.png");
        assert_eq!(
            status(&saved, shown, true, false),
            (
                "b.png".to_owned(),
                Some("/home/me/Shots/b.png".to_owned()),
                false
            )
        );
        assert_eq!(
            status(&saved, shown, false, false).1.as_deref(),
            Some("/home/me/Shots/b.png")
        );
    }

    /// The labels of a menu's items, section by section.
    fn labels(menu: &gio::Menu) -> Vec<Vec<String>> {
        (0..menu.n_items())
            .map(|section| {
                let section = menu
                    .item_link(section, gio::MENU_LINK_SECTION)
                    .expect("every item is a section");
                (0..section.n_items())
                    .map(|item| {
                        section
                            .item_attribute_value(item, gio::MENU_ATTRIBUTE_LABEL, None)
                            .and_then(|label| label.get::<String>())
                            .unwrap_or_default()
                    })
                    .collect()
            })
            .collect()
    }

    #[test]
    fn the_menu_offers_what_can_be_done_with_the_capture() {
        assert_eq!(
            labels(&menu(&entry(Upload::None))),
            [
                vec!["Copy Image"],
                vec!["Open Image", "Show in Files"],
                vec!["Upload"],
                vec!["Remove from History"],
            ]
        );
        let object = entry(Upload::Uploaded {
            uploader: "bucket".to_owned(),
            url: "https://s3.example/a.png".to_owned(),
            deletion: Some(Deletion::Object {
                key: "a.png".to_owned(),
                address: "https://s3.example/b/a.png".to_owned(),
            }),
        });
        assert_eq!(
            labels(&menu(&object)),
            [
                vec!["Copy Image", "Copy Link"],
                vec!["Open Image", "Open Link", "Show in Files"],
                vec!["Delete Upload…"],
                vec!["Remove from History"],
            ]
        );
        let link = entry(Upload::Uploaded {
            uploader: "host".to_owned(),
            url: "https://i.example/a.png".to_owned(),
            deletion: Some(Deletion::Link("https://i.example/d".to_owned())),
        });
        assert_eq!(labels(&menu(&link))[2], ["Open Deletion Page"]);
        let failed = entry(Upload::Failed {
            error: "offline".to_owned(),
        });
        assert_eq!(labels(&menu(&failed))[2], ["Retry Upload"]);
    }
}
