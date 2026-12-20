//! Global shortcuts that run workflows, through the GlobalShortcuts portal (ADR-0003, ADR-0014).
//!
//! While hotkeys are turned on in the config, Tidepool keeps running, starts at login, and has one
//! shortcut registered for each workflow. The desktop asks the user which keys to use and
//! remembers them. A worker on the Tokio runtime talks to the portal; everything else happens on
//! the main thread.
//!
//! What GNOME 50 does shapes the worker:
//!
//! - Registering shortcuts it knows doesn't ask again, so that's quiet at login. Anything new
//!   shows its dialog for the whole list.
//! - Cancelling the dialog leaves the session without any shortcuts, even the ones accepted
//!   before, so those are registered again on their own.
//! - It forgets the keys of shortcuts that are left out, and keeps the description it saw first.
//!   Shortcuts are therefore described by their workflow's name, which is also their id.
//! - A shortcut the user left without keys is known too, so it isn't asked about again. To have
//!   the user choose a workflow's keys, its shortcut is left out once and then registered again.
//!   The dialog then shows the other shortcuts with their keys.
//! - Its dialog stays up if the app that asked goes away, so a change made meanwhile waits for the
//!   answer.

use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    pin::pin,
    sync::{
        Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use adw::prelude::*;
use ashpd::{
    AppID, WindowIdentifier,
    desktop::{
        Session,
        background::{BackgroundProxy, BackgroundRequestOptions},
        global_shortcuts::{Activated, GlobalShortcuts, NewShortcut, Shortcut, ShortcutsChanged},
    },
    zbus::{
        self,
        fdo::{self, PropertiesProxy},
        names::InterfaceName,
    },
};
use futures_util::{StreamExt as _, stream::BoxStream};
use gtk::{gio, glib};
use tokio::sync::{mpsc, watch};

use crate::{APP_ID, capture, config_file, runtime::runtime};

const SHORTCUTS: &str = "org.freedesktop.portal.GlobalShortcuts";
const REGISTRY: &str = "org.freedesktop.host.portal.Registry";

/// How long to wait before registering the shortcuts again after losing the portal. It doubles
/// each time, up to the longest.
const FIRST_RETRY: Duration = Duration::from_secs(2);
const LONGEST_RETRY: Duration = Duration::from_secs(120);

/// A refusal that comes sooner than this is the desktop's own, since nobody answers a dialog that
/// fast.
const FASTEST_ANSWER: Duration = Duration::from_millis(500);

/// How the hotkeys are doing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status {
    /// They're turned off.
    Off,
    /// Being registered. The desktop may be asking the user about them.
    Asking,
    /// Registered. Holds each workflow's keys as the desktop describes them, leaving out workflows
    /// that have none.
    On(BTreeMap<String, String>),
    /// Something that may pass got in the way, so they'll be registered again soon.
    Retrying(String),
    /// This desktop doesn't offer global shortcuts to apps.
    Unsupported,
    /// They can't be registered, for this reason.
    Failed(String),
}

enum Event {
    Status(Status),
    /// The user pressed this workflow's keys.
    Pressed(String),
    /// The user turned the desktop's offer down.
    Declined,
}

type Events = mpsc::UnboundedSender<Event>;
type Listener = Box<dyn Fn(&Status) -> glib::ControlFlow>;

struct Service {
    app: glib::WeakRef<adw::Application>,
    /// The names of the workflows to register, or `None` while hotkeys are off.
    wanted: watch::Sender<Option<Vec<String>>>,
    /// Workflows whose keys the user wants to choose.
    chosen: mpsc::UnboundedSender<String>,
    status: Status,
    /// Keeps Tidepool running while it's waiting for a key press.
    hold: Option<gio::ApplicationHoldGuard>,
    _monitor: Option<gio::FileMonitor>,
}

thread_local! {
    static SERVICE: RefCell<Option<Service>> = const { RefCell::new(None) };
    static LISTENERS: RefCell<Vec<Listener>> = const { RefCell::new(Vec::new()) };
}

/// The main window as other processes refer to it, while it's open.
static PARENT: Mutex<Option<String>> = Mutex::new(None);

/// Whether the desktop can show its own settings for the shortcuts, as far as the last
/// registration showed.
static CONFIGURABLE: AtomicBool = AtomicBool::new(false);

fn parent() -> MutexGuard<'static, Option<String>> {
    PARENT.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Starts looking after the hotkeys as [`start`] does, with the desktop's dialog about them shown
