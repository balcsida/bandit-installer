//! The app window: what it shows and does, the same on every system.
//!
//! The window itself is native: Win32 controls on Windows (win32.rs), GTK 4 on Linux (gtk.rs)
//! and SwiftUI on macOS (swiftui.rs, which hands everything to macos/*.swift through
//! remote.rs). They only know how to show a list of [`Item`]s (text, buttons, fields), a log
//! and a dialog; this module decides what goes in them and what a click does.
//!
//! Two threads: the window's, where [`Front`] lives, and the one of the running task. A
//! task talks to the person through [`Hub`], which queues [`Event`]s for the window and
//! waits there for the answers to its questions.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use crate::app::{self, Session, VERSION};
use crate::core::{Answers, Choice, Error, Field, FieldKind, FormValue, Kind, Result, Ui, UiBase};
use crate::steps::{self, Ctx};
use crate::{devices, i18n};

#[cfg(all(unix, not(target_os = "macos")))]
mod gtk;
// the build script sets `swiftui` when it has compiled the Swift code of the macOS window
#[cfg(any(swiftui, test))]
mod remote;
#[cfg(swiftui)]
mod swiftui;
#[cfg(windows)]
mod win32;

// ---------------------------------------------------------------------------
// what a window shows
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
    Install,
    Tools,
    Task,
    Settings,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    Plain,
    Good,
    Bad,
}

/// One thing in a page or in a dialog, from top to bottom.
#[derive(Clone, Debug, PartialEq)]
pub enum Item {
    /// The title of a page.
    Title(String),
    Heading(String),
    /// A paragraph.
    Text(String),
    /// A paragraph in small, secondary type. With an id its text can be changed later.
    Note(u32, String),
    /// A line that says how things stand.
    Status(String, Tone),
    /// A name and what belongs to it, in two columns.
    Row(String, String, Tone),
    /// One of a group: consecutive radios with the same group exclude each other.
    Radio {
        id: u32,
        group: u32,
        label: String,
        checked: bool,
        enabled: bool,
    },
    Check {
        id: u32,
        label: String,
        checked: bool,
        enabled: bool,
    },
    Entry {
        id: u32,
        text: String,
        number: bool,
        enabled: bool,
    },
    Button {
        id: u32,
        label: String,
        enabled: bool,
    },
    /// A choice with a title and a line under it; a click picks it.
    Link {
        id: u32,
        title: String,
        note: String,
        enabled: bool,
    },
    /// Room between two parts.
    Space,
}

