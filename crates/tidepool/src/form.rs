//! The parts the forms in Preferences are made of.

use adw::prelude::*;

use crate::glib_text;

/// The page around a form: a header with buttons to cancel and save, and a banner that says
/// what's wrong.
pub struct Shell {
    pub page: adw::NavigationPage,
    pub cancel_button: gtk::Button,
    pub save_button: gtk::Button,
    pub banner: adw::Banner,
}

impl Shell {
    pub fn new(title: &str, save_label: &str, content: &adw::PreferencesPage) -> Self {
        let cancel_button = gtk::Button::with_mnemonic("_Cancel");
        let save_button = gtk::Button::builder()
            .label(save_label)
            .use_underline(true)
            .css_classes(["suggested-action"])
            .build();
        let header = adw::HeaderBar::builder()
            .show_start_title_buttons(false)
            .show_end_title_buttons(false)
            .build();
        header.pack_start(&cancel_button);
        header.pack_end(&save_button);
        let banner = adw::Banner::builder().use_markup(false).build();
        let view = adw::ToolbarView::new();
        view.add_top_bar(&header);
        view.add_top_bar(&banner);
        view.set_content(Some(content));
        let page = adw::NavigationPage::builder()
            .title(glib_text(title))
            .child(&view)
            .can_pop(false)
            .build();
        Self {
            page,
            cancel_button,
            save_button,
            banner,
        }
    }
}

/// Says what's wrong in a form's banner, or clears that with `None`.
pub fn show_problem(banner: &adw::Banner, problem: Option<&str>) {
    banner.set_title(&glib_text(problem.unwrap_or_default()));
    banner.set_revealed(problem.is_some());
}

pub fn group(
    title: Option<&str>,
    description: Option<&str>,
    rows: &[&gtk::Widget],
) -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::new();
    if let Some(title) = title {
        group.set_title(title);
    }
    if let Some(description) = description {
        group.set_description(Some(description));
    }
    for row in rows {
        group.add(*row);
    }
    group
}

pub fn entry(title: &str, text: &str) -> adw::EntryRow {
    adw::EntryRow::builder()
        .title(glib_text(title))
        .text(glib_text(text))
        .use_markup(false)
        .build()
}

pub fn combo(title: &str, items: &[&str], selected: Option<usize>) -> adw::ComboRow {
    adw::ComboRow::builder()
        .title(title)
        .model(&gtk::StringList::new(items))
        .selected(selected.unwrap_or(0) as u32)
        .build()
}

/// The row's text, or a problem pointing at the row if it's empty.
pub fn required(row: &adw::EntryRow, problem: &str) -> Result<String, String> {
    let text = row.text().trim().to_owned();
    if text.is_empty() {
        row.add_css_class("error");
        row.grab_focus();
        return Err(problem.to_owned());
    }
    Ok(text)
}