/// over `window`. Otherwise it can open behind it, where nobody would find it.
pub fn start_under(app: &adw::Application, window: &gtk::Window) {
    let toplevel = window
        .surface()
        .and_downcast::<gdk_wayland::WaylandToplevel>()
        .filter(|_| parent().is_none());
    let exporting = toplevel.is_some_and(|toplevel| {
        window.connect_unrealize(|_| *parent() = None);
        toplevel.export_handle(glib::clone!(
            #[weak]
            app,
            move |_, handle| {
                *parent() = handle.ok().map(str::to_owned);
                start(&app);
            }
        ))
    });
    if !exporting {
        start(app);
    }
}

/// Starts looking after the hotkeys, following the config file from then on.
pub fn start(app: &adw::Application) {
    if SERVICE.with_borrow(Option::is_some) {
        return;
    }
    let (wanted, watching) = watch::channel(None);
    let (events, mut received) = mpsc::unbounded_channel();
    let (chosen, choosing) = mpsc::unbounded_channel();
    SERVICE.set(Some(Service {
        app: app.downgrade(),
        wanted,
        chosen,
        status: Status::Off,
        hold: None,
        _monitor: config_file::watch(refresh),
    }));
    refresh();
    runtime().spawn(work(watching, choosing, events, record_path()));
    let app = app.downgrade();
    glib::spawn_future_local(async move {
        while let Some(event) = received.recv().await {
            let Some(app) = app.upgrade() else { return };
            match event {
                Event::Status(status) => show(status),
                Event::Pressed(name) => capture::run_in_background(&app, &name, Duration::ZERO),
                Event::Declined => turn_off(),
            }
        }
    });
}

/// Registers the workflows as the config file is now, or none if hotkeys are turned off.
pub fn refresh() {
    let config = match config_file::load() {
        Ok(config) => config,
        Err(err) => {
            tracing::warn!("keeping the hotkeys as they were: {err:#}");
            return;
        }
    };
    let names = config.general.hotkeys.then(|| {
        config
            .workflows
            .into_iter()
            .map(|workflow| workflow.name)
            .collect::<Vec<_>>()
    });
    SERVICE.with_borrow_mut(|service| {
        let Some(service) = service else { return };
        let wants_some = names.is_some();
        let changed = service.wanted.send_if_modified(|wanted| {
            let changed = *wanted != names;
            *wanted = names;
            changed
        });
        // The worker's next status says whether there's still a reason to keep running.
        if changed && wants_some && service.hold.is_none() {
            service.hold = service.app.upgrade().map(|app| app.hold());
        }
    });
}

/// Whether choosing the keys of the workflow called `name` makes the desktop forget the ones it
/// has, so that cancelling its dialog leaves it without any. `keys` are the workflows' keys now.
///
/// That's so when every one of `names` has keys, since there's no other shortcut to bring the
/// dialog up with, unless the desktop has its own settings to show instead.
pub fn choosing_forgets(name: &str, names: &[String], keys: &BTreeMap<String, String>) -> bool {
    keys.contains_key(name)
        && names.iter().all(|wanted| keys.contains_key(wanted))
        && !CONFIGURABLE.load(Ordering::Relaxed)
}

/// Has the desktop ask which keys should run the workflow called `name`, even if it has some. Does
/// nothing unless the hotkeys are on.
pub fn choose_keys(name: &str) {
    SERVICE.with_borrow(|service| {
        if let Some(service) = service {
            let _ = service.chosen.send(name.to_owned());
        }
    });
}

/// Turns hotkeys off in the config file, after the user turned the desktop's offer down. Asking
/// again at every login would be a nuisance.
fn turn_off() {
    match config_file::edit(|editor| editor.set_hotkeys(false)) {
        Ok(_) => refresh(),
        Err(err) => tracing::warn!("could not turn hotkeys off: {err:#}"),
    }
}

/// Whether the hotkeys are keeping Tidepool running, to wait for a key press.
pub fn keep_running() -> bool {
    SERVICE.with_borrow(|service| {
        service
            .as_ref()
            .is_some_and(|service| service.hold.is_some())
    })
}

pub fn status() -> Status {
    SERVICE.with_borrow(|service| {
        service
            .as_ref()
            .map_or(Status::Off, |service| service.status.clone())
    })
}

/// Calls `listener` on the main thread when the status changes, until it returns
/// [`glib::ControlFlow::Break`].
pub fn connect_status(listener: impl Fn(&Status) -> glib::ControlFlow + 'static) {
    LISTENERS.with_borrow_mut(|listeners| listeners.push(Box::new(listener)));
}

