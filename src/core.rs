//! Shared pieces: the UI contract the steps talk to, saved progress, the kit.

use std::collections::HashMap;
use std::fmt;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{json, Map, Value};

use crate::i18n::get_lang;
use crate::util::{self, Local};

/// Why a task stopped.
#[derive(Debug, Clone, PartialEq)]
pub enum Error {
    /// The user cancelled the current task.
    Cancelled,
    /// Stops the current task with a message for the user.
    Abort(String),
    /// Something failed that the installer did not expect (a file, a tool, the system).
    Other(String),
}

pub type Result<T> = std::result::Result<T, Error>;

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Cancelled => f.write_str(L!("Annullato.", "Cancelled.")),
            Error::Abort(text) | Error::Other(text) => f.write_str(text),
        }
    }
}

impl std::error::Error for Error {}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Error {
        Error::Other(e.to_string())
    }
}

impl From<serde_json::Error> for Error {
    fn from(e: serde_json::Error) -> Error {
        Error::Other(e.to_string())
    }
}

/// Stops the task with a message for the user.
pub fn abort<T>(text: impl Into<String>) -> Result<T> {
    Err(Error::Abort(text.into()))
}

/// `return` with a formatted [`Error::Abort`].
#[macro_export]
macro_rules! abort {
    ($($arg:tt)*) => {
        return Err($crate::core::Error::Abort(format!($($arg)*)))
    };
}

/// An I/O failure with the file it happened on.
pub fn io_at(path: &Path) -> impl FnOnce(std::io::Error) -> Error + '_ {
    move |e| Error::Other(format!("{}: {e}", path.display()))
}

/// Removes the colour sequences of terminals (`ESC [ … m`).
pub fn strip_ansi(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find("\x1b[") {
        let tail = &rest[at + 2..];
        let len = tail.bytes().take_while(|b| b.is_ascii_digit() || *b == b';').count();
        if tail[len..].starts_with('m') {
            out.push_str(&rest[..at]);
            rest = &tail[len + 1..];
        } else {
            out.push_str(&rest[..at + 2]);
            rest = tail;
        }
    }
    out.push_str(rest);
    out
}

// ---------------------------------------------------------------------------
// UI contract
// ---------------------------------------------------------------------------

/// The kinds of line a front end shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Step,
    Info,
    Ok,
    Warn,
    Error,
    /// Command output: kept in the log file, shown collapsed.
    Detail,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Kind::Step => "step",
            Kind::Info => "info",
            Kind::Ok => "ok",
            Kind::Warn => "warn",
            Kind::Error => "error",
            Kind::Detail => "detail",
        }
    }
}

/// One thing to pick in [`Ui::choose`] or in a list of a form.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Choice {
    pub title: String,
    pub sub: String,
    pub disabled: bool,
    /// A short mark next to the title ("tested"), where the front end shows one.
    pub badge: String,
}

impl Choice {
    pub fn new(title: impl Into<String>, sub: impl Into<String>) -> Choice {
        Choice { title: title.into(), sub: sub.into(), disabled: false, badge: String::new() }
    }

