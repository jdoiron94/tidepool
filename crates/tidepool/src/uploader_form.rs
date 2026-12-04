//! The forms that add and change uploaders, shown as a page of Preferences (ADR-0011).
//!
//! A form shows every setting of its uploader's type except whether it's turned on, and gives
//! back `UploaderSettings` for `ConfigEditor` to write. Secrets are typed into the form too and
//! stored in the keyring when it's saved: the S3 secret access key has its own row, and every
//! other `{secret:NAME}` written in a setting gets a row as soon as it's typed.

use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, HashSet},
    rc::{Rc, Weak},
};

use adw::prelude::*;
use gtk::{gio, glib};
use tidepool_core::{
    config::{UploaderKind, UploaderSettings},
    secrets,
    upload::{
        BodyKind, HttpConfig, HttpMethod, S3Config,
        template::{Template, Use},
    },
};

use crate::{glib_text, runtime::runtime};

/// A form's answer: the settings, and the secrets to store first.
pub struct Answer {
    pub settings: UploaderSettings,
    pub secrets: Vec<(String, String)>,
}

pub struct UploaderForm {
    pub page: adw::NavigationPage,
    pub save_button: gtk::Button,
    pub cancel_button: gtk::Button,
    /// The uploader's name when the form opened, or `None` for a new uploader.
    pub original: Option<String>,
    banner: adw::Banner,
    name: adw::EntryRow,
    timeout: adw::SpinRow,
    retries: adw::SpinRow,
    kind: Kind,
    secrets_group: adw::PreferencesGroup,
    secret_rows: RefCell<Vec<(String, adw::PasswordEntryRow)>>,
}

impl std::fmt::Debug for UploaderForm {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UploaderForm")
            .field("original", &self.original)
            .finish_non_exhaustive()
    }
}

enum Kind {
    Http(HttpRows),
    S3(S3Rows),
}

struct HttpRows {
    request_url: adw::EntryRow,
    method: adw::ComboRow,
    body: adw::ComboRow,
    file_form_name: adw::EntryRow,
    headers: Rc<Pairs>,
    parameters: Rc<Pairs>,
    arguments: Rc<Pairs>,
    url: adw::EntryRow,
    deletion_url: adw::EntryRow,
    error_message: adw::EntryRow,
}

struct S3Rows {
    endpoint: adw::EntryRow,
    region: adw::EntryRow,
    bucket: adw::EntryRow,
    path_style: adw::SwitchRow,
    access_key_id: adw::EntryRow,
    secret_access_key: adw::PasswordEntryRow,
    /// The setting as written before, kept unless a new key is typed.
    written_secret: String,
    key: adw::EntryRow,
    public_url: adw::EntryRow,
    acl: adw::EntryRow,
}

const BODY_KINDS: [BodyKind; 2] = [BodyKind::Multipart, BodyKind::Binary];

impl UploaderForm {
    /// A form for a new HTTP uploader.
    pub fn new_http() -> Rc<Self> {
        let settings = UploaderSettings::new("", UploaderKind::Http(HttpConfig::default()));
        Self::new(settings, false)
    }

    /// A form for new S3-compatible storage.
    pub fn new_s3() -> Rc<Self> {
        let settings = UploaderSettings::new("", UploaderKind::S3(S3Config::default()));
        Self::new(settings, false)
    }

    /// A form that changes the uploader with these settings.
    pub fn existing(settings: UploaderSettings) -> Rc<Self> {
        Self::new(settings, true)
    }