fn show(status: Status) {
    tracing::debug!(?status, "hotkeys");
    SERVICE.with_borrow_mut(|service| {
        let Some(service) = service else { return };
        let waiting = match &status {
            Status::Asking | Status::On(_) | Status::Retrying(_) => true,
            // It may have been turned on again since.
            Status::Off => service.wanted.borrow().is_some(),
            Status::Unsupported | Status::Failed(_) => false,
        };
        match waiting {
            true if service.hold.is_none() => {
                service.hold = service.app.upgrade().map(|app| app.hold());
            }
            true => {}
            false => service.hold = None,
        }
        service.status = status.clone();
    });
    let listeners = LISTENERS.take();
    let mut kept: Vec<Listener> = listeners
        .into_iter()
        .filter(|listener| listener(&status).is_continue())
        .collect();
    LISTENERS.with_borrow_mut(|added| {
        kept.append(added);
        *added = kept;
    });
}

/// Whether this desktop offers global shortcuts to apps. If that can't be told, it's assumed to.
pub async fn supported() -> bool {
    let offered = runtime().spawn(async {
        let connection = zbus::Connection::session().await?;
        offers(&connection, SHORTCUTS).await
    });
    !matches!(offered.await, Ok(Ok(false)))
}

/// Whether the portal has `interface`. ashpd doesn't notice when one is missing, and takes it for
/// an old version instead.
async fn offers(connection: &zbus::Connection, interface: &'static str) -> zbus::Result<bool> {
    let properties = PropertiesProxy::builder(connection)
        .destination("org.freedesktop.portal.Desktop")
        .path("/org/freedesktop/portal/desktop")
        .build()
        .await?;
    match properties
        .get_all(InterfaceName::from_static_str(interface)?)
        .await
    {
        Ok(_) => Ok(true),
        Err(
            fdo::Error::InvalidArgs(_)
            | fdo::Error::UnknownInterface(_)
            | fdo::Error::UnknownObject(_)
            | fdo::Error::ServiceUnknown(_),
        ) => Ok(false),
        Err(err) => Err(err.into()),
    }
}

/// The keys in a desktop's description of a shortcut, such as “Shift+Ctrl+Y” for GNOME's
/// “Press <Shift><Control>y”. A description without keys in GTK's notation is used as it is.
pub fn key_label(description: &str) -> String {
    description
        .split_whitespace()
        .next_back()
        .and_then(gtk::accelerator_parse)
        .map_or_else(
            || description.to_owned(),
            |(key, modifiers)| gtk::accelerator_get_label(key, modifiers).into(),
        )
}

/// Why shortcuts couldn't be registered.
enum Problem {
    /// The user said no.
    Declined,
    Unsupported,
    /// The desktop doesn't know Tidepool, because its launcher isn't installed.
    NotInstalled,
    /// Something that may pass.
    Other(String),
}

impl From<ashpd::Error> for Problem {
    fn from(err: ashpd::Error) -> Self {
        match err {
            ashpd::Error::PortalNotFound(_) => Self::Unsupported,
            // GNOME answers “other” rather than “cancelled” when its dialog is cancelled.
            ashpd::Error::Response(_) => Self::Declined,
            err => Self::Other(err.to_string()),
        }
    }
}

impl From<zbus::Error> for Problem {
    fn from(err: zbus::Error) -> Self {
        Self::Other(err.to_string())
    }
}

/// Which workflows to register, and which of those to ask the user about. Kept apart from the
/// portal so that it can be tested.
#[derive(Debug, Default)]
struct Plan {
    /// The workflows to have shortcuts for, or `None` while hotkeys are off.
    names: Option<Vec<String>>,
    /// Whether the config has been looked at in this run.
    started: bool,
    /// The workflows the desktop has a shortcut for, with keys or without. Registering those again
    /// is quiet. Kept between runs.
    known: BTreeSet<String>,
    /// Workflows to ask the user about.
    asking: BTreeSet<String>,
    /// Workflows the desktop knows that have to be left out once, so that it forgets them and
    /// asks about them again.
    forgetting: BTreeSet<String>,
    /// Whether the user is being offered hotkeys, so that saying no turns them off.
    offering: bool,
}

impl Plan {
    fn new(known: BTreeSet<String>) -> Self {
        Self {
            known,
            ..Self::default()
        }
    }

    /// Takes in the workflows the config now wants shortcuts for.
    ///
    /// The user is asked about new workflows, and about all of them when hotkeys are turned on.
    /// Tidepool starting doesn't count as turning them on unless the desktop knows none of them,
    /// so the user isn't asked at login about workflows they put off.
    fn update(&mut self, names: Option<Vec<String>>) {
        match (&self.names, &names) {
            (_, None) => {
                self.asking.clear();
                self.forgetting.clear();
                self.offering = false;
            }
            (None, Some(new)) => {
                let quiet = !self.started && new.iter().any(|name| self.known.contains(name));
                if !quiet {
                    self.asking = new.iter().cloned().collect();
                    self.offering = true;
                }
            }
            (Some(old), Some(new)) => self
                .asking
                .extend(new.iter().filter(|name| !old.contains(name)).cloned()),
        }
        self.started = true;
        self.names = names;
    }

