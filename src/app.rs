//! Entry point: arguments, privileges, then the window or the text front end.

use std::io::{BufRead, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

use crate::core::{Answers, Choice, Error, Field, FieldKind, FormValue, Kind, Kit, Result, State, Ui, UiBase};
use crate::phone::{Phone, Poller};
use crate::steps::{self, given_path, Ctx, Opts};
use crate::sysdeps::{self, System};
use crate::{devices, i18n, util};

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

// ---------------------------------------------------------------------------
// Ctrl+C
// ---------------------------------------------------------------------------

static INTERRUPTS: AtomicU32 = AtomicU32::new(0);

/// True once Ctrl+C was pressed: the running task is asked to stop.
pub fn interrupted() -> bool {
    INTERRUPTS.load(Ordering::SeqCst) > 0
}

#[cfg(unix)]
extern "C" fn on_interrupt(_signal: libc::c_int) {
    // the second Ctrl+C ends the installer at once
    if INTERRUPTS.fetch_add(1, Ordering::SeqCst) > 0 {
        // SAFETY: _exit() is safe to call from a signal handler.
        unsafe { libc::_exit(130) };
    }
}

#[cfg(windows)]
unsafe extern "system" fn on_interrupt(kind: u32) -> windows_sys::core::BOOL {
    // CTRL_C_EVENT and CTRL_BREAK_EVENT; closing the console and the rest end the process as usual
    if kind > 1 {
        return 0;
    }
    if INTERRUPTS.fetch_add(1, Ordering::SeqCst) > 0 {
        std::process::exit(130);
    }
    1
}

/// The first Ctrl+C stops the running task, so that the installer can tidy up; the second ends it.
pub fn watch_interrupts() {
    #[cfg(unix)]
    // SAFETY: the handler only touches an atomic counter and _exit().
    unsafe {
        libc::signal(libc::SIGINT, on_interrupt as extern "C" fn(libc::c_int) as libc::sighandler_t);
    }
    #[cfg(windows)]
    // SAFETY: the handler is a function that lives as long as the program.
    unsafe {
        windows_sys::Win32::System::Console::SetConsoleCtrlHandler(Some(on_interrupt), 1);
    }
}

/// Lets the console show colours. False when it cannot (an old Windows console).
fn enable_colors() -> bool {
    #[cfg(windows)]
    // SAFETY: the calls only read and change the mode of this process's own console.
    unsafe {
        use windows_sys::Win32::System::Console::{
            GetConsoleMode, GetStdHandle, SetConsoleMode, ENABLE_VIRTUAL_TERMINAL_PROCESSING, STD_OUTPUT_HANDLE,
        };
        let handle = GetStdHandle(STD_OUTPUT_HANDLE);
        let mut mode = 0;
        if GetConsoleMode(handle, &mut mode) != 0 {
            return SetConsoleMode(handle, mode | ENABLE_VIRTUAL_TERMINAL_PROCESSING) != 0;
        }
    }
    true
}

// ---------------------------------------------------------------------------
// text front end
// ---------------------------------------------------------------------------

/// Plain terminal front end (--text): for SSH or machines without a display.
pub struct TextUi {
    base: UiBase,
    colors: bool,
    lines: Mutex<mpsc::Receiver<String>>,
}

fn say(text: &str) {
    let mut out = std::io::stdout().lock();
    let _ = out.write_all(text.as_bytes());
    let _ = out.flush();
}

fn is_yes(answer: &str) -> bool {
    ["s", "si", "y", "yes"].contains(&answer.to_lowercase().as_str())
}

impl TextUi {
    pub fn new(logfile: Option<PathBuf>) -> TextUi {
        TextUi::with_input(logfile, Box::new(std::io::stdin()), enable_colors())
    }

    /// The answers come from `input`, one per line.
    pub fn with_input(logfile: Option<PathBuf>, input: Box<dyn std::io::Read + Send>, colors: bool) -> TextUi {
        let (tx, rx) = mpsc::channel();
        // Read on a thread of its own, so that waiting for an answer can be given up (Ctrl+C).
        std::thread::spawn(move || {
            for line in std::io::BufReader::new(input).lines() {
                let Ok(line) = line else { break };
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        TextUi { base: UiBase::new(logfile), colors, lines: Mutex::new(rx) }
    }

    fn input(&self, prompt: &str) -> Result<String> {
        say(prompt);
        let lines = self.lines.lock().unwrap();
        loop {
            self.check_cancel()?;
            match lines.recv_timeout(Duration::from_millis(100)) {
                Ok(line) => return Ok(line.trim().to_string()),
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => return Err(Error::Cancelled),
            }
        }
    }
}

impl Ui for TextUi {
    fn base(&self) -> &UiBase {
        &self.base
    }

    fn cancelled(&self) -> bool {
        self.base.cancel.load(Ordering::SeqCst) || interrupted()
    }

    fn emit(&self, kind: Kind, text: &str) {
        let (color, prefix) = match kind {
            Kind::Step => ("\x1b[1;36m", "\n==> "),
            Kind::Ok => ("\x1b[32m", "  OK "),
            Kind::Warn => ("\x1b[33m", "  ! "),
            Kind::Error => ("\x1b[31m", "  X "),
            Kind::Detail => ("\x1b[2m", "    "),
            Kind::Info => ("", "    "),
        };
        if color.is_empty() || !self.colors {
            say(&format!("{prefix}{text}\n"));
        } else {
            say(&format!("{color}{prefix}{text}\x1b[0m\n"));
        }
    }

    fn emit_block(&self, title: &str, lines: &[String]) {
        let mut text = format!("\n  [{title}]\n");
        for l in lines {
            text.push_str(&format!("    {l}\n"));
        }
        say(&text);
    }

    fn progress(&self, label: &str, done: u64, total: Option<u64>) {
        let Some(total) = total.filter(|t| *t > 0) else { return };
        let pct = (done as u128 * 100 / total as u128) as usize;
        let bar = "#".repeat(pct / 4);
        say(&format!("\r  {bar:<25} {pct:3}%  {:<50}{}", util::head(label, 50), if done < total { "" } else { "\n" }));
    }

    fn status(&self, text: &str) {
        say(&format!("\r  {:<90}", util::head(text, 90)));
    }

    fn confirm(&self, title: &str, body: &str, yes: &str, _no: Option<&str>, word: Option<&str>, _danger: bool) -> Result<bool> {
        say(&format!("\n  {title}\n  {body}\n"));
        if let Some(word) = word {
            let mut a = self.input(&Lf!("  Scrivi {word} per continuare: ", "  Type {word} to continue: "))?;
            if a != word && a.to_lowercase() == word.to_lowercase() {
                // case-sensitive on purpose: say so
                a = self.input(&Lf!("  Scrivi {word} in maiuscolo: ", "  Type {word} in capital letters: "))?;
            }
            return Ok(a == word);
        }
        Ok(is_yes(&self.input(&format!("  {yes}? [{}] ", L!("s/N", "y/N")))?))
    }

    fn choose(&self, title: &str, body: &str, options: &[Choice]) -> Result<Option<usize>> {
        let mut text = format!("\n  {title}\n");
        if !body.is_empty() {
            text.push_str(&format!("  {body}\n"));
        }
        for (i, o) in options.iter().enumerate() {
            let disabled = if o.disabled { "  (-)" } else { "" };
            let sub = if o.sub.is_empty() { String::new() } else { format!(" — {}", o.sub) };
            text.push_str(&format!("   {}. {}{disabled}{sub}\n", i + 1, o.title));
        }
        say(&text);
        loop {
            let a = self.input(L!("  Numero (vuoto = annulla): ", "  Number (empty = cancel): "))?;
            let picked = a.parse::<usize>().ok().filter(|n| a.bytes().all(|b| b.is_ascii_digit()) && (1..=options.len()).contains(n));
            let Some(n) = picked else { return Ok(None) };
            if !options[n - 1].disabled {
                return Ok(Some(n - 1));
            }
            say(L!("  Non disponibile.\n", "  Not available.\n"));
        }
    }

    fn form(&self, title: &str, body: &str, fields: &[Field], _submit: &str) -> Result<Option<Answers>> {
        say(&format!("\n  {title}\n{}", if body.is_empty() { String::new() } else { format!("  {body}\n") }));
        let mut out = Answers::initial(fields);
        for f in fields.iter().filter(|f| !f.disabled) {
            let label = &f.label;
            match &f.kind {
                FieldKind::Toggle(value) => {
                    let hint = match (*value, i18n::is_it()) {
                        (true, true) => "S/n",
                        (false, true) => "s/N",
                        (true, false) => "Y/n",
                        (false, false) => "y/N",
                    };
                    let a = self.input(&format!("  {label} [{hint}]: "))?;
                    if !a.is_empty() {
                        out.set(f.key, FormValue::Bool(is_yes(&a)));
                    }
                }
                FieldKind::Select(options, _) => {
                    if let Some(i) = self.choose(label, "", options)? {
                        out.set(f.key, FormValue::Index(i));
                    }
                }
                FieldKind::Number(value) => {
                    let a = self.input(&format!("  {label} [{value}]: "))?;
                    if let Ok(n) = a.parse() {
                        out.set(f.key, FormValue::Number(n));
                    }
                }
                FieldKind::Text(value) => {
                    let a = self.input(&format!("  {label} [{value}]: "))?;
                    if !a.is_empty() {
                        out.set(f.key, FormValue::Text(a));
                    }
                }
            }
        }
        Ok(Some(out))
    }
}

/// The phones to pick from: (codename, what to show).
pub fn device_options(current: &str) -> Vec<(&'static str, Choice)> {
    devices::DEVICES
        .iter()
        .map(|d| {
            let note = if d.note().is_empty() { String::new() } else { format!(" — {}", d.note()) };
            let mark = if d.codename == current { "  ✓" } else { "" };
            (d.codename, Choice::new(format!("{}{mark}", d.title()), format!("{}{note}", d.models.join(", "))))
        })
        .collect()
}

fn choose_device_text(ui: &dyn Ui, session: &Session) -> Result<()> {
    let options = device_options(steps::current_device(&session.state, &session.opts));
    let shown: Vec<Choice> = options.iter().map(|(_, c)| c.clone()).collect();
    let picked = ui.choose(
        L!("Quale telefono?", "Which phone?"),
        L!(
            "L'installer controlla comunque il modello sul telefono (DPP) prima di scrivere.",
            "The installer still checks the model on the phone (DPP) before writing."
        ),
        &shown,
    )?;
    if let Some((codename, _)) = picked.and_then(|i| options.get(i)) {
        session.state.set_setting("device", codename);
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// arguments
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Args {
    pub lang: Option<String>,
    pub device: Option<String>,
    pub work: Option<PathBuf>,
    pub text: bool,
    pub mode: Option<String>,
    pub action: Option<String>,
    pub no_elevate: bool,
    pub rom: Option<PathBuf>,
    pub rom_sha256: Option<String>,
    pub twrp: Option<PathBuf>,
    pub phase2_recovery: Option<PathBuf>,
    pub gapps: Option<PathBuf>,
    pub no_gapps: bool,
    pub adb: Option<PathBuf>,
    pub fastboot: Option<PathBuf>,
    pub serial: Option<String>,
    pub pause_at_end: bool,
    pub test: bool,
    pub allow_untested: bool,
}

/// What the command line asks for.
#[derive(Clone, Debug, PartialEq)]
pub enum Parsed {
    Run(Box<Args>),
    Help,
    Version,
}

const USAGE: &str = "usage: installer [-h] [--version] [--lang {en,it}] [--device {bandit,martini}] [--work WORK] [--text]
                 [--mode {clean,full,update}] [--action ACTION] [--no-elevate] [--allow-untested] [--rom ROM]
                 [--rom-sha256 ROM_SHA256] [--gapps GAPPS | --no-gapps] [--twrp TWRP]
                 [--phase2-recovery PHASE2_RECOVERY]
                 [--adb ADB] [--fastboot FASTBOOT] [--serial SERIAL]";

pub fn help() -> String {
    let actions: Vec<&str> = {
        let mut names: Vec<&str> = steps::ACTIONS.iter().map(|(name, _)| *name).collect();
        names.sort();
        names
    };
    format!(
        "{USAGE}

Android installer for the Nokia Lumia 1520 (bandit) and 930 (martini)

options:
  -h, --help            show this help message and exit
  --version             show the version and exit
  --lang {{en,it}}        interface language (default: English, or the one chosen in the settings)
  --device {{bandit,martini}}
                        phone: bandit (Lumia 1520) or martini (Lumia 930); default: the last one chosen,
                        else bandit
  --work WORK           folder for backups, logs and progress (default: work/ next to the installer)
  --text                terminal interface instead of the app window
  --mode {{clean,full,update}}
                        start this install mode without the menu (full, clean, update)
  --action ACTION       with --text: run one task and exit ({})
  --no-elevate          do not ask for administrator/root rights
  --allow-untested      for testers: also offer the modes still locked for the phone (the Full mode of
                        the Lumia 930, which has not run end to end on one yet)
  --rom ROM             ROM zip (default: the lineage-*-<codename>.zip in rom/)
  --rom-sha256 ROM_SHA256
                        expected SHA-256 of the ROM zip (default: SHA256SUMS next to it)
  --gapps GAPPS         Google apps zip to install after the ROM (its Android, 32-bit ARM); default: the
                        Full and Clean modes ask, and offer the zip in gapps/ or a download
  --no-gapps            install without Google apps and without asking about them
  --twrp TWRP           TWRP image (default: the phone's one in twrp/); its SHA-256 must be in
                        checksums.sha256
  --phase2-recovery PHASE2_RECOVERY
                        recovery image for phase 2 instead of the TWRP (advanced)
  --adb ADB             adb executable to use
  --fastboot FASTBOOT   fastboot executable to use
  --serial SERIAL       use only the phone with this adb/fastboot serial (also ANDROID_SERIAL)
",
        actions.join(", ")
    )
}

pub fn parse_args(argv: &[String]) -> std::result::Result<Parsed, String> {
    let mut args = Args::default();
    let mut rest = argv.iter();
    while let Some(arg) = rest.next() {
        let (name, mut inline) = match arg.split_once('=') {
            Some((name, value)) if name.starts_with("--") => (name, Some(value.to_string())),
            _ => (arg.as_str(), None),
        };
        let mut value = |choices: &[&str]| -> std::result::Result<String, String> {
            let Some(value) = inline.take().or_else(|| rest.next().cloned()) else {
                return Err(format!("argument {name}: expected one argument"));
            };
            if !choices.is_empty() && !choices.contains(&value.as_str()) {
                let listed: Vec<String> = choices.iter().map(|c| format!("'{c}'")).collect();
                return Err(format!("argument {name}: invalid choice: '{value}' (choose from {})", listed.join(", ")));
            }
            Ok(value)
        };
        let codenames: Vec<&str> = devices::DEVICES.iter().map(|d| d.codename).collect();
        let actions: Vec<&str> = steps::ACTIONS.iter().map(|(name, _)| *name).collect();
        match name {
            "-h" | "--help" => return Ok(Parsed::Help),
            "--version" => return Ok(Parsed::Version),
            "--lang" => args.lang = Some(value(&["en", "it"])?),
            "--device" => args.device = Some(value(&codenames)?),
            "--work" => args.work = Some(value(&[])?.into()),
            "--mode" => args.mode = Some(value(&["clean", "full", "update"])?),
            "--action" => args.action = Some(value(&actions)?),
            "--rom" => args.rom = Some(value(&[])?.into()),
            "--rom-sha256" => args.rom_sha256 = Some(value(&[])?),
            "--gapps" => args.gapps = Some(value(&[])?.into()),
            "--twrp" => args.twrp = Some(value(&[])?.into()),
            "--phase2-recovery" => args.phase2_recovery = Some(value(&[])?.into()),
            "--adb" => args.adb = Some(value(&[])?.into()),
            "--fastboot" => args.fastboot = Some(value(&[])?.into()),
            "--serial" => args.serial = Some(value(&[])?),
            // of the web page the installer had before its own window: accepted, nothing to do
            "--port" => drop(value(&[])?),
            "--text" | "--no-elevate" | "--pause-at-end" | "--test" | "--no-browser" | "--allow-untested" | "--no-gapps"
                if inline.is_some() =>
            {
                return Err(format!("argument {name}: ignored explicit argument"))
            }
            "--text" => args.text = true,
            "--no-elevate" => args.no_elevate = true,
            "--pause-at-end" => args.pause_at_end = true,
            "--test" => args.test = true,
            "--allow-untested" => args.allow_untested = true,
            "--no-gapps" => args.no_gapps = true,
            "--no-browser" => {}
            other => return Err(format!("unrecognized arguments: {other}")),
        }
    }
    if args.no_gapps && args.gapps.is_some() {
        return Err("argument --no-gapps: not allowed with argument --gapps".to_string());
    }
    Ok(Parsed::Run(Box::new(args)))
}

// ---------------------------------------------------------------------------
// the session
// ---------------------------------------------------------------------------

/// The folder with payload/, rom/, twrp/, tools/ and work/: BANDIT_ROOT, else where the program is.
pub fn find_root() -> PathBuf {
    if let Some(root) = std::env::var_os("BANDIT_ROOT").filter(|r| !r.is_empty()) {
        let root = PathBuf::from(root);
        return std::path::absolute(&root).unwrap_or(root);
    }
    let has_kit = |dir: &Path| dir.join("payload").join("payload.json").is_file();
    if let Some(exe_dir) = std::env::current_exe().ok().and_then(|exe| exe.parent().map(Path::to_path_buf)) {
        if let Some(found) = exe_dir.ancestors().find(|dir| has_kit(dir)) {
            return found.to_path_buf();
        }
        if !std::env::current_dir().is_ok_and(|cwd| has_kit(&cwd)) {
            return exe_dir;
        }
    }
    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

/// Everything one run of the installer works with, whatever the front end.
pub struct Session {
    pub root: PathBuf,
    pub work: PathBuf,
    pub logfile: PathBuf,
    pub system: Arc<dyn System>,
    pub phone: Arc<Phone>,
    pub poller: Poller,
    pub state: Arc<State>,
    pub kit: Arc<Kit>,
    pub opts: Opts,
}

impl Session {
    pub fn new(args: &Args, root: &Path, system: Arc<dyn System>) -> Result<Session> {
        let work = args.work.clone().unwrap_or_else(|| root.join("work"));
        let work = std::path::absolute(&work).unwrap_or(work);
        let logs = work.join("logs");
        std::fs::create_dir_all(&logs).map_err(crate::core::io_at(&logs))?;
        let logfile = logs.join(format!("session-{}.log", util::stamp()));
        let state = Arc::new(State::load(&work.join("state.json")));
        if args.lang.is_none() {
            if let Some(lang) = state.setting("lang").filter(|l| l == "en" || l == "it") {
                i18n::set_lang(&lang);
            }
        }
        if let Some(device) = &args.device {
            state.set_setting("device", device);
        }
        let kit = Arc::new(Kit::load(&root.join("payload"))?);
        let exe = |path: &Option<PathBuf>| path.as_deref().map(given_path);
        let phone = Arc::new(Phone::new(system.clone(), exe(&args.adb), exe(&args.fastboot), args.serial.clone()));
        let opts = Opts {
            device: None,
            rom: args.rom.clone(),
            rom_sha256: args.rom_sha256.clone(),
            twrp: args.twrp.clone(),
            phase2_recovery: args.phase2_recovery.clone(),
            gapps: args.gapps.clone(),
            no_gapps: args.no_gapps,
        };
        let poller = Poller::new(phone.clone(), if sysdeps::IS_WINDOWS { 3.0 } else { 1.5 });
        Ok(Session { root: root.to_path_buf(), work, logfile, system, phone, poller, state, kit, opts })
    }

    /// What a task works with; the commands sent to the phone go to the log of `ui`.
    pub fn ctx(&self, ui: Arc<dyn Ui>) -> Result<Ctx> {
        let log = ui.clone();
        self.phone.set_log(Some(Arc::new(move |text: &str| log.detail(text))));
        Ctx::new(&self.root, &self.work, self.system.clone(), self.phone.clone(), self.state.clone(), &self.kit, ui, self.opts.clone())
    }
}

/// The advanced tools, in the order of the menu: (action, title).
pub fn tool_names() -> Vec<(&'static str, &'static str)> {
    vec![
        ("backup", "Backup"),
        ("firmware", "Firmware"),
        ("chain", L!("Catena di avvio", "Boot chain")),
        ("verify", L!("Verifica lk1st", "Check lk1st")),
        ("phase2", L!("Partizioni Android (fase 2)", "Android partitions (phase 2)")),
        ("boot", L!("Avvio in RAM", "Boot in RAM")),
        ("ramoops", L!("Log del boot precedente", "Previous boot log")),
        ("flash", L!("Scrivi partizione", "Write partition")),
        ("restore", L!("Ripristino EFIESP", "Restore EFIESP")),
        ("diag", L!("Diagnostica", "Diagnostics")),
        ("tools", L!("Strumenti", "Tools")),
    ]
}

fn pick<T: Copy>(ui: &dyn Ui, title: &str, body: &str, options: &[(T, Choice)]) -> Result<Option<T>> {
    let shown: Vec<Choice> = options.iter().map(|(_, c)| c.clone()).collect();
    Ok(ui.choose(title, body, &shown)?.and_then(|i| options.get(i)).map(|(key, _)| *key))
}

fn run_text(args: &Args, session: &Session) -> Result<i32> {
    let ui: Arc<dyn Ui> = Arc::new(TextUi::new(Some(session.logfile.clone())));
    let mut ctx = session.ctx(ui.clone())?;
    let once = args.mode.clone().or_else(|| args.action.clone());
    if once.is_none() && args.device.is_none() {
        choose_device_text(&*ui, session)?;
        ctx = session.ctx(ui.clone())?;
    }
    loop {
        let action = match &once {
            Some(action) => action.clone(),
            None => {
                let dev = ctx.device;
                let mode = session.phone.snapshot().text();
                let mut options = steps::mode_options(dev);
                options.push((
                    "advanced",
                    Choice::new(
                        L!("Strumenti avanzati", "Advanced tools"),
                        L!("i singoli passi, prove con lk1st, ripristino", "single steps, lk1st tests, restore"),
                    ),
                ));
                options.push(("device", Choice::new(L!("Cambia telefono", "Change phone"), dev.title())));
                match pick(&*ui, &format!("{} — Android", dev.name), &Lf!("Stato: {mode}", "Mode: {mode}"), &options)? {
                    None => return Ok(0),
                    Some("device") => {
                        choose_device_text(&*ui, session)?;
                        ctx = session.ctx(ui.clone())?;
                        continue;
                    }
                    Some("advanced") => {
                        let tools: Vec<(&str, Choice)> =
                            tool_names().into_iter().map(|(key, title)| (key, Choice::new(title, ""))).collect();
                        match pick(&*ui, L!("Strumenti avanzati", "Advanced tools"), "", &tools)? {
                            Some(tool) => tool.to_string(),
                            None => continue,
                        }
                    }
                    Some(mode) => mode.to_string(),
                }
            }
        };
        let Some(run) = steps::action(&action) else { return Ok(2) };
        let failed = match run(&mut ctx) {
            Ok(()) => false,
            Err(Error::Cancelled) => {
                ui.warn(L!("Annullato.", "Cancelled."));
                true
            }
            Err(e) => {
                ui.error(&e.to_string());
                true
            }
        };
        if interrupted() {
            return Ok(130);
        }
        if once.is_some() {
            return Ok(if failed { 1 } else { 0 });
        }
    }
}

fn run(args: &Args, root: &Path, system: Arc<dyn System>) -> i32 {
    let session = match Session::new(args, root, system.clone()) {
        Ok(session) => Arc::new(session),
        Err(e) => {
            eprintln!("{e}");
            return 1;
        }
    };
    let result = if args.text {
        run_text(args, &session)
    } else {
        match crate::gui::run(session.clone(), args.mode.clone()) {
            Ok(code) => Ok(code),
            Err(why) => {
                // no window on this system: the same installer in the terminal
                eprintln!(
                    "{}",
                    Lf!("Nessuna finestra ({why}): si continua nel terminale.", "No window ({why}): going on in the terminal.")
                );
                run_text(args, &session)
            }
        }
    };
    system.give_back(&session.work);
    match result {
        Ok(code) => code,
        Err(Error::Cancelled) => {
            if interrupted() {
                130
            } else {
                1
            }
        }
        Err(e) => {
            eprintln!("{e}");
            1
        }
    }
}

/// Runs the installer with these arguments (without the program name); the exit code.
pub fn main(argv: &[String]) -> i32 {
    let args = match parse_args(argv) {
        Ok(Parsed::Run(args)) => *args,
        Ok(Parsed::Help) => {
            print!("{}", help());
            return 0;
        }
        Ok(Parsed::Version) => {
            println!("lumia-installer {VERSION}");
            return 0;
        }
        Err(e) => {
            eprintln!("{USAGE}\ninstaller: error: {e}");
            return 2;
        }
    };
    i18n::set_lang(args.lang.as_deref().unwrap_or_else(|| i18n::detect()));
    crate::devices::allow_untested(args.allow_untested);
    if !args.text {
        crate::gui::prepare();
    }
    watch_interrupts();
    #[cfg(windows)]
    sysdeps::windows::keep_std_handles_private();
    let root = find_root();
    let system = sysdeps::get_system(&root, args.test);
    if !args.no_elevate && !system.is_admin() {
        println!(
            "{}",
            L!(
                "Servono i permessi di amministratore per leggere e scrivere il telefono…",
                "Administrator rights are needed to read and write the phone…"
            )
        );
        let mut again: Vec<String> = argv.to_vec();
        if cfg!(windows) && args.text && !args.pause_at_end {
            again.push("--pause-at-end".into()); // the new console window closes with the installer
        }
        let e = system.elevate(&again, !args.text);
        println!("{e}");
        println!(
            "{}",
            L!(
                "Continuo senza: backup e installazione non saranno disponibili.",
                "Going on without them: backup and install will not be available."
            )
        );
    }
    let code = run(&args, &root, system);
    if args.pause_at_end && std::io::stdin().is_terminal() {
        say(L!("Premi Invio per chiudere.", "Press Enter to close."));
        let _ = std::io::stdin().lock().read_line(&mut String::new());
    }
    code
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(line: &str) -> std::result::Result<Parsed, String> {
        parse_args(&line.split_whitespace().map(str::to_string).collect::<Vec<_>>())
    }

    #[test]
    fn arguments_are_read_as_before() {
        let Ok(Parsed::Run(a)) =
            parse("--text --lang it --device=martini --mode update --rom x.zip --rom-sha256 abc --no-elevate --serial S1 --test")
        else {
            panic!()
        };
        assert!(a.text && a.no_elevate && a.test && !a.pause_at_end && !a.allow_untested);
        assert!(matches!(parse("--allow-untested"), Ok(Parsed::Run(a)) if a.allow_untested));
        assert!(parse("--allow-untested=1").is_err());
        assert_eq!(
            (a.lang.as_deref(), a.device.as_deref(), a.mode.as_deref(), a.serial.as_deref()),
            (Some("it"), Some("martini"), Some("update"), Some("S1"))
        );
        assert_eq!((a.rom, a.rom_sha256), (Some(PathBuf::from("x.zip")), Some("abc".to_string())));
        assert_eq!(parse(""), Ok(Parsed::Run(Box::default())));
        assert_eq!(parse("--no-browser --port 8080"), Ok(Parsed::Run(Box::default())));
        assert_eq!(parse("-h"), Ok(Parsed::Help));
        assert_eq!(parse("--version"), Ok(Parsed::Version));
        assert_eq!(parse("--lang fr").unwrap_err(), "argument --lang: invalid choice: 'fr' (choose from 'en', 'it')");
        assert_eq!(parse("--mode").unwrap_err(), "argument --mode: expected one argument");
        assert_eq!(parse("--action nothing").unwrap_err().split(" (").next(), Some("argument --action: invalid choice: 'nothing'"));
        assert_eq!(parse("--frobnicate").unwrap_err(), "unrecognized arguments: --frobnicate");
        assert!(matches!(parse("--action wizard"), Ok(Parsed::Run(a)) if a.action.as_deref() == Some("wizard")));
        assert!(help().contains("--phase2-recovery") && help().contains("backup, boot, chain"));
        assert!(matches!(parse("--gapps g.zip"), Ok(Parsed::Run(a)) if a.gapps == Some(PathBuf::from("g.zip")) && !a.no_gapps));
        assert!(matches!(parse("--no-gapps"), Ok(Parsed::Run(a)) if a.no_gapps && a.gapps.is_none()));
        assert_eq!(parse("--no-gapps --gapps g.zip").unwrap_err(), "argument --no-gapps: not allowed with argument --gapps");
        assert!(parse("--no-gapps=1").is_err() && help().contains("--no-gapps"));
    }

    #[test]
    fn the_terminal_asks_and_reads_answers() {
        let answers = "erase\nERASE\n\n2\n7\n1\n\nn\n12\nboot.img\n";
        let ui = TextUi::with_input(None, Box::new(std::io::Cursor::new(answers.as_bytes().to_vec())), false);
        // the word in lower case is asked for again
        assert_eq!(ui.confirm("Erase?", "All of it.", "erase", Some("cancel"), Some("ERASE"), true), Ok(true));
        assert_eq!(ui.confirm("Go on?", "", "continue", None, None, false), Ok(false));
        let options = [Choice::new("a", ""), Choice::new("b", "second").disabled(true), Choice::new("c", "")];
        assert_eq!(ui.choose("Which?", "", &options), Ok(None), "a disabled choice, then a number out of range");
        assert_eq!(ui.choose("Which?", "", &options), Ok(Some(0)));
        let fields = [
            Field::new("keep", FieldKind::Toggle(true), "Keep", ""),
            Field::new("menu", FieldKind::Toggle(true), "Menu", ""),
            Field::new("wait", FieldKind::Number(0), "Wait", ""),
            Field::new("path", FieldKind::Text(String::new()), "Path", ""),
            Field::new("fixed", FieldKind::Toggle(true), "Fixed", "").disabled(true),
        ];
        let r = ui.form("Options", "", &fields, "next").unwrap().unwrap();
        assert_eq!(
            (r.flag("keep"), r.flag("menu"), r.number("wait"), r.text("path").as_str(), r.flag("fixed")),
            (true, false, 12, "boot.img", true)
        );
        // the end of the input is a cancel
        assert_eq!(ui.confirm("More?", "", "yes", None, None, false), Err(Error::Cancelled));
    }

    #[test]
    fn phones_are_listed_with_their_models() {
        let options = device_options("martini");
        assert_eq!(options.iter().map(|(code, _)| *code).collect::<Vec<_>>(), ["bandit", "martini"]);
        assert!(options[1].1.title.ends_with("✓") && !options[0].1.title.ends_with("✓"));
        assert!(options[0].1.sub.starts_with("RM-937"));
        assert_eq!(tool_names().len(), 11);
        assert!(tool_names().iter().all(|(key, _)| steps::action(key).is_some()));
    }
}