    fn new(settings: UploaderSettings, exists: bool) -> Rc<Self> {
        let original = exists.then(|| settings.name.clone());
        let title = match (&original, &settings.kind) {
            (Some(name), _) => name.clone(),
            (None, UploaderKind::Http(_)) => "Add HTTP Uploader".to_owned(),
            (None, UploaderKind::S3(_)) => "Add S3 Storage".to_owned(),
        };

        let page = adw::PreferencesPage::new();
        let name = entry("Name", &settings.name);
        page.add(&group(None, None, &[name.upcast_ref()]));

        let kind = match &settings.kind {
            UploaderKind::Http(http) => Kind::Http(http_rows(&page, http)),
            UploaderKind::S3(s3) => Kind::S3(s3_rows(&page, s3)),
        };

        let secrets_group = group(
            Some("Secrets"),
            Some(
                "Settings can refer to a value in the system keyring as {secret:NAME}. Values \
                 typed here are stored there when the uploader is saved.",
            ),
            &[],
        );
        secrets_group.set_visible(false);
        page.add(&secrets_group);

        let timeout = adw::SpinRow::with_range(1.0, 3600.0, 1.0);
        timeout.set_title("Timeout");
        timeout.set_subtitle("Seconds to wait for each attempt");
        timeout.set_value(settings.timeout as f64);
        let retries = adw::SpinRow::with_range(0.0, 10.0, 1.0);
        retries.set_title("Retries");
        retries.set_subtitle("Attempts after a failure that might be temporary");
        retries.set_value(f64::from(settings.retries));
        page.add(&group(
            Some("Attempts"),
            None,
            &[timeout.upcast_ref(), retries.upcast_ref()],
        ));

        let cancel_button = gtk::Button::with_mnemonic("_Cancel");
        let save_button = gtk::Button::builder()
            .label(if original.is_some() { "_Save" } else { "_Add" })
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
        view.set_content(Some(&page));
        let page = adw::NavigationPage::builder()
            .title(glib_text(&title))
            .child(&view)
            .can_pop(false)
            .build();

        let form = Rc::new(Self {
            page,
            save_button,
            cancel_button,
            original,
            banner,
            name,
            timeout,
            retries,
            kind,
            secrets_group,
            secret_rows: RefCell::new(Vec::new()),
        });
        form.watch();
        form.show_secret_rows();
        form
    }

    /// Updates the secret rows as settings change, and clears a problem once it's dealt with.
    fn watch(self: &Rc<Self>) {
        let changed = {
            let form = Rc::downgrade(self);
            Rc::new(move || {
                if let Some(form) = form.upgrade() {
                    form.show_secret_rows();
                }
            })
        };
        let mut entries = vec![self.name.clone()];
        match &self.kind {
            Kind::Http(rows) => {
                entries.extend([rows.request_url.clone(), rows.file_form_name.clone()]);
                entries.extend([
                    rows.url.clone(),
                    rows.deletion_url.clone(),
                    rows.error_message.clone(),
                ]);
                for pairs in [&rows.headers, &rows.parameters, &rows.arguments] {
                    pairs.on_change.replace(Some(changed.clone()));
                }
                let multipart = [
                    rows.file_form_name.clone().upcast::<gtk::Widget>(),
                    rows.arguments.group.clone().upcast(),
                ];
                let show_multipart = move |body: &adw::ComboRow| {
                    let is_multipart =
                        BODY_KINDS.get(body.selected() as usize) == Some(&BodyKind::Multipart);
                    for widget in &multipart {
                        widget.set_visible(is_multipart);
                    }
                };
                show_multipart(&rows.body);
                rows.body
                    .connect_selected_notify(move |body| show_multipart(body));
            }
            Kind::S3(rows) => {
                entries.extend([
                    rows.endpoint.clone(),
                    rows.region.clone(),
                    rows.bucket.clone(),
                    rows.access_key_id.clone(),
                    rows.key.clone(),
                    rows.public_url.clone(),
                    rows.acl.clone(),
                ]);
                rows.secret_access_key
                    .connect_changed(|row| row.remove_css_class("error"));
            }
        }
        for entry in entries {
            let changed = changed.clone();
            entry.connect_changed(move |entry| {
                entry.remove_css_class("error");
                changed();
            });
        }
    }

    /// Shows a row for each secret the settings refer to, keeping what's been typed in rows that
    /// stay.
    fn show_secret_rows(&self) {
        let names = self.secret_names();
        let mut rows = self.secret_rows.borrow_mut();
        if rows.iter().map(|(name, _)| name).eq(names.iter()) {
            return;
        }
        for (_, row) in rows.iter() {
            self.secrets_group.remove(row);
        }
        let mut kept: Vec<(String, adw::PasswordEntryRow)> = Vec::new();
        for name in &names {
            let row = match rows.iter().position(|(old, _)| old == name) {
                Some(index) => rows.swap_remove(index).1,
                None => self.secret_row(name),
            };
            self.secrets_group.add(&row);
            kept.push((name.clone(), row));
        }
        *rows = kept;
        self.secrets_group.set_visible(!names.is_empty());
    }

    fn secret_row(&self, name: &str) -> adw::PasswordEntryRow {
        let row = adw::PasswordEntryRow::builder()
            .title(glib_text(name))
            .use_markup(false)
            .build();
        let status = gtk::Image::new();
        look_up(&status, name.to_owned());
        row.add_suffix(&status);
        row
    }