    /// The workflows to register, in the config's order.
    fn target(&self) -> Vec<String> {
        self.names
            .iter()
            .flatten()
            .filter(|name| self.known.contains(*name) || self.asking.contains(*name))
            .cloned()
            .collect()
    }

    /// Has the desktop show its dialog at the next registration, so that the user can choose
    /// `name`'s keys there. `keys` are the workflows' keys now. Returns whether `name` is one of
    /// the workflows.
    ///
    /// The desktop only asks about shortcuts it doesn't know, and only forgets one, keys and all,
    /// when it's left out. So the dialog is brought up with a shortcut that has no keys to lose:
    /// `name`'s if it has none, or else one the desktop doesn't know, or one without keys. The
    /// dialog lists them all, and cancelling it leaves the others as they were. Only when every
    /// workflow has keys does `name` have to lose its own (see [`choosing_forgets`]).
    fn choose(&mut self, name: &str, keys: &BTreeMap<String, String>) -> bool {
        let Some(names) = &self.names else {
            return false;
        };
        if !names.iter().any(|wanted| wanted == name) {
            return false;
        }
        let spare = match keys.contains_key(name) {
            false => name,
            true => names
                .iter()
                .find(|wanted| !self.known.contains(*wanted))
                .or_else(|| names.iter().find(|wanted| !keys.contains_key(*wanted)))
                .map_or(name, String::as_str),
        }
        .to_owned();
        if self.known.remove(&spare) {
            self.forgetting.insert(spare.clone());
        }
        self.asking.insert(spare);
        true
    }

    /// The workflows to register first so the desktop forgets the ones being asked about again,
    /// if there are any.
    fn forget_first(&self) -> Option<Vec<String>> {
        (!self.forgetting.is_empty()).then(|| {
            self.target()
                .into_iter()
                .filter(|name| !self.forgetting.contains(name))
                .collect()
        })
    }

    /// Notes that `registered` were registered on their own, to forget the rest.
    fn forgotten(&mut self, registered: &[String]) {
        self.known = registered.iter().cloned().collect();
        self.forgetting.clear();
    }

    /// Notes that the user accepted `registered`, with or without keys.
    fn accepted(&mut self, registered: &[String]) {
        self.known = registered.iter().cloned().collect();
        self.asking.clear();
        self.forgetting.clear();
        self.offering = false;
    }

    /// Notes that the user cancelled the desktop's dialog, so that only the workflows it knows are
    /// registered next. Returns whether to turn hotkeys off, because the user turned the offer down
    /// and nothing would be left.
    fn declined(&mut self) -> bool {
        // A dialog without any new workflows means the desktop didn't know these after all.
        let only_known = self.asking.is_empty();
        if only_known {
            self.known.clear();
        }
        self.asking.clear();
        self.forgetting.clear();
        let offered = std::mem::take(&mut self.offering) || only_known;
        offered && self.target().is_empty()
    }
}

/// Where Tidepool keeps the names of the workflows the desktop knows, one to a line, which names
/// can't span.
fn record_path() -> PathBuf {
    glib::user_state_dir().join("tidepool").join("shortcuts")
}

fn parse_record(text: &str) -> BTreeSet<String> {
    text.lines()
        .filter(|line| !line.is_empty())
        .map(str::to_owned)
        .collect()
}

fn format_record(names: &BTreeSet<String>) -> String {
    names.iter().map(|name| format!("{name}\n")).collect()
}

/// The record of the workflows the desktop knows, as it is in its file.
struct Record {
    path: PathBuf,
    written: BTreeSet<String>,
}

impl Record {
    /// Reads the record. Without one, the desktop is taken to know none of the workflows.
    fn read(path: PathBuf) -> Self {
        let written = match std::fs::read_to_string(&path) {
            Ok(text) => parse_record(&text),
            Err(err) => {
                if err.kind() != std::io::ErrorKind::NotFound {
                    tracing::warn!(%err, "could not read which shortcuts the desktop knows");
                }
                BTreeSet::new()
            }
        };
        Self { path, written }
    }

    /// Writes `known` to the file, if it has changed. A failure is only logged: it costs the
    /// user at most a question at the next login.
    fn keep(&mut self, known: &BTreeSet<String>) {
        if *known == self.written {
            return;
        }
        let written = match self.path.parent() {
            Some(folder) => std::fs::create_dir_all(folder),
            None => Ok(()),
        }
        .and_then(|()| std::fs::write(&self.path, format_record(known)));
        match written {
            Ok(()) => self.written.clone_from(known),
            Err(err) => tracing::warn!(%err, "could not record which shortcuts the desktop knows"),
        }
    }
}