    pub fn badge(mut self, badge: impl Into<String>) -> Choice {
        self.badge = badge.into();
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Choice {
        self.disabled = disabled;
        self
    }
}

/// What a field of a form holds, with its starting value.
#[derive(Clone, Debug, PartialEq)]
pub enum FieldKind {
    Toggle(bool),
    /// A list and the index picked at the start.
    Select(Vec<Choice>, usize),
    Number(i64),
    Text(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Field {
    pub key: &'static str,
    pub label: String,
    pub sub: String,
    /// Shown but not changeable: the answer is the starting value.
    pub disabled: bool,
    pub kind: FieldKind,
}

impl Field {
    pub fn new(key: &'static str, kind: FieldKind, label: impl Into<String>, sub: impl Into<String>) -> Field {
        Field { key, label: label.into(), sub: sub.into(), disabled: false, kind }
    }

    pub fn disabled(mut self, disabled: bool) -> Field {
        self.disabled = disabled;
        self
    }

    /// The answer when the person changes nothing.
    pub fn initial(&self) -> FormValue {
        match &self.kind {
            FieldKind::Toggle(v) => FormValue::Bool(*v),
            FieldKind::Select(_, v) => FormValue::Index(*v),
            FieldKind::Number(v) => FormValue::Number(*v),
            FieldKind::Text(v) => FormValue::Text(v.clone()),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum FormValue {
    Bool(bool),
    Index(usize),
    Number(i64),
    Text(String),
}

/// The answers of a form, by the key of each field.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Answers(pub Vec<(String, FormValue)>);

impl Answers {
    /// The starting values of the fields.
    pub fn initial(fields: &[Field]) -> Answers {
        Answers(fields.iter().map(|f| (f.key.to_string(), f.initial())).collect())
    }

    fn get(&self, key: &str) -> Option<&FormValue> {
        self.0.iter().find(|(k, _)| k == key).map(|(_, v)| v)
    }

    pub fn set(&mut self, key: &str, value: FormValue) {
        match self.0.iter_mut().find(|(k, _)| k == key) {
            Some(slot) => slot.1 = value,
            None => self.0.push((key.to_string(), value)),
        }
    }

    pub fn flag(&self, key: &str) -> bool {
        matches!(self.get(key), Some(FormValue::Bool(true)))
    }

    pub fn index(&self, key: &str) -> usize {
        match self.get(key) {
            Some(FormValue::Index(i)) => *i,
            _ => 0,
        }
    }

    pub fn number(&self, key: &str) -> i64 {
        match self.get(key) {
            Some(FormValue::Number(n)) => *n,
            _ => 0,
        }
    }

    pub fn text(&self, key: &str) -> String {
        match self.get(key) {
            Some(FormValue::Text(t)) => t.clone(),
            _ => String::new(),
        }
    }
}

/// What every front end keeps: the log file and the request to stop.
#[derive(Default)]
pub struct UiBase {
    pub logfile: Mutex<Option<PathBuf>>,
    pub cancel: AtomicBool,
}

impl UiBase {
    pub fn new(logfile: Option<PathBuf>) -> UiBase {
        UiBase { logfile: Mutex::new(logfile), cancel: AtomicBool::new(false) }
    }
}

/// What the steps can ask of a front end (window or text).
///
/// Every method may be called from the worker thread that runs a step.
pub trait Ui: Send + Sync {
    fn base(&self) -> &UiBase;

    fn emit(&self, kind: Kind, text: &str);

    fn emit_block(&self, title: &str, lines: &[String]);

    /// A yes or no question. With `word`, yes also needs that word typed.
    fn confirm(&self, title: &str, body: &str, yes: &str, no: Option<&str>, word: Option<&str>, danger: bool) -> Result<bool>;

    /// The index of the option picked, or `None`.
    fn choose(&self, title: &str, body: &str, options: &[Choice]) -> Result<Option<usize>>;

    /// The answers, or `None` when the form was dismissed.
    fn form(&self, title: &str, body: &str, fields: &[Field], submit: &str) -> Result<Option<Answers>>;

    fn progress(&self, label: &str, done: u64, total: Option<u64>);

    fn status(&self, text: &str);

    // log ---------------------------------------------------------------
    fn write_log(&self, text: &str) {
        let guard = self.base().logfile.lock().unwrap();
        let Some(path) = guard.as_ref() else { return };
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
            let _ = writeln!(f, "{} {}", Local::now().clock(), strip_ansi(text));
        }
    }

    fn step(&self, text: &str) {
        self.write_log(&format!("==> {text}"));
        self.emit(Kind::Step, text);
    }

    fn info(&self, text: &str) {
        self.write_log(&format!("    {text}"));
        self.emit(Kind::Info, text);
    }

    fn ok(&self, text: &str) {
        self.write_log(&format!("    OK: {text}"));
        self.emit(Kind::Ok, text);
    }

    fn warn(&self, text: &str) {
        self.write_log(&format!("    WARNING: {text}"));
        self.emit(Kind::Warn, text);
    }

    fn error(&self, text: &str) {
        self.write_log(&format!("    ERROR: {text}"));
        self.emit(Kind::Error, text);
    }

    /// Command output: kept in the log file, shown collapsed.
    fn detail(&self, text: &str) {
        self.write_log(text);
        self.emit(Kind::Detail, text);
    }

    fn show(&self, title: &str, lines: &[String]) {
        let body: Vec<String> = lines.iter().map(|l| format!("    {l}")).collect();
        self.write_log(&format!("[{title}]\n{}", body.join("\n")));
        self.emit_block(title, lines);
    }

    fn cancelled(&self) -> bool {
        self.base().cancel.load(Ordering::SeqCst)
    }

    fn check_cancel(&self) -> Result<()> {
        if self.cancelled() {
            Err(Error::Cancelled)
        } else {
            Ok(())
        }
    }

    /// Sleeps, giving up at once when the task is cancelled.
    fn sleep(&self, seconds: f64) -> Result<()> {
        let end = Instant::now() + Duration::from_secs_f64(seconds.max(0.0));
        loop {
            self.check_cancel()?;
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Ok(());
            }
            std::thread::sleep(left.min(Duration::from_millis(100)));
        }
    }
}

/// Calls `poll` every `interval` seconds until it returns a value; `None` when `timeout` passes first.
///
/// `poll` may call `ui.status()` to show what it sees. Gives [`Error::Cancelled`] when the task is cancelled.
pub fn wait<T>(ui: &dyn Ui, timeout: Option<f64>, interval: f64, mut poll: impl FnMut() -> Result<Option<T>>) -> Result<Option<T>> {
    let end = timeout.filter(|t| *t > 0.0).map(|t| Instant::now() + Duration::from_secs_f64(t));
    loop {
        ui.check_cancel()?;
        if let Some(value) = poll()? {
            return Ok(Some(value));
        }
        if end.is_some_and(|end| Instant::now() > end) {
            return Ok(None);
        }
        for _ in 0..(interval * 10.0) as u32 {
            ui.check_cancel()?;
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

// ---------------------------------------------------------------------------
// saved progress
// ---------------------------------------------------------------------------

/// `work/state.json`: what has been done on each phone, by the GUID of its disk.
pub struct State {
    path: PathBuf,
    data: Mutex<Value>,
}

impl State {
    pub fn load(path: &Path) -> State {
        let fresh = || json!({"phones": {}, "last": null});
        let data = std::fs::read_to_string(path)
            .ok()
            .and_then(|text| serde_json::from_str::<Value>(&text).ok())
            .filter(Value::is_object)
            .unwrap_or_else(fresh);
        State { path: path.to_path_buf(), data: Mutex::new(data) }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn write(&self, data: &Value) {
        let tmp = PathBuf::from(format!("{}.tmp", self.path.display()));
        let text = serde_json::to_string_pretty(data).unwrap_or_default();
        if std::fs::write(&tmp, text).is_ok() {
            let _ = std::fs::rename(&tmp, &self.path);
        }
    }

    pub fn save(&self) {
        self.write(&self.data.lock().unwrap());
    }

    /// A setting kept at the top of the file (`lang`, `device`).
    pub fn setting(&self, key: &str) -> Option<String> {
        self.data.lock().unwrap().get(key).and_then(Value::as_str).map(str::to_string)
    }

    pub fn set_setting(&self, key: &str, value: &str) {
        let mut data = self.data.lock().unwrap();
        data[key] = Value::String(value.to_string());
        self.write(&data);
    }

    /// The GUID of the disk of the phone seen last.
    pub fn last(&self) -> Option<String> {
        self.setting("last").filter(|s| !s.is_empty())
    }

    /// What is saved about the phone seen last: `{}` when there is none.
    pub fn phone(&self) -> Value {
        let data = self.data.lock().unwrap();
        let Some(guid) = data.get("last").and_then(Value::as_str).filter(|s| !s.is_empty()) else { return json!({}) };
        data.get("phones").and_then(|p| p.get(guid)).cloned().unwrap_or_else(|| json!({"steps": {}}))
    }

    fn phone_slot<'a>(data: &'a mut Value, guid: &str) -> &'a mut Map<String, Value> {
        if !data.get("phones").is_some_and(Value::is_object) {
            data["phones"] = json!({});
        }
        let phones = data["phones"].as_object_mut().unwrap();
        let slot = phones.entry(guid.to_string()).or_insert_with(|| json!({"steps": {}}));
        if !slot.is_object() {
            *slot = json!({"steps": {}});
        }
        slot.as_object_mut().unwrap()
    }

    /// Makes `guid` the current phone and adds `info` (a JSON object) to what is saved about it.
    pub fn set_phone(&self, guid: &str, info: Value) {
        let mut data = self.data.lock().unwrap();
        let slot = State::phone_slot(&mut data, guid);
        if let Value::Object(info) = info {
            slot.extend(info);
        }
        data["last"] = Value::String(guid.to_string());
        self.write(&data);
    }

    /// Records a finished step of the current phone, with the time and `info` (a JSON object).
    pub fn mark(&self, step: &str, info: Value) {
        let mut data = self.data.lock().unwrap();
        let Some(guid) = data.get("last").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string) else { return };
        let mut entry = match info {
            Value::Object(map) => map,
            _ => Map::new(),
        };
        entry.insert("time".into(), Value::String(Local::now().iso()));
        let slot = State::phone_slot(&mut data, &guid);
        if !slot.get("steps").is_some_and(Value::is_object) {
            slot.insert("steps".into(), json!({}));
        }
        slot["steps"][step] = Value::Object(entry);
        self.write(&data);
    }

    /// What was recorded when `step` finished on the current phone.
    pub fn done(&self, step: &str) -> Option<Value> {
        self.phone().get("steps").and_then(|s| s.get(step)).filter(|v| !v.is_null()).cloned()
    }

    /// The steps recorded for the current phone: name and time.
    pub fn steps(&self) -> Vec<(String, String)> {
        let phone = self.phone();
        let Some(steps) = phone.get("steps").and_then(Value::as_object) else { return Vec::new() };
        steps.iter().map(|(k, v)| (k.clone(), v.get("time").and_then(Value::as_str).unwrap_or("").to_string())).collect()
    }
}

// ---------------------------------------------------------------------------
// kit (payload)
// ---------------------------------------------------------------------------

/// One file of the kit as `payload.json` describes it.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry(pub Value);

impl Entry {
    /// A text property, empty when it is missing.
    pub fn get(&self, key: &str) -> &str {
        self.0.get(key).and_then(Value::as_str).unwrap_or("")
    }

    pub fn id(&self) -> &str {
        self.get("id")
    }

    pub fn path(&self) -> &str {
        self.get("path")
    }

    pub fn sha256(&self) -> &str {
        self.get("sha256")
    }

    pub fn title(&self) -> String {
        let own = self.get(&format!("title_{}", get_lang()));
        let text = if !own.is_empty() {
            own
        } else if !self.get("title_en").is_empty() {
            self.get("title_en")
        } else {
            self.id()
        };
        text.to_string()
    }

    pub fn note(&self) -> String {
        let own = self.get(&format!("note_{}", get_lang()));
        if own.is_empty() { self.get("note_en") } else { own }.to_string()
    }
}

/// `payload/payload.json`: BootShim (shared) and, per phone, lk1st builds and test kernels.
pub struct Kit {
    pub dir: PathBuf,
    pub meta: Value,
    checked: Mutex<HashMap<(PathBuf, String), bool>>,
}

impl Kit {
    pub fn load(payload_dir: &Path) -> Result<Kit> {
        let file = payload_dir.join("payload.json");
        let text = std::fs::read_to_string(&file).map_err(io_at(&file))?;
        let meta = serde_json::from_str(&text).map_err(|e| Error::Other(format!("{}: {e}", file.display())))?;
        Ok(Kit { dir: payload_dir.to_path_buf(), meta, checked: Mutex::new(HashMap::new()) })
    }

    pub fn path(&self, rel: &str) -> PathBuf {
        rel.split('/').fold(self.dir.clone(), |p, part| p.join(part))
    }

    /// True when the file exists and has the pinned SHA-256 (cached).
    pub fn check(&self, entry: &Entry) -> bool {
        let path = self.path(entry.path());
        let key = (path.clone(), entry.sha256().to_string());
        if let Some(known) = self.checked.lock().unwrap().get(&key) {
            return *known;
        }
        let good = path.is_file() && util::sha256_file(&path).is_ok_and(|h| h == entry.sha256());
        self.checked.lock().unwrap().insert(key, good);
        good
    }

    pub fn bootshim(&self) -> Entry {
        Entry(self.meta.get("bootshim").cloned().unwrap_or(Value::Null))
    }

    pub fn for_device(self: &Arc<Kit>, codename: &str) -> DeviceKit {
        let section = self.meta.get("devices").and_then(|d| d.get(codename)).cloned().unwrap_or_else(|| json!({}));
        DeviceKit { kit: Arc::clone(self), codename: codename.to_string(), section }
    }
}

/// The kit as one phone sees it: the shared BootShim and that phone's lk1st and kernels.
#[derive(Clone)]
pub struct DeviceKit {
    pub kit: Arc<Kit>,
    pub codename: String,
    section: Value,
}

impl DeviceKit {
    fn list(&self, key: &str) -> Vec<Entry> {
        self.section.get(key).and_then(Value::as_array).map(|a| a.iter().cloned().map(Entry).collect()).unwrap_or_default()
    }

    pub fn path(&self, rel: &str) -> PathBuf {
        self.kit.path(rel)
    }

    pub fn check(&self, entry: &Entry) -> bool {
        self.kit.check(entry)
    }

    pub fn bootshim(&self) -> Entry {
        self.kit.bootshim()
    }

    pub fn lk1st_entries(&self) -> Vec<Entry> {
        self.list("lk1st")
    }

    /// The lk1st build with this id, or the first one.
    pub fn lk1st(&self, ident: Option<&str>) -> Option<Entry> {
        self.lk1st_entries().into_iter().find(|e| ident.is_none_or(|id| id == e.id()))
    }

    pub fn boot_images(&self) -> Vec<Entry> {
        self.list("boot")
    }

    pub fn status_lines(&self) -> Vec<(String, bool)> {
        let mut out = vec![("BootShim".to_string(), self.check(&self.bootshim()))];
        for e in self.lk1st_entries() {
            out.push((format!("lk1st {}", e.id()), self.check(&e)));
        }
        for e in self.boot_images() {
            out.push((e.id().to_uppercase(), self.check(&e)));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colours_are_removed_from_log_lines() {
        assert_eq!(strip_ansi("\x1b[1;32mOK\x1b[0m done"), "OK done");
        assert_eq!(strip_ansi("plain \x1b[K kept"), "plain \x1b[K kept");
        assert_eq!(strip_ansi("\x1b["), "\x1b[");
    }

    #[test]
    fn progress_is_saved_per_phone() {
        let dir = std::env::temp_dir().join(format!("bandit-state-{}-{}", std::process::id(), util::hex(&util::random_guid()[..4])));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("state.json");
        let state = State::load(&path);
        assert_eq!(state.phone(), json!({}));
        state.mark("backup", json!({"path": "x"}));
        assert!(state.done("backup").is_none(), "nothing is recorded before a phone is known");

        state.set_phone("GUID-1", json!({"size": 31, "model": "RM-937"}));
        state.mark("backup", json!({"path": "x", "full": true}));
        let done = state.done("backup").unwrap();
        assert_eq!(done["path"], "x");
        assert_eq!(done["time"].as_str().unwrap().len(), 19);
        state.set_setting("device", "martini");

        let again = State::load(&path);
        assert_eq!(again.last().as_deref(), Some("GUID-1"));
        assert_eq!(again.phone()["model"], "RM-937");
        assert_eq!(again.setting("device").as_deref(), Some("martini"));
        assert_eq!(again.steps().len(), 1);
        again.set_phone("GUID-2", json!({}));
        assert!(again.done("backup").is_none());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn form_answers_start_from_the_fields() {
        let fields = [
            Field::new("full", FieldKind::Toggle(true), "Full", ""),
            Field::new("variant", FieldKind::Select(vec![Choice::new("a", ""), Choice::new("b", "")], 1), "lk1st", ""),
            Field::new("timeout", FieldKind::Number(5), "Timeout", ""),
            Field::new("path", FieldKind::Text("x".into()), "Path", "").disabled(true),
        ];
        let mut answers = Answers::initial(&fields);
        assert!(answers.flag("full"));
        assert_eq!(answers.index("variant"), 1);
        assert_eq!(answers.number("timeout"), 5);
        assert_eq!(answers.text("path"), "x");
        answers.set("timeout", FormValue::Number(9));
        assert_eq!(answers.number("timeout"), 9);
        assert!(!answers.flag("missing"));
    }
}