    /// The secrets the settings refer to, each once, apart from the S3 secret access key, which
    /// has its own row.
    fn secret_names(&self) -> Vec<String> {
        let texts: Vec<String> = match &self.kind {
            Kind::Http(rows) => [rows.request_url.text().to_string()]
                .into_iter()
                .chain(
                    [&rows.headers, &rows.parameters, &rows.arguments]
                        .into_iter()
                        .flat_map(|pairs| pairs.values().into_values()),
                )
                .collect(),
            Kind::S3(rows) => vec![rows.access_key_id.text().into(), rows.key.text().into()],
        };
        let mut names: Vec<String> = Vec::new();
        for text in texts {
            let Ok(template) = Template::parse(&text, Use::Request) else {
                continue;
            };
            for name in template.secret_names() {
                if !names.iter().any(|seen| seen == name) {
                    names.push(name.to_owned());
                }
            }
        }
        names
    }

    /// The settings and secrets in the form, or the row to fix and why.
    pub fn answer(&self) -> Result<Answer, String> {
        let name = required(&self.name, "Enter a name for the uploader")?;
        let mut secrets: Vec<(String, String)> = self
            .secret_rows
            .borrow()
            .iter()
            .filter(|(_, row)| !row.text().is_empty())
            .map(|(name, row)| (name.clone(), row.text().to_string()))
            .collect();
        let kind = match &self.kind {
            Kind::Http(rows) => {
                let defaults = HttpConfig::default();
                let request_url = required(&rows.request_url, "Enter the URL to upload to")?;
                if !is_web_address(&request_url) {
                    rows.request_url.add_css_class("error");
                    rows.request_url.grab_focus();
                    return Err("The request URL must start with http:// or https://".to_owned());
                }
                UploaderKind::Http(HttpConfig {
                    request_url,
                    method: HttpMethod::ALL
                        .get(rows.method.selected() as usize)
                        .copied()
                        .unwrap_or_default(),
                    parameters: rows.parameters.values(),
                    headers: rows.headers.values(),
                    body: BODY_KINDS
                        .get(rows.body.selected() as usize)
                        .copied()
                        .unwrap_or_default(),
                    arguments: rows.arguments.values(),
                    file_form_name: text_or(&rows.file_form_name, &defaults.file_form_name),
                    url: text_or(&rows.url, &defaults.url),
                    deletion_url: optional(&rows.deletion_url),
                    error_message: optional(&rows.error_message),
                })
            }
            Kind::S3(rows) => {
                let defaults = S3Config::default();
                let typed = rows.secret_access_key.text();
                let secret_access_key = if typed.is_empty() {
                    if rows.written_secret.is_empty() {
                        rows.secret_access_key.add_css_class("error");
                        rows.secret_access_key.grab_focus();
                        return Err("Enter the secret access key".to_owned());
                    }
                    rows.written_secret.clone()
                } else {
                    let secret = secret_placeholder(&rows.written_secret)
                        .unwrap_or_else(|| secrets::secret_name(&name, "secret access key"));
                    secrets.push((secret.clone(), typed.to_string()));
                    format!("{{secret:{secret}}}")
                };
                UploaderKind::S3(S3Config {
                    endpoint: required(&rows.endpoint, "Enter the storage service's address")?,
                    region: text_or(&rows.region, &defaults.region),
                    bucket: required(&rows.bucket, "Enter the bucket's name")?,
                    access_key_id: required(&rows.access_key_id, "Enter the access key ID")?,
                    secret_access_key,
                    key: text_or(&rows.key, &defaults.key),
                    public_url: optional(&rows.public_url),
                    path_style: rows.path_style.is_active(),
                    acl: optional(&rows.acl),
                })
            }
        };
        Ok(Answer {
            settings: UploaderSettings {
                name,
                timeout: self.timeout.value() as u64,
                retries: self.retries.value() as u32,
                kind,
            },
            secrets,
        })
    }

    /// Says what's wrong, or clears that with `None`.
    pub fn show_problem(&self, problem: Option<&str>) {
        self.banner
            .set_title(&glib_text(problem.unwrap_or_default()));
        self.banner.set_revealed(problem.is_some());
    }
}