/// Waits for the wanted shortcuts to change, dropping requests to choose keys meanwhile. Returns
/// `false` once Tidepool is shutting down.
async fn changed(
    wanted: &mut watch::Receiver<Option<Vec<String>>>,
    chosen: &mut mpsc::UnboundedReceiver<String>,
) -> bool {
    loop {
        tokio::select! {
            changed = wanted.changed() => return changed.is_ok(),
            Some(_) = chosen.recv() => {}
        }
    }
}

/// Keeps the wanted shortcuts registered, and has the desktop ask about keys when a workflow is
/// new or the user wants to choose them.
async fn work(
    mut wanted: watch::Receiver<Option<Vec<String>>>,
    mut chosen: mpsc::UnboundedReceiver<String>,
    events: Events,
    record: PathBuf,
) {
    let mut record = Record::read(record);
    let mut plan = Plan::new(record.written.clone());
    // Whether `wanted` has a value the plan hasn't taken in.
    let mut fresh = true;
    // Whether this run has asked for Tidepool to start at login, and whether it may start then,
    // since an earlier run could have asked too.
    let mut starts_at_login = false;
    let mut may_start_at_login = false;
    let mut retry = FIRST_RETRY;
    'work: loop {
        record.keep(&plan.known);
        if fresh {
            plan.update(wanted.borrow_and_update().clone());
            fresh = false;
        }
        if plan.names.is_none() {
            if may_start_at_login {
                start_at_login(false).await;
                starts_at_login = false;
                may_start_at_login = false;
            }
            let _ = events.send(Event::Status(Status::Off));
            if !changed(&mut wanted, &mut chosen).await {
                return;
            }
            fresh = true;
            continue;
        }
        may_start_at_login = true;

        let _ = events.send(Event::Status(Status::Asking));
        let names = plan.target();
        let registered = match plan.forget_first() {
            Some(rest) => match register(&rest).await {
                Ok(registered) => {
                    registered.close().await;
                    plan.forgotten(&rest);
                    register(&names).await
                }
                Err(problem) => Err(problem),
            },
            None => register(&names).await,
        };
        let problem = match registered {
            Ok(mut registered) => {
                let _ = events.send(Event::Status(Status::On(registered.keys.clone())));
                plan.accepted(&names);
                record.keep(&plan.known);
                retry = FIRST_RETRY;
                if !starts_at_login {
                    start_at_login(true).await;
                    starts_at_login = true;
                }
                loop {
                    tokio::select! {
                        changed = wanted.changed() => {
                            registered.close().await;
                            if changed.is_err() {
                                return;
                            }
                            fresh = true;
                            continue 'work;
                        }
                        Some(name) = chosen.recv() => {
                            if registered.configure(&name).await {
                                continue;
                            }
                            if plan.choose(&name, &registered.keys) {
                                registered.close().await;
                                continue 'work;
                            }
                        }
                        () = registered.listen(&events) => break,
                    }
                }
                Problem::Other("the desktop portal stopped".to_owned())
            }
            Err(problem) => problem,
        };

        let status = match problem {
            Problem::Declined if !plan.declined() => continue,
            Problem::Declined => {
                let _ = events.send(Event::Declined);
                None
            }
            Problem::Unsupported => Some(Status::Unsupported),
            Problem::NotInstalled => Some(Status::Failed(
                "Tidepool has to be installed with its launcher first".to_owned(),
            )),
            Problem::Other(reason) => {
                tracing::warn!(
                    reason,
                    ?retry,
                    "the hotkeys aren't registered; trying again"
                );
                let _ = events.send(Event::Status(Status::Retrying(reason)));
                tokio::select! {
                    () = tokio::time::sleep(retry) => {}
                    changed = changed(&mut wanted, &mut chosen) => {
                        if !changed {
                            return;
                        }
                        fresh = true;
                    }
                }
                retry = (retry * 2).min(LONGEST_RETRY);
                continue;
            }
        };
        if let Some(status) = status {
            let _ = events.send(Event::Status(status));
        }
        if !changed(&mut wanted, &mut chosen).await {
            return;
        }
        fresh = true;
    }
}

/// Shortcuts registered with the desktop, until this is dropped or the portal goes away.
struct Registered {
    portal: GlobalShortcuts,
    session: Session<GlobalShortcuts>,
    names: Vec<String>,
    keys: BTreeMap<String, String>,
    pressed: BoxStream<'static, Activated>,
    changed: BoxStream<'static, ShortcutsChanged>,
    /// Yields when the portal goes away or comes back.
    restarted: BoxStream<'static, ()>,
}