/// The side bar.
#[derive(Clone, Debug, PartialEq)]
pub struct Nav {
    /// Name of the phone chosen ("Lumia 1520").
    pub brand: String,
    pub sub: String,
    /// What the phone is doing, in up to three lines; a click runs the diagnostics.
    pub phone: String,
    pub phone_problem: bool,
    /// (page, label, shown)
    pub tabs: Vec<(Page, String, bool)>,
    pub selected: Page,
    pub footer: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineKind {
    Step,
    Info,
    Ok,
    Warn,
    Error,
    /// Command output: only shown with "Details" on.
    Detail,
    BlockTitle,
    Block,
}

#[derive(Clone, Debug, PartialEq)]
pub struct LogLine {
    pub kind: LineKind,
    pub text: String,
}

impl LogLine {
    /// The line as text, with the mark of its kind.
    pub fn shown(&self) -> String {
        let mark = match self.kind {
            LineKind::Ok => "✓  ",
            LineKind::Warn => "!   ",
            LineKind::Error => "×  ",
            LineKind::Info | LineKind::Detail | LineKind::Block => "     ",
            LineKind::Step | LineKind::BlockTitle => "",
        };
        // a tool that redraws its progress line ends each state with a carriage return
        let text = self.text.replace("\r\n", "\n").replace('\r', "\n");
        format!("{mark}{}", text.trim_end_matches('\n').replace('\n', "\n     "))
    }
}

/// The progress bar of the activity page.
#[derive(Clone, Debug, PartialEq)]
pub enum Bar {
    Hidden,
    /// Working, with no end in sight.
    Busy(String),
    /// (label, 0 to 1, "42%")
    Part(String, f64, String),
}

/// The head of the activity page.
#[derive(Clone, Debug, PartialEq)]
pub struct TaskHead {
    pub title: String,
    pub running: bool,
    pub details: bool,
    pub details_label: String,
    pub stop_label: String,
    pub back_label: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct DialogButton {
    pub id: u32,
    pub label: String,
    pub enabled: bool,
    /// Enter presses it.
    pub default: bool,
}

/// A question, over the window.
#[derive(Clone, Debug, PartialEq)]
pub struct Dialog {
    pub title: String,
    pub items: Vec<Item>,
    pub buttons: Vec<DialogButton>,
    /// The entry that gets the keyboard, if any.
    pub focus: Option<u32>,
}

/// What the native window does for [`Front`]. Called on the window's thread only.
pub trait View {
    fn set_title(&self, title: &str);
    fn set_nav(&self, nav: &Nav);
    fn show_page(&self, page: Page);
    /// The content of the install, tools or settings page.
    fn set_items(&self, page: Page, items: &[Item]);
    fn set_task(&self, head: &TaskHead);
    /// Replaces the log.
    fn log_reset(&self, lines: &[LogLine]);
    fn log_append(&self, lines: &[LogLine]);
    fn set_progress(&self, bar: &Bar);
    fn set_status(&self, text: &str);
    fn open_dialog(&self, dialog: &Dialog);
    fn close_dialog(&self);
    /// What is typed in an entry of the dialog.
    fn dialog_text(&self, id: u32) -> String;
    /// Whether a check box or radio of the dialog is on.
    fn dialog_checked(&self, id: u32) -> bool;
    fn dialog_enable_button(&self, id: u32, enabled: bool);
    fn dialog_set_note(&self, id: u32, text: &str);
    /// Ends the window and its loop.
    fn quit(&self);
}

/// What happens in the window.
#[derive(Clone, Debug, PartialEq)]
pub enum UiEvent {
    /// The window is there.
    Start,
    /// Once a second.
    Tick,
    /// The task has something to show.
    Wake,
    Nav(Page),
    PhoneCard,
    /// A button, radio or link of a page.
    Click(u32),
    Stop,
    Details(bool),
    Back,
    DialogButton(u32),
    /// A link of the dialog.
    DialogClick(u32),
    /// An entry of the dialog changed.
    DialogChanged(u32),
    /// Escape, or the dialog's close button.
    DialogClose,
    /// The window's close button.
    Close,
}

// ---------------------------------------------------------------------------
// the task's side
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
pub enum Prompt {
    Confirm { title: String, body: String, yes: String, no: Option<String>, word: Option<String> },
    Choose { title: String, body: String, options: Vec<Choice> },
    Form { title: String, body: String, fields: Vec<Field>, submit: String },
}

#[derive(Clone, Debug, PartialEq)]
pub enum Reply {
    Bool(bool),
    Index(Option<usize>),
    Form(Option<Answers>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TaskState {
    Running,
    Done,
    Cancelled,
    Failed,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    Log(Kind, String),
    Block(String, Vec<String>),
    Progress(String, u64, Option<u64>),
    Status(String),
    Prompt(u64, Prompt),
    PromptClosed(u64),
    Task(String, TaskState),
    /// The requirements were checked again.
    Facts,
}

type Waker = Arc<dyn Fn() + Send + Sync>;

/// The front end of a task run from the window: events go to a queue, questions wait for
/// the window's answer.
pub struct Hub {
    base: UiBase,
    events: Mutex<VecDeque<Event>>,
    waker: Mutex<Option<Waker>>,
    /// The window was told that there are events and has not taken them yet.
    woken: AtomicBool,
    prompts: AtomicU64,
    reply: Mutex<Option<(u64, Reply)>>,
    replied: Condvar,
    last_progress: Mutex<Option<Instant>>,
}

impl Hub {
    pub fn new(logfile: Option<std::path::PathBuf>) -> Hub {
        Hub {
            base: UiBase::new(logfile),
            events: Mutex::default(),
            waker: Mutex::default(),
            woken: AtomicBool::new(false),
            prompts: AtomicU64::new(0),
            reply: Mutex::default(),
            replied: Condvar::new(),
            last_progress: Mutex::default(),
        }
    }

    /// How the window is told that there are events: callable from any thread.
    pub fn set_waker(&self, waker: Waker) {
        *self.waker.lock().unwrap() = Some(waker);
    }

    pub fn push(&self, event: Event) {
        self.events.lock().unwrap().push_back(event);
        // one call for many events: a task that writes a lot must not flood the window
        if !self.woken.swap(true, Ordering::SeqCst) {
            let waker = self.waker.lock().unwrap().clone();
            match waker {
                Some(wake) => wake(),
                None => self.woken.store(false, Ordering::SeqCst),
            }
        }
    }

    pub fn take_events(&self) -> Vec<Event> {
        self.woken.store(false, Ordering::SeqCst);
        self.events.lock().unwrap().drain(..).collect()
    }

    pub fn answer(&self, id: u64, reply: Reply) {
        *self.reply.lock().unwrap() = Some((id, reply));
        self.replied.notify_all();
    }

    pub fn request_cancel(&self) {
        self.base.cancel.store(true, Ordering::SeqCst);
        self.replied.notify_all();
    }

    fn ask(&self, prompt: Prompt) -> Result<Reply> {
        let id = self.prompts.fetch_add(1, Ordering::SeqCst) + 1;
        self.push(Event::Prompt(id, prompt));
        let mut slot = self.reply.lock().unwrap();
        loop {
            if let Some((_, reply)) = slot.take_if(|(answered, _)| *answered == id) {
                return Ok(reply);
            }
            if self.cancelled() {
                drop(slot);
                self.push(Event::PromptClosed(id));
                return Err(Error::Cancelled);
            }
            slot = self.replied.wait_timeout(slot, Duration::from_millis(200)).unwrap().0;
        }
    }
}

impl Ui for Hub {
    fn base(&self) -> &UiBase {
        &self.base
    }

    fn cancelled(&self) -> bool {
        self.base.cancel.load(Ordering::SeqCst) || app::interrupted()
    }

    fn emit(&self, kind: Kind, text: &str) {
        self.push(Event::Log(kind, text.to_string()));
    }

    fn emit_block(&self, title: &str, lines: &[String]) {
        self.push(Event::Block(title.to_string(), lines.to_vec()));
    }

    fn progress(&self, label: &str, done: u64, total: Option<u64>) {
        let mut last = self.last_progress.lock().unwrap();
        if total != Some(done) && last.is_some_and(|l| l.elapsed() < Duration::from_millis(250)) {
            return;
        }
        *last = Some(Instant::now());
        drop(last);
        self.push(Event::Progress(label.to_string(), done, total));
    }

    fn status(&self, text: &str) {
        self.push(Event::Status(text.to_string()));
    }

    fn confirm(&self, title: &str, body: &str, yes: &str, no: Option<&str>, word: Option<&str>, _danger: bool) -> Result<bool> {
        let prompt = Prompt::Confirm {
            title: title.into(),
            body: body.into(),
            yes: yes.into(),
            no: no.map(str::to_string),
            word: word.map(str::to_string),
        };
        Ok(self.ask(prompt)? == Reply::Bool(true))
    }

    fn choose(&self, title: &str, body: &str, options: &[Choice]) -> Result<Option<usize>> {
        match self.ask(Prompt::Choose { title: title.into(), body: body.into(), options: options.to_vec() })? {
            Reply::Index(picked) => Ok(picked.filter(|i| options.get(*i).is_some_and(|o| !o.disabled))),
            _ => Ok(None),
        }
    }

    fn form(&self, title: &str, body: &str, fields: &[Field], submit: &str) -> Result<Option<Answers>> {
        match self.ask(Prompt::Form { title: title.into(), body: body.into(), fields: fields.to_vec(), submit: submit.into() })? {
            Reply::Form(answers) => Ok(answers),
            _ => Ok(None),
        }
    }
}

/// A front end that shows nothing and answers no: for checks made behind the window.
struct Silent(UiBase);

impl Ui for Silent {
    fn base(&self) -> &UiBase {
        &self.0
    }
    fn emit(&self, _kind: Kind, _text: &str) {}
    fn emit_block(&self, _title: &str, _lines: &[String]) {}
    fn progress(&self, _label: &str, _done: u64, _total: Option<u64>) {}
    fn status(&self, _text: &str) {}
    fn confirm(&self, _title: &str, _body: &str, _yes: &str, _no: Option<&str>, _word: Option<&str>, _danger: bool) -> Result<bool> {
        Ok(false)
    }
    fn choose(&self, _title: &str, _body: &str, _options: &[Choice]) -> Result<Option<usize>> {
        Ok(None)
    }
    fn form(&self, _title: &str, _body: &str, _fields: &[Field], _submit: &str) -> Result<Option<Answers>> {
        Ok(None)
    }
}

// ---------------------------------------------------------------------------
// texts
// ---------------------------------------------------------------------------

const STEPS: [&str; 6] = ["backup", "firmware", "chain", "lk1st", "phase2", "rom"];
const TOOL_GROUPS: [&[&str]; 3] =
    [&["backup", "firmware", "chain", "verify", "phase2"], &["boot", "ramoops", "flash"], &["restore", "diag", "tools"]];

/// Title and the line under it of a task, as the pages name them.
pub fn task_text(name: &str) -> (&'static str, &'static str) {
    match name {
        "full" | "wizard" => (L!("Installazione completa", "Full install"), ""),
        "clean" => (L!("Installazione pulita", "Clean install"), ""),
        "update" => (L!("Aggiornamento", "Update"), ""),
        "backup" => ("Backup", L!("GPT, partizioni piccole e immagine completa", "GPT, small partitions and full image")),
        "firmware" => (
            "Firmware",
            L!("ADSP, Wi-Fi, modem, Venus, ACPI e registro da Windows", "ADSP, Wi-Fi, modem, Venus, ACPI and registry from Windows"),
        ),
        "chain" => {
            (L!("Catena di avvio", "Boot chain"), L!("BootShim + lk1st su EFIESP, voce nel BCD", "BootShim + lk1st on EFIESP, BCD entry"))
        }
        "verify" => (L!("Verifica lk1st", "Check lk1st"), L!("riavvio, fastboot e log di lk1st", "restart, fastboot and lk1st log")),
        "phase2" => (
            L!("Partizioni Android", "Android partitions"),
            L!(
                "solo la fase 2: cancella Windows, crea e prepara le partizioni Android",
                "phase 2 alone: erases Windows, creates and provisions the Android partitions"
            ),
        ),
        "boot" => (
            L!("Avvio in RAM", "Boot in RAM"),
            L!("fastboot boot di K1 o di un boot.img della build", "fastboot boot of K1 or of a boot.img from a build"),
        ),
        "ramoops" => (
            L!("Log del boot precedente", "Previous boot log"),
            L!("ram console e log di lk1st dopo un blocco", "ram console and lk1st log after a hang"),
        ),
        "flash" => (
            L!("Scrivi partizione", "Write partition"),
            L!("fastboot flash di boot, recovery, system…", "fastboot flash of boot, recovery, system…"),
        ),
        "restore" => (
            L!("Ripristino EFIESP", "Restore EFIESP"),
            L!("torna allo stato prima dell'installazione", "back to how it was before the install"),
        ),
        "diag" => (L!("Diagnostica", "Diagnostics"), L!("USB, fastboot, partizioni, requisiti", "USB, fastboot, partitions, requirements")),
        "tools" => ("Platform Tools", L!("fastboot e adb", "fastboot and adb")),
        _ => ("", ""),
    }
}

/// Title and what it covers of a step of the full install.
fn step_text(step: &str) -> (&'static str, &'static str) {
    match step {
        "backup" => ("Backup", L!("GPT, partizioni piccole, immagine completa facoltativa", "GPT, small partitions, optional full image")),
        "firmware" => (
            L!("Firmware da Windows", "Firmware from Windows"),
            L!("ADSP, Wi-Fi, modem, Venus, ACPI, registro", "ADSP, Wi-Fi, modem, Venus, ACPI, registry"),
        ),
        "chain" => {
            (L!("Catena di avvio", "Boot chain"), L!("BootShim + lk1st su EFIESP, voce nel BCD", "BootShim + lk1st on EFIESP, BCD entry"))
        }
        "lk1st" => (L!("Verifica lk1st", "lk1st check"), L!("riavvio, fastboot, log di lk1st", "restart, fastboot, lk1st log")),
        "phase2" => (
            L!("Partizioni Android", "Android partitions"),
            L!(
                "backup del provisioning, Windows cancellato, nuova tabella, modem e indirizzi MAC",
                "provisioning backup, Windows erased, new table, modem and MAC addresses"
            ),
        ),
        _ => (
            "ROM",
            L!(
                "TWRP in RAM, formattazione dei dati, adb sideload, controllo del log, app Google (facoltative)",
                "TWRP in RAM, format data, adb sideload, log check, Google apps (optional)"
            ),
        ),
    }
}

/// (before, what happens, data) of an install mode.
fn mode_text(mode: &str) -> [&'static str; 3] {
    match mode {
        "full" => [
            L!(
                "Windows 10 Mobile o 8.1, già sbloccato e in mass storage (preparazione)",
                "Windows 10 Mobile or 8.1, already unlocked and in mass storage mode (preparation)"
            ),
            L!(
                "Backup, firmware da Windows, BootShim + lk1st su EFIESP, verifica di lk1st, partizioni Android (Windows cancellato), \
                 TWRP in RAM, formattazione dei dati, ROM, app Google (facoltative)",
                "Backup, firmware from Windows, BootShim + lk1st on EFIESP, lk1st check, Android partitions (Windows erased), \
                 TWRP in RAM, format data, ROM, Google apps (optional)"
            ),
            L!(
                "Windows e tutti i suoi dati cancellati (prima un backup sul PC)",
                "Windows and all its data erased (after a backup on the PC)"
            ),
        ],
        "clean" => [
            L!("lk1st e partizioni Android già presenti", "lk1st and the Android partitions already in place"),
            L!(
                "TWRP in RAM, formattazione dei dati, ROM, app Google (facoltative)",
                "TWRP in RAM, format data, ROM, Google apps (optional)"
            ),
            L!("Tutti i dati Android cancellati, memoria interna compresa", "All Android data erased, internal storage included"),
        ],
        _ => [
            L!("Questa ROM già installata", "This ROM already installed"),
            L!("TWRP in RAM, ROM; le app Google già sul telefono restano", "TWRP in RAM, ROM; the Google apps already on the phone stay"),
            L!("Conservati", "Kept"),
        ],
    }
}

/// "2026-11-02T10:00:00" as "2026-11-02 10:00".
fn short_date(time: &str) -> String {
    time.replace('T', " ").chars().take(16).collect()
}

const CREDITS: &str = "BootShim: imbushuo (boot-shim) · lk2nd/lk1st: msm8916-mainline, port KorelisLabs · WPinternals: René Lergner · TWRP: TeamWin · \
                       Android4Lumia950: djokcho, EpicLPer, j0sh1x, sonic011gamer · Markynose (lumia930-linux) · Mainline4Lumia · LineageOS · MindTheGapps";

// ---------------------------------------------------------------------------
// the window's side
// ---------------------------------------------------------------------------

/// What a click on a page does.
#[derive(Clone, Debug, PartialEq)]
enum Action {
    Device(&'static str),
    Run(&'static str),
    Lang(&'static str),
    Quit,
}

/// What is slow to find out, checked behind the window.
#[derive(Clone, Default)]
struct Facts {
    requirements: Vec<(String, bool, String)>,
    kit: Vec<(String, bool)>,
    /// What they were checked for: (phone, language).
    key: Option<(&'static str, bool)>,
    checking: bool,
}

const YES: u32 = 1;
const NO: u32 = 2;
const WORD: u32 = 10;
const HINT: u32 = 11;
const FIELD: u32 = 100;
const OPTION: u32 = 1000;

/// The model of the window: pages, the running task, the open question.
pub struct Front {
    session: Arc<Session>,
    hub: Arc<Hub>,
    page: Page,
    /// The task of the activity page, and whether it still runs.
    task: Option<String>,
    running: bool,
    log: Vec<LogLine>,
    details: bool,
    bar: Bar,
    /// Hide the full progress bar at the next tick.
    bar_done: bool,
    prompt: Option<(u64, Prompt)>,
    actions: Vec<Action>,
    shown: Option<(Page, Vec<Item>)>,
    nav: Option<Nav>,
    facts: Arc<Mutex<Facts>>,
    admin: bool,
    /// When the window was asked to close while a task was running.
    closing: Option<Instant>,
    start_with: Option<String>,
}

impl Front {
    pub fn new(session: Arc<Session>, start_with: Option<String>) -> Front {
        let hub = Arc::new(Hub::new(Some(session.logfile.clone())));
        let admin = session.system.is_admin();
        Front {
            session,
            hub,
            page: Page::Install,
            task: None,
            running: false,
            log: Vec::new(),
            details: false,
            bar: Bar::Hidden,
            bar_done: false,
            prompt: None,
            actions: Vec::new(),
            shown: None,
            nav: None,
            facts: Arc::default(),
            admin,
            closing: None,
            start_with,
        }
    }

    pub fn hub(&self) -> Arc<Hub> {
        self.hub.clone()
    }

    fn device(&self) -> &'static devices::Device {
        devices::must(steps::current_device(&self.session.state, &self.session.opts))
    }

    pub fn handle(&mut self, view: &dyn View, event: UiEvent) {
        match event {
            UiEvent::Start => {
                self.session.poller.start();
                view.show_page(self.page);
                self.refresh(view, true);
                if let Some(mode) = self.start_with.take() {
                    self.start_task(view, &mode);
                }
            }
            UiEvent::Tick => {
                if app::interrupted() && self.closing.is_none() {
                    return self.handle(view, UiEvent::Close);
                }
                if self.closing.is_some_and(|since| !self.running || since.elapsed() > Duration::from_secs(30)) {
                    return view.quit();
                }
                if self.bar_done {
                    self.bar_done = false;
                    self.set_bar(view, if self.running { Bar::Busy(String::new()) } else { Bar::Hidden });
                }
                self.refresh(view, false);
            }
            UiEvent::Wake => {
                for event in self.hub.take_events() {
                    self.on_task_event(view, event);
                }
            }
            UiEvent::Nav(page) => {
                if page != Page::Task || self.task.is_some() {
                    self.page = page;
                    view.show_page(page);
                    self.refresh(view, true);
                }
            }
            UiEvent::PhoneCard => self.start_task(view, "diag"),
            UiEvent::Click(id) => {
                if let Some(action) = (id as usize).checked_sub(1).and_then(|i| self.actions.get(i)).cloned() {
                    self.act(view, action);
                }
            }
            UiEvent::Stop => {
                if self.running {
                    self.hub.request_cancel();
                    view.set_status(L!("Interruzione in corso…", "Stopping…"));
                }
            }
            UiEvent::Details(on) => {
                self.details = on;
                view.log_reset(&self.visible_log());
                self.show_head(view);
            }
            UiEvent::Back => {
                let install = self.task.as_deref().is_some_and(|t| ["full", "clean", "update", "wizard"].contains(&t));
                self.handle(view, UiEvent::Nav(if install { Page::Install } else { Page::Tools }));
            }
            UiEvent::DialogButton(_) | UiEvent::DialogClick(_) | UiEvent::DialogChanged(_) | UiEvent::DialogClose => {
                self.on_dialog(view, event)
            }
            UiEvent::Close => {
                if !self.running {
                    return view.quit();
                }
                // the task is asked to stop, so that it can tidy up; the window closes when it has
                self.closing.get_or_insert_with(Instant::now);
                self.hub.request_cancel();
                view.set_status(L!("Interruzione in corso, poi l'installer si chiude…", "Stopping, then the installer closes…"));
            }
        }
    }

    fn act(&mut self, view: &dyn View, action: Action) {
        match action {
            Action::Run(name) => self.start_task(view, name),
            Action::Device(codename) => {
                if !self.running && codename != self.device().codename {
                    self.session.state.set_setting("device", codename);
                    self.refresh(view, true);
                }
            }
            Action::Lang(lang) => {
                i18n::set_lang(lang);
                self.session.state.set_setting("lang", lang);
                if self.task.is_some() {
                    self.show_head(view);
                }
                self.refresh(view, true);
            }
            Action::Quit => self.handle(view, UiEvent::Close),
        }
    }

    // ---------------------------------------------------------------- pages

    /// Shows what changed: the side bar and the page in view. `force` draws them again anyway.
    fn refresh(&mut self, view: &dyn View, force: bool) {
        self.check_facts();
        let nav = self.nav();
        if force || self.nav.as_ref() != Some(&nav) {
            view.set_title(&format!("{} Android Installer", nav.brand));
            view.set_nav(&nav);
            self.nav = Some(nav);
        }
        if self.page == Page::Task {
            return;
        }
        let mut actions = Vec::new();
        let items = match self.page {
            Page::Install => self.install_page(&mut actions),
            Page::Tools => self.tools_page(&mut actions),
            _ => self.settings_page(&mut actions),
        };
        let shown = Some((self.page, items));
        if force || self.shown != shown {
            self.actions = actions;
            self.shown = shown;
            if let Some((page, items)) = &self.shown {
                view.set_items(*page, items);
            }
        }
    }

    /// Checks the requirements again, behind the window, when they may have changed.
    fn check_facts(&mut self) {
        let key = (self.device().codename, i18n::is_it());
        let mut facts = self.facts.lock().unwrap();
        if self.running || facts.checking || facts.key == Some(key) {
            return;
        }
        facts.checking = true;
        drop(facts);
        let (session, hub, facts) = (self.session.clone(), self.hub.clone(), self.facts.clone());
        std::thread::spawn(move || {
            let quiet: Arc<dyn Ui> = Arc::new(Silent(UiBase::new(None)));
            let found = Ctx::new(
                &session.root,
                &session.work,
                session.system.clone(),
                session.phone.clone(),
                session.state.clone(),
                &session.kit,
                quiet,
                session.opts.clone(),
            )
            .map(|ctx| (steps::requirements(&ctx), ctx.kit.status_lines()))
            .unwrap_or_default();
            let mut facts = facts.lock().unwrap();
            (facts.requirements, facts.kit) = found;
            facts.key = Some(key);
            facts.checking = false;
            drop(facts);
            hub.push(Event::Facts);
        });
    }

    fn nav(&self) -> Nav {
        let snap = self.session.poller.snap();
        let mut detail = if !snap.problem.is_empty() { snap.problem.clone() } else { snap.detail.clone() };
        if detail.is_empty() && !self.admin {
            detail = L!("senza permessi di amministratore", "without administrator rights").to_string();
        }
        let mut phone = format!("{}\n{}", L!("Telefono", "Phone"), crate::phone::mode_text(snap.mode));
        if !detail.is_empty() {
            phone.push_str(&format!("\n{detail}"));
        }
        let activity = if self.running { format!("{} …", L!("Attività", "Activity")) } else { L!("Attività", "Activity").to_string() };
        Nav {
            brand: self.device().name.to_string(),
            sub: L!("Installer Android", "Android installer").to_string(),
            phone,
            phone_problem: !snap.problem.is_empty(),
            tabs: vec![
                (Page::Install, L!("Installa", "Install").to_string(), true),
                (Page::Tools, L!("Strumenti avanzati", "Advanced tools").to_string(), true),
                (Page::Task, activity, self.task.is_some()),
                (Page::Settings, L!("Impostazioni", "Settings").to_string(), true),
            ],
            selected: self.page,
            footer: format!("lumia-installer {VERSION} · {}", self.session.system.name()),
        }
    }

    fn action(actions: &mut Vec<Action>, action: Action) -> u32 {
        actions.push(action);
        actions.len() as u32
    }

    fn done(&self) -> Vec<(String, String)> {
        self.session.state.steps()
    }

    fn install_page(&self, actions: &mut Vec<Action>) -> Vec<Item> {
        let dev = self.device();
        let done = self.done();
        let when = |step: &str| done.iter().find(|(name, _)| name == step).map(|(_, time)| short_date(time));
        let mut items = vec![
            Item::Title(L!("Installa Android", "Install Android").into()),
            Item::Text(
                L!(
                    "Scegli una modalità. L'installer esegue i passi in ordine, verifica ogni scrittura e riprende da dove si era fermato.",
                    "Pick a mode. The installer goes through its steps in order, checks every write and resumes where it stopped."
                )
                .into(),
            ),
            Item::Heading(L!("Telefono", "Phone").into()),
        ];
        for d in devices::DEVICES.iter() {
            let id = Self::action(actions, Action::Device(d.codename));
            let label = format!("{} ({}, {})", d.name, d.codename, d.models.join(", "));
            items.push(Item::Radio { id, group: 1, label, checked: d.codename == dev.codename, enabled: !self.running });
            if !d.note().is_empty() {
                items.push(Item::Note(0, d.note().to_string()));
            }
        }
        items.push(Item::Note(
            0,
            L!(
                "L'installer controlla il modello sul telefono (DPP) prima di scrivere qualsiasi cosa.",
                "The installer checks the model on the phone (DPP) before writing anything."
            )
            .into(),
        ));

        items.push(Item::Heading(
            L!(
                "Prima di iniziare: preparazione (solo Windows, fuori dall'installer)",
                "Before you start: preparation (Windows only, outside the installer)"
            )
            .into(),
        ));
        items.push(Item::Note(
            0,
            L!(
                "Sblocca il bootloader con WPinternals su un PC Windows, poi scegli «Switch to Mass Storage Mode». L'installer parte da lì, \
                 su Windows, Linux o macOS: non usa mai WPinternals e si ferma subito se il telefono non è sbloccato. Pulita e Aggiornamento non \
                 ne hanno bisogno.",
                "Unlock the bootloader with WPinternals on a Windows PC, then choose \"Switch to Mass Storage Mode\". The installer starts \
                 from there, on Windows, Linux or macOS: it never runs WPinternals and stops at once if the phone is not unlocked. Clean and \
                 Update do not need it."
            )
            .into(),
        ));
        let mass = self.session.poller.snap().mode == "mass";
        items.push(if mass {
            Item::Status(format!("✓ {}", L!("Telefono sbloccato e in mass storage", "Phone unlocked and in mass storage")), Tone::Good)
        } else {
            Item::Status(L!("In attesa di un telefono preparato", "Waiting for a prepared phone").into(), Tone::Plain)
        });

        let done_count = STEPS.iter().filter(|s| when(s).is_some()).count();
        for mode in ["full", "clean", "update"] {
            let ready = steps::mode_ready(mode, dev);
            let untested = steps::mode_untested(mode, dev);
            let state = match (ready, untested) {
                (_, true) => L!("Di prova", "For testing"),
                (true, _) => L!("Disponibile", "Available"),
                _ => L!("Non disponibile", "Not available"),
            };
            let [before, does, data] = mode_text(mode);
            items.push(Item::Space);
            items.push(Item::Heading(format!("{} — {state}", task_text(mode).0)));
            items.push(Item::Row(L!("Telefono prima", "Phone before").into(), before.into(), Tone::Plain));
            items.push(Item::Row(L!("Cosa fa", "What happens").into(), does.into(), Tone::Plain));
            items.push(Item::Row(L!("I tuoi dati", "Your data").into(), data.into(), Tone::Plain));
            if untested {
                items.push(Item::Status(steps::untested_text().into(), Tone::Bad));
            }
            if ready {
                let label = match (mode, done_count) {
                    ("full", n) if n == STEPS.len() => L!("Ripeti", "Run again"),
                    ("full", n) if n > 0 => L!("Continua", "Continue"),
                    _ => L!("Inizia", "Start"),
                };
                let id = Self::action(actions, Action::Run(mode));
                items.push(Item::Button { id, label: format!("{label}: {}", task_text(mode).0), enabled: !self.running });
            } else {
                items.push(Item::Status(
                    L!("Non ancora disponibile per questo telefono.", "Not available yet for this phone.").into(),
                    Tone::Bad,
                ));
            }
        }

        items.push(Item::Space);
        items.push(Item::Heading(L!("Avanzamento dell'installazione completa", "Full install progress").into()));
        let next = STEPS.iter().find(|s| when(s).is_none()).copied();
        for (i, step) in STEPS.iter().enumerate() {
            let (title, covers) = step_text(step);
            items.push(match when(step) {
                Some(time) => Item::Row(format!("✓  {title}"), format!("{} {time}", L!("fatto", "done")), Tone::Good),
                None if next == Some(*step) => {
                    Item::Row(format!("{}.  {title}", i + 1), format!("{} · {covers}", L!("prossimo", "next")), Tone::Plain)
                }
                None => Item::Row(format!("{}.  {title}", i + 1), covers.into(), Tone::Plain),
            });
        }

        let facts = self.facts.lock().unwrap().clone();
        items.push(Item::Space);
        items.push(Item::Heading(L!("Requisiti", "Requirements").into()));
        if facts.key.is_none() {
            items.push(Item::Note(0, L!("Controllo in corso…", "Checking…").into()));
        }
        for (name, ok, hint) in &facts.requirements {
            let value = if hint.is_empty() { "OK".to_string() } else { hint.clone() };
            items.push(Item::Row(name.clone(), value, if *ok { Tone::Good } else { Tone::Bad }));
        }
        items.push(Item::Heading(L!("File del kit", "Kit files").into()));
        for (name, ok) in &facts.kit {
            let value = if *ok { "SHA-256 OK" } else { L!("SHA-256 diverso o file mancante", "SHA-256 differs or file missing") };
            items.push(Item::Row(name.clone(), value.into(), if *ok { Tone::Good } else { Tone::Bad }));
        }
        items
    }

    fn tools_page(&self, actions: &mut Vec<Action>) -> Vec<Item> {
        let done = self.done();
        let mut items = vec![
            Item::Title(L!("Strumenti avanzati", "Advanced tools").into()),
            Item::Text(
                L!(
                    "I singoli passi, per sviluppo e ripristino. L'installazione completa esegue in ordine i passi dell'installazione, poi installa la ROM.",
                    "The single steps, for development and recovery. The full install runs the install steps in order, then installs the ROM."
                )
                .into(),
            ),
        ];
        let groups =
            [L!("Passi dell'installazione", "Install steps"), L!("Prove con lk1st", "Tests with lk1st"), L!("Manutenzione", "Maintenance")];
        for (group, tools) in groups.into_iter().zip(TOOL_GROUPS) {
            items.push(Item::Heading(group.into()));
            for &tool in tools {
                let (title, sub) = task_text(tool);
                let step = if tool == "verify" { "lk1st" } else { tool };
                let mut note = sub.to_string();
                if self.running && self.task.as_deref() == Some(tool) {
                    note.push_str(L!(" — in corso…", " — running…"));
                } else if let Some((_, time)) = done.iter().find(|(name, _)| name == step) {
                    note.push_str(&format!(" — {} {}", L!("fatto", "done"), short_date(time)));
                }
                let id = Self::action(actions, Action::Run(tool));
                items.push(Item::Link { id, title: title.into(), note, enabled: !self.running });
            }
        }
        items
    }

    fn settings_page(&self, actions: &mut Vec<Action>) -> Vec<Item> {
        let mut items = vec![Item::Title(L!("Impostazioni", "Settings").into()), Item::Heading(L!("Lingua", "Language").into())];
        for (code, name) in [("en", "English"), ("it", "Italiano")] {
            let id = Self::action(actions, Action::Lang(code));
            items.push(Item::Radio { id, group: 1, label: name.into(), checked: i18n::is_it() == (code == "it"), enabled: true });
        }
        items.push(Item::Heading(L!("Cartella dati", "Data folder").into()));
        items.push(Item::Text(crate::util::show(&self.session.work)));
        items.push(Item::Note(
            0,
            L!(
                "Backup, firmware, log e avanzamento. Contengono dati personali: non pubblicarli.",
                "Backups, firmware, logs and progress. They contain personal data: do not publish them."
            )
            .into(),
        ));
        items.push(Item::Heading(L!("Informazioni", "About").into()));
        items.push(Item::Text(format!("lumia-installer {VERSION} · {}", self.session.system.name())));
        items.push(Item::Note(0, CREDITS.into()));
        items.push(Item::Space);
        let id = Self::action(actions, Action::Quit);
        items.push(Item::Button { id, label: L!("Esci", "Quit").into(), enabled: true });
        items.push(Item::Note(0, L!("Chiude l'installer.", "Closes the installer.").into()));
        items
    }

    // ---------------------------------------------------------------- the task

    fn head(&self) -> TaskHead {
        TaskHead {
            title: self.task.as_deref().map(|t| task_text(t).0).unwrap_or("").to_string(),
            running: self.running,
            details: self.details,
            details_label: L!("Dettagli", "Details").into(),
            stop_label: L!("Interrompi", "Stop").into(),
            back_label: L!("Indietro", "Back").into(),
        }
    }

    fn show_head(&self, view: &dyn View) {
        view.set_task(&self.head());
    }

    fn set_bar(&mut self, view: &dyn View, bar: Bar) {
        if self.bar != bar {
            view.set_progress(&bar);
            self.bar = bar;
        }
    }

    fn visible_log(&self) -> Vec<LogLine> {
        self.log.iter().filter(|l| self.details || l.kind != LineKind::Detail).cloned().collect()
    }

    fn add_lines(&mut self, view: &dyn View, lines: Vec<LogLine>) {
        let visible: Vec<LogLine> = lines.iter().filter(|l| self.details || l.kind != LineKind::Detail).cloned().collect();
        self.log.extend(lines);
        if !visible.is_empty() {
            view.log_append(&visible);
        }
    }

    fn start_task(&mut self, view: &dyn View, name: &str) {
        let Some(run) = steps::action(name) else { return };
        if self.running || self.closing.is_some() {
            return;
        }
        let name = if name == "wizard" { "full" } else { name };
        self.task = Some(name.to_string());
        self.running = true;
        self.log.clear();
        self.page = Page::Task;
        self.show_head(view);
        view.log_reset(&[]);
        view.set_status("");
        self.set_bar(view, Bar::Busy(String::new()));
        view.show_page(Page::Task);
        self.refresh(view, true);

        let (session, hub, name) = (self.session.clone(), self.hub.clone(), name.to_string());
        hub.base.cancel.store(false, Ordering::SeqCst);
        std::thread::spawn(move || {
            session.poller.stop();
            hub.push(Event::Task(name.clone(), TaskState::Running));
            let ui: Arc<dyn Ui> = hub.clone();
            let work = std::panic::AssertUnwindSafe(|| session.ctx(ui).and_then(|mut ctx| run(&mut ctx)));
            let state = match std::panic::catch_unwind(work) {
                Ok(Ok(())) => TaskState::Done,
                Ok(Err(Error::Cancelled)) => {
                    hub.warn(L!("Annullato.", "Cancelled."));
                    TaskState::Cancelled
                }
                Ok(Err(e)) => {
                    hub.error(&e.to_string());
                    TaskState::Failed
                }
                Err(panic) => {
                    let what = panic
                        .downcast_ref::<String>()
                        .cloned()
                        .or_else(|| panic.downcast_ref::<&str>().map(|s| s.to_string()))
                        .unwrap_or_default();
                    hub.error(&Lf!("Errore inatteso nell'installer: {what}", "Unexpected error in the installer: {what}"));
                    TaskState::Failed
                }
            };
            session.system.give_back(&session.work);
            hub.push(Event::Task(name, state));
            session.poller.start();
        });
    }

    fn on_task_event(&mut self, view: &dyn View, event: Event) {
        match event {
            Event::Log(kind, text) => {
                let kind = match kind {
                    Kind::Step => LineKind::Step,
                    Kind::Info => LineKind::Info,
                    Kind::Ok => LineKind::Ok,
                    Kind::Warn => LineKind::Warn,
                    Kind::Error => LineKind::Error,
                    Kind::Detail => LineKind::Detail,
                };
                self.add_lines(view, vec![LogLine { kind, text }]);
            }
            Event::Block(title, lines) => {
                let mut all = vec![LogLine { kind: LineKind::BlockTitle, text: title }];
                all.extend(lines.into_iter().map(|text| LogLine { kind: LineKind::Block, text }));
                self.add_lines(view, all);
            }
            Event::Progress(label, done, total) => {
                view.set_status("");
                match total.filter(|t| *t > 0) {
                    Some(total) => {
                        let part = (done as f64 / total as f64).min(1.0);
                        self.bar_done = done >= total;
                        self.set_bar(view, Bar::Part(label, part, format!("{:.0}%", part * 100.0)));
                    }
                    None => self.set_bar(view, Bar::Busy(label)),
                }
            }
            Event::Status(text) => view.set_status(&text),
            Event::Prompt(id, prompt) => {
                view.open_dialog(&dialog_of(&prompt));
                self.prompt = Some((id, prompt));
            }
            Event::PromptClosed(id) => {
                if self.prompt.as_ref().is_some_and(|(open, _)| *open == id) {
                    self.prompt = None;
                    view.close_dialog();
                }
            }
            Event::Task(_, TaskState::Running) => {}
            Event::Task(_, state) => {
                self.running = false;
                if self.prompt.take().is_some() {
                    view.close_dialog();
                }
                let text = match state {
                    TaskState::Done => L!("Completato", "Finished"),
                    TaskState::Cancelled => L!("Annullato", "Cancelled"),
                    _ => L!("Interrotto", "Stopped"),
                };
                self.add_lines(view, vec![LogLine { kind: LineKind::Step, text: text.into() }]);
                view.set_status("");
                self.bar_done = false;
                self.set_bar(view, Bar::Hidden);
                self.show_head(view);
                // what the task did may have changed them
                self.facts.lock().unwrap().key = None;
                if self.closing.is_some() {
                    return view.quit();
                }
                self.refresh(view, true);
            }
            Event::Facts => self.refresh(view, false),
        }
    }

    // ---------------------------------------------------------------- the question

    fn on_dialog(&mut self, view: &dyn View, event: UiEvent) {
        let Some((id, prompt)) = self.prompt.clone() else { return };
        let reply = match (&prompt, event) {
            (Prompt::Confirm { word: Some(word), .. }, UiEvent::DialogChanged(WORD)) => {
                let typed = view.dialog_text(WORD);
                view.dialog_enable_button(YES, typed == *word);
                // the word is case-sensitive on purpose: say so instead of leaving the button grey
                let nearly = typed != *word && typed.to_lowercase() == word.to_lowercase();
                view.dialog_set_note(
                    HINT,
                    &if nearly { Lf!("Usa le maiuscole: {word}", "Use capital letters: {word}") } else { String::new() },
                );
                None
            }
            (Prompt::Confirm { word, .. }, UiEvent::DialogButton(YES)) => {
                word.as_ref().is_none_or(|w| view.dialog_text(WORD) == *w).then_some(Reply::Bool(true))
            }
            (Prompt::Confirm { no, .. }, UiEvent::DialogButton(NO) | UiEvent::DialogClose) => no.is_some().then_some(Reply::Bool(false)),
            (Prompt::Choose { options, .. }, UiEvent::DialogClick(option)) => {
                let index = option.checked_sub(OPTION).map(|i| i as usize);
                index.filter(|i| options.get(*i).is_some_and(|o| !o.disabled)).map(|i| Reply::Index(Some(i)))
            }
            (Prompt::Choose { .. }, UiEvent::DialogButton(NO) | UiEvent::DialogClose) => Some(Reply::Index(None)),
            (Prompt::Form { fields, .. }, UiEvent::DialogButton(YES)) => Some(Reply::Form(Some(form_answers(view, fields)))),
            (Prompt::Form { .. }, UiEvent::DialogButton(NO) | UiEvent::DialogClose) => Some(Reply::Form(None)),
            _ => None,
        };
        if let Some(reply) = reply {
            self.prompt = None;
            view.close_dialog();
            self.hub.answer(id, reply);
        }
    }
}

/// The id of the first radio of a list field: the options follow.
fn option_base(field: usize) -> u32 {
    OPTION * (field as u32 + 1)
}

fn form_answers(view: &dyn View, fields: &[Field]) -> Answers {
    let mut out = Answers::initial(fields);
    for (i, f) in fields.iter().enumerate().filter(|(_, f)| !f.disabled) {
        let id = FIELD + i as u32;
        let value = match &f.kind {
            FieldKind::Toggle(_) => FormValue::Bool(view.dialog_checked(id)),
            FieldKind::Select(options, picked) => {
                FormValue::Index((0..options.len()).find(|o| view.dialog_checked(option_base(i) + *o as u32)).unwrap_or(*picked))
            }
            FieldKind::Number(_) => FormValue::Number(view.dialog_text(id).trim().parse().unwrap_or(0)),
            FieldKind::Text(_) => FormValue::Text(view.dialog_text(id)),
        };
        out.set(f.key, value);
    }
    out
}

fn with_body(title: &str, body: &str) -> Vec<Item> {
    let mut items = vec![Item::Heading(title.to_string())];
    if !body.is_empty() {
        items.push(Item::Text(body.to_string()));
    }
    items
}

/// A label of the steps ("erase") as a button shows it ("Erase").
fn button_label(text: &str) -> String {
    let mut letters = text.chars();
    match letters.next() {
        Some(first) => first.to_uppercase().chain(letters).collect(),
        None => String::new(),
    }
}

/// The dialog that asks a question of a task.
pub fn dialog_of(prompt: &Prompt) -> Dialog {
    let cancel = || L!("Annulla", "Cancel").to_string();
    let title = "lumia-installer".to_string();
    match prompt {
        Prompt::Confirm { title: asks, body, yes, no, word } => {
            let mut items = with_body(asks, body);
            if let Some(word) = word {
                items.push(Item::Space);
                items.push(Item::Text(Lf!("Scrivi {word} per confermare", "Type {word} to confirm")));
                items.push(Item::Entry { id: WORD, text: String::new(), number: false, enabled: true });
                items.push(Item::Note(HINT, String::new()));
            }
            let mut buttons = vec![DialogButton { id: YES, label: button_label(yes), enabled: word.is_none(), default: true }];
            if let Some(no) = no {
                buttons.push(DialogButton {
                    id: NO,
                    label: if no.is_empty() { cancel() } else { button_label(no) },
                    enabled: true,
                    default: false,
                });
            }
            Dialog { title, items, buttons, focus: word.as_ref().map(|_| WORD) }
        }
        Prompt::Choose { title: asks, body, options } => {
            let mut items = with_body(asks, body);
            for (i, o) in options.iter().enumerate() {
                let title = if o.badge.is_empty() { o.title.clone() } else { format!("{}  [{}]", o.title, o.badge) };
                items.push(Item::Link { id: OPTION + i as u32, title, note: o.sub.clone(), enabled: !o.disabled });
            }
            Dialog { title, items, buttons: vec![DialogButton { id: NO, label: cancel(), enabled: true, default: false }], focus: None }
        }
        Prompt::Form { title: asks, body, fields, submit } => {
            let mut items = with_body(asks, body);
            let mut focus = None;
            for (i, f) in fields.iter().enumerate() {
                let id = FIELD + i as u32;
                let note = |items: &mut Vec<Item>| {
                    if !f.sub.is_empty() {
                        items.push(Item::Note(0, f.sub.clone()));
                    }
                };
                items.push(Item::Space);
                match &f.kind {
                    FieldKind::Toggle(on) => {
                        items.push(Item::Check { id, label: f.label.clone(), checked: *on, enabled: !f.disabled });
                        note(&mut items);
                    }
                    FieldKind::Select(options, picked) => {
                        items.push(Item::Text(f.label.clone()));
                        note(&mut items);
                        for (o, option) in options.iter().enumerate() {
                            let label = if option.badge.is_empty() {
                                option.title.clone()
                            } else {
                                format!("{}  [{}]", option.title, option.badge)
                            };
                            items.push(Item::Radio {
                                id: option_base(i) + o as u32,
                                group: i as u32 + 1,
                                label,
                                checked: o == *picked,
                                enabled: !f.disabled && !option.disabled,
                            });
                            if !option.sub.is_empty() {
                                items.push(Item::Note(0, option.sub.clone()));
                            }
                        }
                    }
                    FieldKind::Number(value) => {
                        items.push(Item::Text(f.label.clone()));
                        note(&mut items);
                        items.push(Item::Entry { id, text: value.to_string(), number: true, enabled: !f.disabled });
                        focus = focus.or(Some(id));
                    }
                    FieldKind::Text(value) => {
                        items.push(Item::Text(f.label.clone()));
                        note(&mut items);
                        items.push(Item::Entry { id, text: value.clone(), number: false, enabled: !f.disabled });
                        focus = focus.or(Some(id));
                    }
                }
            }
            let buttons = vec![
                DialogButton { id: YES, label: button_label(submit), enabled: true, default: true },
                DialogButton { id: NO, label: cancel(), enabled: true, default: false },
            ];
            Dialog { title, items, buttons, focus }
        }
    }
}

/// What the window needs from the environment, done while the program still has one thread.
pub fn prepare() {
    #[cfg(all(unix, not(target_os = "macos")))]
    gtk::prepare();
}

/// Shows the window and runs it until it is closed: the exit code, or why there is no window.
pub fn run(session: Arc<Session>, mode: Option<String>) -> std::result::Result<i32, String> {
    #[cfg(windows)]
    return win32::run(Front::new(session, mode));
    #[cfg(all(unix, not(target_os = "macos")))]
    return gtk::run(Front::new(session, mode));
    #[cfg(swiftui)]
    return swiftui::run(Front::new(session, mode));
    // a macOS program built where the Swift code could not be compiled
    #[cfg(all(target_os = "macos", not(swiftui)))]
    {
        let _ = (session, mode);
        Err("this build has no window".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    /// A window that only keeps what it was given.
    #[derive(Default)]
    struct Paper {
        said: RefCell<Vec<String>>,
        typed: RefCell<Vec<(u32, String)>>,
        checked: RefCell<Vec<u32>>,
        dialog: RefCell<Option<Dialog>>,
    }

    impl Paper {
        fn note(&self, what: impl Into<String>) {
            self.said.borrow_mut().push(what.into());
        }
    }

    impl View for Paper {
        fn set_title(&self, title: &str) {
            self.note(format!("title {title}"));
        }
        fn set_nav(&self, _nav: &Nav) {}
        fn show_page(&self, page: Page) {
            self.note(format!("page {page:?}"));
        }
        fn set_items(&self, page: Page, items: &[Item]) {
            self.note(format!("items {page:?} {}", items.len()));
        }
        fn set_task(&self, head: &TaskHead) {
            self.note(format!("task {} {}", head.title, head.running));
        }
        fn log_reset(&self, _lines: &[LogLine]) {}
        fn log_append(&self, lines: &[LogLine]) {
            for l in lines {
                self.note(format!("log {}", l.shown()));
            }
        }
        fn set_progress(&self, bar: &Bar) {
            self.note(format!("bar {bar:?}"));
        }
        fn set_status(&self, _text: &str) {}
        fn open_dialog(&self, dialog: &Dialog) {
            *self.dialog.borrow_mut() = Some(dialog.clone());
        }
        fn close_dialog(&self) {
            *self.dialog.borrow_mut() = None;
        }
        fn dialog_text(&self, id: u32) -> String {
            self.typed.borrow().iter().find(|(i, _)| *i == id).map(|(_, t)| t.clone()).unwrap_or_default()
        }
        fn dialog_checked(&self, id: u32) -> bool {
            self.checked.borrow().contains(&id)
        }
        fn dialog_enable_button(&self, id: u32, enabled: bool) {
            self.note(format!("button {id} {enabled}"));
        }
        fn dialog_set_note(&self, id: u32, text: &str) {
            self.note(format!("note {id} {text}"));
        }
        fn quit(&self) {
            self.note("quit");
        }
    }

    fn front(name: &str) -> (Front, std::path::PathBuf) {
        let dir = crate::util::temp_dir(&format!("bandit-gui-{name}-")).unwrap();
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let args = app::Args {
            work: Some(dir.clone()),
            adb: Some("no-adb-here".into()),
            fastboot: Some("no-fastboot-here".into()),
            ..app::Args::default()
        };
        // the made-up system of the tests: no disk and no USB device of this computer is looked at
        let session = Session::new(&args, root, crate::sysdeps::get_system(root, true)).unwrap();
        (Front::new(Arc::new(session), None), dir)
    }

    #[test]
    fn dialogs_are_made_from_the_questions() {
        let confirm = Prompt::Confirm {
            title: "Erase?".into(),
            body: "All of it.".into(),
            yes: "erase".into(),
            no: Some(String::new()),
            word: Some("ERASE".into()),
        };
        let d = dialog_of(&confirm);
        assert_eq!(d.items[0], Item::Heading("Erase?".into()));
        assert!(d.items.contains(&Item::Entry { id: WORD, text: String::new(), number: false, enabled: true }));
        assert_eq!(
            d.buttons.iter().map(|b| (b.id, b.label.as_str(), b.enabled)).collect::<Vec<_>>(),
            [(YES, "Erase", false), (NO, "Cancel", true)]
        );
        assert_eq!(d.focus, Some(WORD));
        let single = dialog_of(&Prompt::Confirm { title: "Done".into(), body: String::new(), yes: "ok".into(), no: None, word: None });
        assert_eq!((single.items.len(), single.buttons.len(), single.buttons[0].enabled), (1, 1, true));

        let options = vec![Choice::new("K1", "kernel").badge("tested"), Choice::new("file", "").disabled(true)];
        let d = dialog_of(&Prompt::Choose { title: "Which?".into(), body: String::new(), options });
        assert_eq!(d.items[1], Item::Link { id: OPTION, title: "K1  [tested]".into(), note: "kernel".into(), enabled: true });
        assert_eq!(d.items[2], Item::Link { id: OPTION + 1, title: "file".into(), note: String::new(), enabled: false });

        let fields = vec![
            Field::new("android", FieldKind::Toggle(true), "Start Android", "at power-on"),
            Field::new("lk", FieldKind::Select(vec![Choice::new("a", ""), Choice::new("b", "second")], 1), "lk1st", ""),
            Field::new("wait", FieldKind::Number(5), "Timeout", ""),
            Field::new("path", FieldKind::Text("x".into()), "Path", "").disabled(true),
        ];
        let d = dialog_of(&Prompt::Form { title: "Options".into(), body: String::new(), fields: fields.clone(), submit: "next".into() });
        assert!(d.items.contains(&Item::Check { id: FIELD, label: "Start Android".into(), checked: true, enabled: true }));
        assert!(d.items.contains(&Item::Radio { id: 2001, group: 2, label: "b".into(), checked: true, enabled: true }));
        assert!(d.items.contains(&Item::Entry { id: FIELD + 2, text: "5".into(), number: true, enabled: true }));
        assert_eq!(d.focus, Some(FIELD + 2));

        // what comes back from the window
        let paper = Paper::default();
        paper.checked.borrow_mut().push(2000);
        paper.typed.borrow_mut().extend([(FIELD + 2, " 12 ".to_string()), (FIELD + 3, "changed".to_string())]);
        let a = form_answers(&paper, &fields);
        assert_eq!((a.flag("android"), a.index("lk"), a.number("wait"), a.text("path").as_str()), (false, 0, 12, "x"));
    }

    #[test]
    fn a_question_waits_for_the_window_and_gives_up_on_stop() {
        let hub = Arc::new(Hub::new(None));
        let woken = Arc::new(AtomicU64::new(0));
        let count = woken.clone();
        hub.set_waker(Arc::new(move || {
            count.fetch_add(1, Ordering::SeqCst);
        }));
        let asker = hub.clone();
        let asked = std::thread::spawn(move || asker.confirm("Go on?", "", "yes", Some("no"), None, false));
        let id = loop {
            if let Some(Event::Prompt(id, _)) = hub.take_events().into_iter().next() {
                break id;
            }
            std::thread::sleep(Duration::from_millis(5));
        };
        hub.answer(id + 7, Reply::Bool(false)); // an answer to another question is not taken
        hub.answer(id, Reply::Bool(true));
        assert_eq!(asked.join().unwrap(), Ok(true));
        assert!(woken.load(Ordering::SeqCst) >= 1);

        let asker = hub.clone();
        let asked = std::thread::spawn(move || asker.choose("Which?", "", &[Choice::new("a", "")]));
        std::thread::sleep(Duration::from_millis(50));
        hub.request_cancel();
        assert_eq!(asked.join().unwrap(), Err(Error::Cancelled));
        assert!(hub.take_events().iter().any(|e| matches!(e, Event::PromptClosed(_))));

        hub.progress("copy", 1, Some(10));
        hub.progress("copy", 2, Some(10));
        hub.progress("copy", 10, Some(10));
        assert_eq!(hub.take_events(), [Event::Progress("copy".into(), 1, Some(10)), Event::Progress("copy".into(), 10, Some(10))]);
    }

    #[test]
    fn the_pages_and_a_task_from_start_to_end() {
        let (mut front, dir) = front("pages");
        let paper = Paper::default();
        front.session.poller.stop();
        front.refresh(&paper, true);
        let (_, items) = front.shown.clone().unwrap();
        assert_eq!(items[0], Item::Title("Install Android".into()));
        assert!(
            items.contains(&Item::Radio {
                id: 1,
                group: 1,
                label: "Lumia 1520 (bandit, RM-937, RM-938, RM-939, RM-940)".into(),
                checked: true,
                enabled: true
            }),
            "{items:?}"
        );
        assert!(items.contains(&Item::Button { id: 3, label: "Start: Full install".into(), enabled: true }), "{items:?}");
        assert!(items.contains(&Item::Row("1.  Backup".into(), "next · GPT, small partitions, optional full image".into(), Tone::Plain)));
        assert_eq!(front.actions[..3], [Action::Device("bandit"), Action::Device("martini"), Action::Run("full")]);
        assert_eq!(front.nav.as_ref().unwrap().tabs.iter().filter(|t| t.2).count(), 3, "no activity yet");

        // another phone: the full install is not there for it yet
        front.handle(&paper, UiEvent::Click(2));
        assert_eq!(front.device().codename, "martini");
        let (_, items) = front.shown.clone().unwrap();
        assert!(
            items.contains(&Item::Status("Not available yet for this phone.".into(), Tone::Bad))
                || steps::mode_ready("full", front.device())
        );
        front.handle(&paper, UiEvent::Click(1));

        front.handle(&paper, UiEvent::Nav(Page::Tools));
        let (page, items) = front.shown.clone().unwrap();
        assert_eq!(page, Page::Tools);
        assert_eq!(items.iter().filter(|i| matches!(i, Item::Link { .. })).count(), 11);
        front.handle(&paper, UiEvent::Nav(Page::Task));
        assert_eq!(front.page, Page::Tools, "there is no activity to show yet");

        // the diagnostics run, with its events brought to the window
        let diag = front.actions.iter().position(|a| *a == Action::Run("diag")).unwrap() as u32 + 1;
        front.handle(&paper, UiEvent::Click(diag));
        assert!(front.running && front.page == Page::Task);
        let end = Instant::now() + Duration::from_secs(120);
        while front.running {
            assert!(Instant::now() < end, "the task did not end: {:?}", paper.said.borrow());
            std::thread::sleep(Duration::from_millis(20));
            front.handle(&paper, UiEvent::Wake);
        }
        let said = paper.said.borrow().join("\n");
        assert!(said.contains("task Diagnostics true") && said.contains("log Diagnostics") && said.contains("log Finished"), "{said}");
        assert!(said.contains("bar Busy") && !said.ends_with("items Task 0"));
        assert_eq!(front.bar, Bar::Hidden);
        front.handle(&paper, UiEvent::Back);
        assert_eq!(front.page, Page::Tools);
        assert!(front.nav.as_ref().unwrap().tabs[2].2, "the activity stays in the side bar");

        front.handle(&paper, UiEvent::Nav(Page::Settings));
        // the language is the whole program's, and other tests run beside this one: it stays English
        assert!(front.actions.contains(&Action::Lang("it")));
        let english = front.actions.iter().position(|a| *a == Action::Lang("en")).unwrap() as u32 + 1;
        front.handle(&paper, UiEvent::Click(english));
        assert_eq!(front.shown.as_ref().unwrap().1[0], Item::Title("Settings".into()));
        assert_eq!(front.session.state.setting("lang").as_deref(), Some("en"));
        front.handle(&paper, UiEvent::Close);
        assert_eq!(paper.said.borrow().last().map(String::as_str), Some("quit"));
        drop(front);
        let _ = std::fs::remove_dir_all(dir);
    }
}