/// A list of names and values, such as the request's headers, with a button to add one.
struct Pairs {
    group: adw::PreferencesGroup,
    add_row: adw::ButtonRow,
    noun: &'static str,
    rows: RefCell<Vec<(String, adw::EntryRow)>>,
    on_change: RefCell<Option<Rc<dyn Fn()>>>,
    asking: Cell<bool>,
}

impl Pairs {
    fn new(
        title: &str,
        description: &str,
        noun: &'static str,
        values: &BTreeMap<String, String>,
    ) -> Rc<Self> {
        let group = group(Some(title), Some(description), &[]);
        let add_row = adw::ButtonRow::builder()
            .title(format!("Add {noun}…"))
            .start_icon_name("list-add-symbolic")
            .build();
        group.add(&add_row);
        let pairs = Rc::new(Self {
            group,
            add_row,
            noun,
            rows: RefCell::new(Vec::new()),
            on_change: RefCell::new(None),
            asking: Cell::new(false),
        });
        for (name, value) in values {
            pairs.add(name, value);
        }
        let weak = Rc::downgrade(&pairs);
        let add = gio::SimpleAction::new("add", None);
        add.connect_activate(move |_, _| {
            if let Some(pairs) = weak.upgrade() {
                glib::spawn_future_local(async move { pairs.ask_for_name().await });
            }
        });
        let actions = gio::SimpleActionGroup::new();
        actions.add_action(&add);
        pairs.add_row.insert_action_group("pairs", Some(&actions));
        pairs.add_row.set_action_name(Some("pairs.add"));
        pairs
    }

    fn values(&self) -> BTreeMap<String, String> {
        self.rows
            .borrow()
            .iter()
            .map(|(name, row)| (name.clone(), row.text().to_string()))
            .collect()
    }

    fn add(self: &Rc<Self>, name: &str, value: &str) -> adw::EntryRow {
        let row = entry(name, value);
        let remove = gtk::Button::builder()
            .icon_name("user-trash-symbolic")
            .tooltip_text(format!("Remove {}", self.noun))
            .valign(gtk::Align::Center)
            .css_classes(["flat"])
            .build();
        remove.update_property(&[gtk::accessible::Property::Label(&glib_text(&format!(
            "Remove {name}"
        )))]);
        row.add_suffix(&remove);
        let weak: Weak<Self> = Rc::downgrade(self);
        let key = name.to_owned();
        remove.connect_clicked(move |_| {
            if let Some(pairs) = weak.upgrade() {
                pairs.remove(&key);
            }
        });
        let weak: Weak<Self> = Rc::downgrade(self);
        row.connect_changed(move |_| {
            if let Some(pairs) = weak.upgrade() {
                pairs.changed();
            }
        });
        // Before the button that adds another.
        self.group.remove(&self.add_row);
        self.group.add(&row);
        self.group.add(&self.add_row);
        self.rows.borrow_mut().push((name.to_owned(), row.clone()));
        row
    }

    fn remove(&self, name: &str) {
        let removed = {
            let mut rows = self.rows.borrow_mut();
            rows.iter()
                .position(|(row_name, _)| row_name == name)
                .map(|index| rows.remove(index).1)
        };
        if let Some(row) = removed {
            self.group.remove(&row);
            self.add_row.grab_focus();
            self.changed();
        }
    }

    fn changed(&self) {
        let on_change = self.on_change.borrow().clone();
        if let Some(on_change) = on_change {
            on_change();
        }
    }

    async fn ask_for_name(self: Rc<Self>) {
        if self.asking.replace(true) {
            return;
        }
        let entry = adw::EntryRow::builder()
            .title("Name")
            .activates_default(true)
            .build();
        let list = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .css_classes(["boxed-list"])
            .build();
        list.append(&entry);
        let alert = adw::AlertDialog::new(Some(&format!("Add {}", self.noun)), None);
        alert.set_extra_child(Some(&list));
        alert.add_responses(&[("cancel", "_Cancel"), ("add", "_Add")]);
        alert.set_response_appearance("add", adw::ResponseAppearance::Suggested);
        alert.set_default_response(Some("add"));
        alert.set_close_response("cancel");
        alert.set_response_enabled("add", false);
        let taken: HashSet<String> = self
            .rows
            .borrow()
            .iter()
            .map(|(name, _)| name.clone())
            .collect();
        entry.connect_changed(glib::clone!(
            #[weak]
            alert,
            move |entry| {
                let name = entry.text();
                let name = name.trim();
                alert.set_response_enabled("add", !name.is_empty() && !taken.contains(name));
            }
        ));
        let response = alert.choose_future(Some(&self.group)).await;
        self.asking.set(false);
        let name = entry.text().trim().to_owned();
        if response == "add" && !name.is_empty() {
            let row = self.add(&name, "");
            row.grab_focus();
            self.changed();
        }
    }
}