/// Registers a shortcut for each name, waiting for the user if the desktop asks them. Registering
/// none still tells the desktop to forget the ones it has.
async fn register(names: &[String]) -> Result<Registered, Problem> {
    let connection = connect().await?;
    if !offers(&connection, SHORTCUTS).await? {
        return Err(Problem::Unsupported);
    }
    let portal = GlobalShortcuts::with_connection(connection).await?;
    let session = portal.create_session(Default::default()).await?;
    let pressed = portal.receive_activated().await?.boxed();
    let changed = portal.receive_shortcuts_changed().await?.boxed();
    let mut restarted = portal.receive_owner_changed().await?.map(|_| ()).boxed();

    let shortcuts: Vec<NewShortcut> = names
        .iter()
        .map(|name| NewShortcut::new(name, name))
        .collect();
    let asked_at = Instant::now();
    let answer = {
        let parent = parent()
            .clone()
            .map(WindowIdentifier::from_xdg_foreign_exported);
        let asked =
            pin!(portal.bind_shortcuts(&session, &shortcuts, parent.as_ref(), Default::default()));
        tokio::select! {
            answer = asked => answer?,
            _ = restarted.next() => {
                return Err(Problem::Other("the desktop portal stopped".to_owned()));
            }
        }
    };
    let keys = match answer.response() {
        Ok(answer) => keys_of(answer.shortcuts()),
        Err(err) => {
            let _ = session.close().await;
            return Err(match asked_at.elapsed() < FASTEST_ANSWER {
                true => Problem::Other("the desktop refused them".to_owned()),
                false => err.into(),
            });
        }
    };
    CONFIGURABLE.store(portal.version() >= 2, Ordering::Relaxed);
    Ok(Registered {
        portal,
        session,
        names: names.to_vec(),
        keys,
        pressed,
        changed,
        restarted,
    })
}

impl Registered {
    /// Passes on key presses and changes to the keys until the portal goes away.
    async fn listen(&mut self, events: &Events) {
        let Ok(closed) = self.session.receive_closed().await else {
            return;
        };
        let mut closed = pin!(closed);
        loop {
            let event = tokio::select! {
                Some(pressed) = self.pressed.next() => {
                    Event::Pressed(pressed.shortcut_id().to_owned())
                }
                Some(changed) = self.changed.next() => {
                    self.keys = keys_of(changed.shortcuts());
                    Event::Status(Status::On(self.keys.clone()))
                }
                _ = closed.next() => return,
                _ = self.restarted.next() => return,
            };
            if events.send(event).is_err() {
                return;
            }
        }
    }

    /// Shows the desktop's own settings for these shortcuts, if it has them (version 2 of the
    /// portal; GNOME 50 doesn't) and `name` is registered. Returns whether it did.
    async fn configure(&mut self, name: &str) -> bool {
        if self.portal.version() < 2 || !self.names.iter().any(|known| known == name) {
            return false;
        }
        let parent = parent()
            .clone()
            .map(WindowIdentifier::from_xdg_foreign_exported);
        let shown = self
            .portal
            .configure_shortcuts(&self.session, parent.as_ref(), Default::default())
            .await;
        if let Err(err) = &shown {
            tracing::warn!(%err, "could not show the desktop's settings for the shortcuts");
        }
        shown.is_ok()
    }

    async fn close(self) {
        if let Err(err) = self.session.close().await {
            tracing::debug!(%err, "could not close the shortcuts session");
        }
    }
}

fn keys_of(shortcuts: &[Shortcut]) -> BTreeMap<String, String> {
    shortcuts
        .iter()
        .filter(|shortcut| !shortcut.trigger_description().is_empty())
        .map(|shortcut| {
            (
                shortcut.id().to_owned(),
                shortcut.trigger_description().to_owned(),
            )
        })
        .collect()
}

/// A connection to the portal on which it knows this is Tidepool, however Tidepool was started.
///
/// It's separate from the one captures use. The portal keeps permissions by app, so telling it
/// there would make the desktop ask again whether Tidepool may take screenshots.
async fn connect() -> Result<zbus::Connection, Problem> {
    let connection = zbus::Connection::session().await?;
    // Older portals can't be told. They work it out from how the app was started.
    if !offers(&connection, REGISTRY).await? {
        return Ok(connection);
    }
    let id = AppID::try_from(APP_ID).expect("the app ID is valid");
    match ashpd::register_host_app_with_connection(connection.clone(), id).await {
        Ok(()) => Ok(connection),
        Err(err) if err.to_string().contains("App info not found") => Err(Problem::NotInstalled),
        Err(err) => Err(err.into()),
    }
}

/// Has the desktop start Tidepool in the background at login, or stop doing so. Without it the
/// hotkeys only work once Tidepool has been opened, so a failure is only logged.
async fn start_at_login(on: bool) {
    let request = async {
        let portal = BackgroundProxy::with_connection(connect().await?).await?;
        let options = BackgroundRequestOptions::default()
            .set_reason("Run workflows with keyboard shortcuts")
            .set_auto_start(on)
            .set_command(login_command(std::env::current_exe().ok().as_deref()));
        portal.request_background(None, options).await?.response()?;
        Ok::<_, Problem>(())
    };
    let problem = match request.await {
        Ok(()) => return,
        Err(Problem::Declined) => "the desktop refused".to_owned(),
        Err(Problem::Unsupported) => "the desktop has no Background portal".to_owned(),
        Err(Problem::NotInstalled) => "Tidepool's launcher isn't installed".to_owned(),
        Err(Problem::Other(reason)) => reason,
    };
    tracing::warn!(
        on,
        problem,
        "could not change whether Tidepool starts at login"
    );
}

/// The command that starts Tidepool in the background. GNOME's portal doesn't quote it, so a path
/// that would need quoting is left for `PATH` to find.
fn login_command(executable: Option<&Path>) -> [String; 2] {
    let plain = |c: char| c.is_alphanumeric() || "/._-+".contains(c);
    let program = executable
        .and_then(Path::to_str)
        .filter(|path| path.chars().all(plain))
        .unwrap_or("tidepool");
    [program.to_owned(), "--gapplication-service".to_owned()]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tidepool_is_started_at_login_by_path_unless_that_needs_quoting() {
        let program = |path: &str| login_command(Some(Path::new(path)))[0].clone();
        assert_eq!(
            program("/home/me/.local/bin/tidepool"),
            "/home/me/.local/bin/tidepool"
        );
        assert_eq!(program("/opt/my apps/tidepool"), "tidepool");
        // What Linux calls an executable that was replaced by a newer one.
        assert_eq!(program("/usr/bin/tidepool (deleted)"), "tidepool");
        assert_eq!(login_command(None), ["tidepool", "--gapplication-service"]);
    }

    fn names(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| (*name).to_owned()).collect()
    }

    fn known(names: &[&str]) -> BTreeSet<String> {
        names.iter().map(|name| (*name).to_owned()).collect()
    }

    fn keys(names: &[&str]) -> BTreeMap<String, String> {
        names
            .iter()
            .map(|name| ((*name).to_owned(), "Press <Control>k".to_owned()))
            .collect()
    }

    #[test]
    fn the_first_time_hotkeys_are_on_asks_about_every_workflow() {
        let mut plan = Plan::new(known(&[]));
        plan.update(Some(names(&["a", "b"])));
        assert_eq!(plan.target(), names(&["a", "b"]));
        assert_eq!(plan.forget_first(), None);
        // Saying no to all of them turns hotkeys off.
        assert!(plan.declined());
        assert_eq!(plan.target(), names(&[]));
    }

    #[test]
    fn starting_registers_only_what_the_desktop_knows() {
        let mut plan = Plan::new(known(&["a", "gone"]));
        // "b" was put off, or added while Tidepool wasn't running.
        plan.update(Some(names(&["a", "b"])));
        assert_eq!(plan.target(), names(&["a"]));
        plan.accepted(&plan.target());
        assert_eq!(plan.known, known(&["a"]));
    }

    #[test]
    fn turning_hotkeys_on_again_asks_about_all_but_keeps_the_known_ones_if_cancelled() {
        let mut plan = Plan::new(known(&["a"]));
        plan.update(Some(names(&["a", "b"])));
        plan.accepted(&plan.target());
        plan.update(None);
        assert_eq!(plan.known, known(&["a"]));
        plan.update(Some(names(&["a", "b"])));
        assert_eq!(plan.target(), names(&["a", "b"]));
        assert!(!plan.declined());
        assert_eq!(plan.target(), names(&["a"]));
    }

    #[test]
    fn new_and_renamed_workflows_are_asked_about() {
        let mut plan = Plan::new(known(&["a", "b"]));
        plan.update(Some(names(&["a", "b"])));
        plan.accepted(&plan.target());
        plan.update(Some(names(&["a", "renamed", "new"])));
        assert_eq!(plan.target(), names(&["a", "renamed", "new"]));
        // Cancelling keeps the rest without turning hotkeys off.
        assert!(!plan.declined());
        assert_eq!(plan.target(), names(&["a"]));
        // They aren't asked about again until the user asks.
        plan.update(Some(names(&["a", "renamed", "new", "c"])));
        assert_eq!(plan.target(), names(&["a", "c"]));
    }

    #[test]
    fn choosing_keys_has_the_desktop_forget_the_shortcut_first() {
        let mut plan = Plan::new(known(&["a", "b", "c"]));
        plan.update(Some(names(&["a", "b", "c"])));
        plan.accepted(&plan.target());
        assert!(plan.choose("b", &keys(&["a"])));
        let rest = plan.forget_first().unwrap();
        assert_eq!(rest, names(&["a", "c"]));
        plan.forgotten(&rest);
        assert_eq!(plan.forget_first(), None);
        assert_eq!(plan.target(), names(&["a", "b", "c"]));
        plan.accepted(&plan.target());
        assert_eq!(plan.known, known(&["a", "b", "c"]));
    }

    #[test]
    fn cancelling_the_choice_of_keys_keeps_the_others_on() {
        let mut plan = Plan::new(known(&["a", "b"]));
        plan.update(Some(names(&["a", "b"])));
        plan.accepted(&plan.target());
        assert!(plan.choose("a", &keys(&[])));
        plan.forgotten(&plan.forget_first().unwrap());
        assert!(!plan.declined());
        assert_eq!(plan.target(), names(&["b"]));
        // Even when it was the only one.
        let mut plan = Plan::new(known(&["a"]));
        plan.update(Some(names(&["a"])));
        plan.accepted(&plan.target());
        assert!(plan.choose("a", &keys(&["a"])));
        assert_eq!(plan.forget_first(), Some(names(&[])));
        plan.forgotten(&[]);
        assert!(!plan.declined());
        assert_eq!(plan.target(), names(&[]));
    }

    #[test]
    fn keys_can_be_chosen_for_a_workflow_the_desktop_doesnt_know() {
        let mut plan = Plan::new(known(&["a"]));
        plan.update(Some(names(&["a", "b"])));
        plan.accepted(&plan.target());
        assert!(plan.choose("b", &keys(&["a"])));
        assert_eq!(plan.forget_first(), None);
        assert_eq!(plan.target(), names(&["a", "b"]));
        assert!(!plan.choose("missing", &keys(&["a"])));
    }

    #[test]
    fn changing_keys_leaves_out_a_workflow_without_any_instead() {
        let mut plan = Plan::new(known(&["a", "b", "c"]));
        plan.update(Some(names(&["a", "b", "c"])));
        plan.accepted(&plan.target());
        let now = keys(&["a", "b"]);
        assert!(!choosing_forgets("a", &names(&["a", "b", "c"]), &now));
        assert!(plan.choose("a", &now));
        let rest = plan.forget_first().unwrap();
        assert_eq!(rest, names(&["a", "b"]));
        plan.forgotten(&rest);
        assert_eq!(plan.target(), names(&["a", "b", "c"]));
        // Cancelling keeps "a" and its keys.
        assert!(!plan.declined());
        assert_eq!(plan.target(), names(&["a", "b"]));
    }

    #[test]
    fn changing_keys_prefers_a_workflow_the_desktop_doesnt_know() {
        let mut plan = Plan::new(known(&["a", "b"]));
        plan.update(Some(names(&["a", "b", "new"])));
        plan.accepted(&plan.target());
        assert!(plan.choose("a", &keys(&["a"])));
        assert_eq!(plan.forget_first(), None);
        assert_eq!(plan.target(), names(&["a", "b", "new"]));
        assert!(!plan.declined());
        assert_eq!(plan.target(), names(&["a", "b"]));
    }

    #[test]
    fn changing_keys_forgets_them_only_when_every_workflow_has_some() {
        let all = names(&["a", "b"]);
        let now = keys(&["a", "b"]);
        assert!(choosing_forgets("a", &all, &now));
        let mut plan = Plan::new(known(&["a", "b"]));
        plan.update(Some(all));
        plan.accepted(&plan.target());
        assert!(plan.choose("a", &now));
        assert_eq!(plan.forget_first(), Some(names(&["b"])));
        // Choosing keys for a workflow without any loses nothing.
        assert!(!choosing_forgets("c", &names(&["a", "b", "c"]), &now));
    }

    #[test]
    fn a_dialog_about_known_shortcuts_means_the_desktop_forgot_them() {
        let mut plan = Plan::new(known(&["a"]));
        plan.update(Some(names(&["a"])));
        assert!(plan.declined());
        assert!(plan.known.is_empty());
    }

    #[test]
    fn the_record_keeps_names_one_to_a_line() {
        let names = known(&["region upload", " spaced ", "ünïcode"]);
        assert_eq!(parse_record(&format_record(&names)), names);
        assert_eq!(parse_record(""), known(&[]));
        assert_eq!(parse_record("a\n\nb\n"), known(&["a", "b"]));
    }
}