fn http_rows(page: &adw::PreferencesPage, http: &HttpConfig) -> HttpRows {
    let request_url = entry("Request URL", &http.request_url);
    let method = combo(
        "Method",
        &HttpMethod::ALL.map(HttpMethod::name),
        HttpMethod::ALL.iter().position(|m| *m == http.method),
    );
    let body = combo(
        "Send the Image As",
        &["Multipart form", "Whole request body"],
        BODY_KINDS.iter().position(|b| *b == http.body),
    );
    let file_form_name = entry("Image Form Field", &http.file_form_name);
    page.add(&group(
        Some("Request"),
        None,
        &[
            request_url.upcast_ref(),
            method.upcast_ref(),
            body.upcast_ref(),
            file_form_name.upcast_ref(),
        ],
    ));

    let headers = Pairs::new("Headers", "Sent with the request", "Header", &http.headers);
    let parameters = Pairs::new(
        "URL Parameters",
        "Added to the request URL",
        "Parameter",
        &http.parameters,
    );
    let arguments = Pairs::new(
        "Form Fields",
        "Sent with the image in the multipart form",
        "Field",
        &http.arguments,
    );
    for pairs in [&headers, &parameters, &arguments] {
        page.add(&pairs.group);
    }

    let url = entry("Link", &http.url);
    let deletion_url = entry(
        "Deletion Link",
        http.deletion_url.as_deref().unwrap_or_default(),
    );
    let error_message = entry(
        "Error Message",
        http.error_message.as_deref().unwrap_or_default(),
    );
    page.add(&group(
        Some("Response"),
        Some(
            "Where to find these in the server's answer, such as {json:data.link}. The link \
             is the whole answer by default.",
        ),
        &[
            url.upcast_ref(),
            deletion_url.upcast_ref(),
            error_message.upcast_ref(),
        ],
    ));

    HttpRows {
        request_url,
        method,
        body,
        file_form_name,
        headers,
        parameters,
        arguments,
        url,
        deletion_url,
        error_message,
    }
}

fn s3_rows(page: &adw::PreferencesPage, s3: &S3Config) -> S3Rows {
    let endpoint = entry("Endpoint", &s3.endpoint);
    let region = entry("Region", &s3.region);
    let bucket = entry("Bucket", &s3.bucket);
    let path_style = adw::SwitchRow::builder()
        .title("Path-Style Addressing")
        .subtitle(
            "Put the bucket in the path rather than the host name, as MinIO and Garage usually \
             need. It goes there anyway when it can't go in the host name, such as with an IP \
             address endpoint",
        )
        .active(s3.path_style)
        .build();
    page.add(&group(
        Some("Storage"),
        Some("Such as https://s3.us-east-1.amazonaws.com, or your MinIO or R2 address"),
        &[
            endpoint.upcast_ref(),
            region.upcast_ref(),
            bucket.upcast_ref(),
            path_style.upcast_ref(),
        ],
    ));

    let access_key_id = entry("Access Key ID", &s3.access_key_id);
    let secret_access_key = adw::PasswordEntryRow::builder()
        .title("Secret Access Key")
        .build();
    if let Some(name) = secret_placeholder(&s3.secret_access_key) {
        let status = gtk::Image::new();
        look_up(&status, name);
        secret_access_key.add_suffix(&status);
    }
    page.add(&group(
        Some("Credentials"),
        Some(
            "The secret access key is kept in the system keyring. Leave it empty to keep the \
             one stored.",
        ),
        &[access_key_id.upcast_ref(), secret_access_key.upcast_ref()],
    ));

    let key = entry("Object Name", &s3.key);
    let public_url = entry("Public URL", s3.public_url.as_deref().unwrap_or_default());
    let acl = entry("Canned ACL", s3.acl.as_deref().unwrap_or_default());
    page.add(&group(
        Some("Links"),
        Some(
            "The link is the public URL followed by the object name. Without a public URL, \
             it's the object's own address, which only works for a public bucket. A canned \
             ACL such as public-read is only for buckets that use ACLs.",
        ),
        &[key.upcast_ref(), public_url.upcast_ref(), acl.upcast_ref()],
    ));

    S3Rows {
        endpoint,
        region,
        bucket,
        path_style,
        access_key_id,
        secret_access_key,
        written_secret: s3.secret_access_key.clone(),
        key,
        public_url,
        acl,
    }
}

fn group(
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

fn entry(title: &str, text: &str) -> adw::EntryRow {
    adw::EntryRow::builder()
        .title(glib_text(title))
        .text(glib_text(text))
        .use_markup(false)
        .build()
}

fn combo(title: &str, items: &[&str], selected: Option<usize>) -> adw::ComboRow {
    adw::ComboRow::builder()
        .title(title)
        .model(&gtk::StringList::new(items))
        .selected(selected.unwrap_or(0) as u32)
        .build()
}

/// The row's text, or a problem pointing at the row if it's empty.
fn required(row: &adw::EntryRow, problem: &str) -> Result<String, String> {
    let text = row.text().trim().to_owned();
    if text.is_empty() {
        row.add_css_class("error");
        row.grab_focus();
        return Err(problem.to_owned());
    }
    Ok(text)
}

fn text_or(row: &adw::EntryRow, default: &str) -> String {
    let text = row.text().trim().to_owned();
    if text.is_empty() {
        default.to_owned()
    } else {
        text
    }
}

fn optional(row: &adw::EntryRow) -> Option<String> {
    let text = row.text().trim().to_owned();
    (!text.is_empty()).then_some(text)
}

/// Whether a request URL is a web address. It's a template, so it's only checked when an upload
/// fills it in, but a mistake is clearer here. One that starts with a placeholder can't be told.
fn is_web_address(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    lower.starts_with("http://") || lower.starts_with("https://") || url.starts_with('{')
}

/// The secret a setting is, if it's written as nothing but `{secret:NAME}`.
fn secret_placeholder(text: &str) -> Option<String> {
    let name = text.strip_prefix("{secret:")?.strip_suffix('}')?;
    secrets::is_valid_name(name).then(|| name.to_owned())
}

/// Shows whether the secret called `name` is stored, once the keyring says.
fn look_up(status: &gtk::Image, name: String) {
    show_stored(status, None);
    glib::spawn_future_local(glib::clone!(
        #[weak]
        status,
        async move {
            let lookup = runtime().spawn(async move {
                let found = secrets::lookup([name.as_str()]).await?;
                Ok::<_, secrets::SecretError>(found.get(&name).is_some())
            });
            match lookup.await {
                Ok(Ok(stored)) => show_stored(&status, Some(stored)),
                Ok(Err(err)) => tracing::warn!(%err, "could not read the keyring"),
                Err(err) => tracing::warn!(%err, "reading the keyring failed"),
            }
        }
    ));
}

/// Shows whether a secret is stored, or nothing if that isn't known.
fn show_stored(status: &gtk::Image, stored: Option<bool>) {
    let (icon, tip) = match stored {
        Some(true) => ("object-select-symbolic", "Stored"),
        Some(false) => (
            "dialog-warning-symbolic",
            "Not stored, so uploads with this uploader fail",
        ),
        None => ("", ""),
    };
    status.set_icon_name(Some(icon));
    status.set_tooltip_text(Some(tip));
    status.set_visible(stored.is_some());
    status.update_property(&[gtk::accessible::Property::Description(tip)]);
    match stored {
        Some(false) => status.add_css_class("warning"),
        _ => status.remove_css_class("warning"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_urls_must_be_web_addresses() {
        assert!(is_web_address("https://img.example.com/up"));
        assert!(is_web_address("HTTP://127.0.0.1:8765/upload"));
        assert!(is_web_address("{secret:upload-url}"));
        assert!(!is_web_address("not a url"));
        assert!(!is_web_address("ftp://files.example.com/"));
    }

    #[test]
    fn only_whole_secret_settings_name_a_secret() {
        assert_eq!(
            secret_placeholder("{secret:r2-key}").as_deref(),
            Some("r2-key")
        );
        assert_eq!(secret_placeholder("Bearer {secret:x}"), None);
        assert_eq!(secret_placeholder("{secret:bad name}"), None);
        assert_eq!(secret_placeholder("{secret:a}{secret:b}"), None);
    }
}
