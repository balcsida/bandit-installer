//! What mode the phone is in, and fastboot/adb.
//!
//! The mode comes from the USB ids (cheap, works without drivers) and, for
//! fastboot and adb, from the tools themselves.

use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use crate::sysdeps::{self, System, UsbDevice};
use crate::util;

/// (vid, pid) -> mode
pub const USB_MODES: [(&str, &str, &str); 9] = [
    ("045e", "9006", "mass"),     // WPinternals mass storage ("Phone MMC Stor")
    ("0421", "0714", "bootmgr"),  // Windows Phone boot manager starting
    ("0421", "066e", "flash"),    // UEFI flash mode (volume up)
    ("0421", "0661", "windows"),  // Windows Phone running
    ("0421", "06fc", "windows"),  // Windows Phone running (Lumia 930 RM-1045, MTP)
    ("045e", "0a00", "windows"),  // Windows 10 Mobile running (Microsoft Lumia, MTP)
    ("18d1", "d00d", "fastboot"), // lk1st / any fastboot
    ("18d1", "d00e", "k1"),       // K1 test kernel (CDC-ACM serial)
    ("05c6", "9008", "edl"),      // Qualcomm emergency download
];

pub fn usb_mode(vid: &str, pid: &str) -> Option<&'static str> {
    USB_MODES.iter().find(|(v, p, _)| *v == vid && *p == pid).map(|(_, _, mode)| *mode)
}

pub fn mode_text(mode: &str) -> String {
    match mode {
        "none" => L!("non collegato", "not connected"),
        "mass" => "mass storage (WPinternals)",
        "bootmgr" => L!("boot manager di Windows Phone", "Windows Phone boot manager"),
        "flash" => L!("modalità flash (volume su)", "flash mode (volume up)"),
        "windows" => L!("Windows Phone avviato", "Windows Phone running"),
        "fastboot" => "fastboot",
        "k1" => L!("kernel di prova K1 (seriale USB)", "K1 test kernel (USB serial)"),
        "edl" => L!("Qualcomm 9008 (emergenza)", "Qualcomm 9008 (emergency)"),
        "adb" => "Android (adb)",
        "recovery" => "recovery (adb)",
        "sideload" => "recovery, sideload",
        "unauthorized" => L!("Android, adb non autorizzato", "Android, adb not authorised"),
        "android" => L!("Android (senza adb)", "Android (no adb)"),
        other => other,
    }
    .to_string()
}

#[derive(Clone, Debug)]
pub struct Snapshot {
    pub mode: &'static str,
    pub detail: String,
    pub usb: Vec<UsbDevice>,
    /// e.g. Windows driver missing
    pub problem: String,
    pub when: f64,
}

impl Snapshot {
    pub fn new(mode: &'static str, detail: impl Into<String>, usb: Vec<UsbDevice>, problem: impl Into<String>) -> Snapshot {
        Snapshot { mode, detail: detail.into(), usb, problem: problem.into(), when: util::unix_time() }
    }

    pub fn none() -> Snapshot {
        Snapshot::new("none", "", Vec::new(), "")
    }

    pub fn text(&self) -> String {
        let mut t = mode_text(self.mode);
        if !self.detail.is_empty() {
            t.push_str(&format!(" — {}", self.detail));
        }
        t
    }
}

pub type Log = Arc<dyn Fn(&str) + Send + Sync>;

/// adb before 1.0.39 (platform-tools 26, 2017) breaks on TWRP: no shell protocol, "uid error: closed"
pub const MIN_ADB: (u32, u32, u32) = (1, 0, 39);

/// adb printed one of these without reaching the phone: the command never ran there
const NOT_REACHED: [&str; 3] = ["no devices/emulators found", "device offline", "device still connecting"];

const REMOTE_READ: &str = ".lumia-read";

/// (1, 0, 41) from what `adb version` prints.
pub fn parse_adb_version(text: &str) -> Option<(u32, u32, u32)> {
    let rest = &text[text.find("Android Debug Bridge version ")? + "Android Debug Bridge version ".len()..];
    let mut numbers = rest.split(|c: char| !c.is_ascii_digit() && c != '.').next()?.split('.').map(|n| n.parse::<u32>().ok());
    Some((numbers.next()??, numbers.next()??, numbers.next()??))
}

/// The pieces of `buf` that end with \r or \n (not blank, trimmed); `buf` keeps what follows the last one.
fn take_pieces(buf: &mut String) -> Vec<String> {
    let Some(end) = buf.rfind(['\r', '\n']) else { return Vec::new() };
    let rest = buf.split_off(end + 1);
    let pieces = buf.split(['\r', '\n']).map(str::trim).filter(|p| !p.is_empty()).map(str::to_string).collect();
    *buf = rest;
    pieces
}

/// The last `n` characters of a text.
fn tail(text: &str, n: usize) -> &str {
    let count = text.chars().count();
    match text.char_indices().nth(count.saturating_sub(n)) {
        Some((i, _)) => &text[i..],
        None => "",
    }
}

/// fastboot and adb. With a serial (--serial or ANDROID_SERIAL) only that device is used.
pub struct Phone {
    pub system: Arc<dyn System>,
    log: Mutex<Option<Log>>,
    pub adb_override: Option<PathBuf>,
    pub fastboot_override: Option<PathBuf>,
    pub serial: Option<String>,
    pub scan_usb: bool,
    tools: Mutex<(Option<PathBuf>, Option<PathBuf>)>,
}

impl Phone {
    pub fn new(system: Arc<dyn System>, adb: Option<PathBuf>, fastboot: Option<PathBuf>, serial: Option<String>) -> Phone {
        let env = |key: &str| std::env::var(key).ok().filter(|v| !v.is_empty());
        let phone = Phone {
            system,
            log: Mutex::new(None),
            adb_override: adb,
            fastboot_override: fastboot,
            serial: serial.filter(|s| !s.is_empty()).or_else(|| env("ANDROID_SERIAL")),
            scan_usb: env("BANDIT_NO_USB_SCAN").is_none(),
            tools: Mutex::new((None, None)),
        };
        phone.refresh_tools();
        phone
    }

    /// Where the lines about the commands that ran go.
    pub fn set_log(&self, log: Option<Log>) {
        *self.log.lock().unwrap() = log;
    }

    /// A line for the log of this run.
    pub fn log(&self, text: &str) {
        let log = self.log.lock().unwrap().clone();
        if let Some(log) = log {
            log(text);
        }
    }

    pub fn refresh_tools(&self) {
        let fastboot = self.fastboot_override.clone().or_else(|| self.system.find_tool("fastboot"));
        let adb = self.adb_override.clone().or_else(|| self.system.find_tool("adb"));
        *self.tools.lock().unwrap() = (fastboot, adb);
    }

    pub fn fastboot_exe(&self) -> Option<PathBuf> {
        self.tools.lock().unwrap().0.clone()
    }

    pub fn adb_exe(&self) -> Option<PathBuf> {
        self.tools.lock().unwrap().1.clone()
    }

    fn command_of(&self, exe: &Path, args: &[&str]) -> Vec<std::ffi::OsString> {
        let mut cmd = vec![exe.as_os_str().to_os_string()];
        if let Some(serial) = self.serial.as_ref().filter(|_| args.first() != Some(&"devices")) {
            cmd.push("-s".into());
            cmd.push(serial.into());
        }
        cmd.extend(args.iter().map(|a| a.into()));
        cmd
    }

    // tools -----------------------------------------------------------------
    pub fn fastboot(&self, args: &[&str], timeout: f64) -> (i32, String) {
        self.fastboot_opt(args, timeout, false)
    }

    pub fn fastboot_opt(&self, args: &[&str], timeout: f64, quiet: bool) -> (i32, String) {
        let Some(exe) = self.fastboot_exe() else { return (127, "fastboot not found".into()) };
        // empty stdin: never a terminal, so nothing on the phone side waits for a key
        let (rc, out) = sysdeps::run(&self.command_of(&exe, args), Some(timeout));
        if !quiet {
            self.log(&format!("$ fastboot {}  (rc={rc})\n{}", args.join(" "), out.trim_end()));
        }
        (rc, out)
    }

    pub fn adb(&self, args: &[&str], timeout: f64) -> (i32, String) {
        self.adb_opt(args, timeout, false, true)
    }

    pub fn adb_quiet(&self, args: &[&str], timeout: f64) -> (i32, String) {
        self.adb_opt(args, timeout, true, true)
    }

    pub fn adb_opt(&self, args: &[&str], timeout: f64, quiet: bool, retry: bool) -> (i32, String) {
        let Some(exe) = self.adb_exe() else { return (127, "adb not found".into()) };
        let cmd = self.command_of(&exe, args);
        let (mut rc, mut out) = sysdeps::run(&cmd, Some(timeout));
        let mut tries = if retry { 3 } else { 0 };
        while rc != 0 && tries > 0 && self.retry_after_drop(&exe, args, &out, timeout) {
            tries -= 1;
            (rc, out) = sysdeps::run(&cmd, Some(timeout));
        }
        if !quiet {
            self.log(&format!("$ adb {}  (rc={rc})\n{}", args.join(" "), out.trim_end()));
        }
        (rc, out)
    }

    /// True when adb lost the phone before sending the command and the phone is back.
    ///
    /// A recovery switches its USB configuration a few seconds after it starts (TWRP turns
    /// on MTP), and adb loses the phone for about a second. The command did not run, so it
    /// is safe to send it again once the phone is back.
    fn retry_after_drop(&self, exe: &Path, args: &[&str], out: &str, timeout: f64) -> bool {
        let first = args.first().copied().unwrap_or("");
        if ["devices", "get-state", "kill-server", "start-server"].contains(&first)
            || first.starts_with("wait-for")
            || !NOT_REACHED.iter().any(|s| out.contains(s))
        {
            return false;
        }
        self.log(&format!("adb lost the phone ({}): waiting for it and trying once more", tail(out.trim(), 80)));
        let (rc, _) = sysdeps::run(&self.command_of(exe, &["wait-for-any"]), Some(timeout.min(45.0)));
        std::thread::sleep(Duration::from_secs(3)); // the link may drop once more right after coming back
        rc == 0
    }

    /// Runs adb and returns (rc, stdout bytes): for exec-out reads of partitions.
    pub fn adb_bytes(&self, args: &[&str], timeout: f64) -> (i32, Vec<u8>) {
        let Some(exe) = self.adb_exe() else { return (127, Vec::new()) };
        if sysdeps::IS_WINDOWS && args.len() == 2 && args[0] == "exec-out" {
            return self.read_via_pull(args[1], timeout);
        }
        let cmd = self.command_of(&exe, args);
        let (mut rc, mut out, mut err) = sysdeps::run_split(&cmd, Some(timeout));
        let mut tries = 3;
        while rc != 0 && rc != 124 && tries > 0 && self.retry_after_drop(&exe, args, &String::from_utf8_lossy(&err), timeout) {
            tries -= 1;
            (rc, out, err) = sysdeps::run_split(&cmd, Some(timeout));
        }
        if rc == 124 {
            return (124, Vec::new());
        }
        if rc != 0 {
            self.log(&format!("$ adb {}  (rc={rc})\n{}", args.join(" "), String::from_utf8_lossy(&err).trim_end()));
        }
        (rc, out)
    }

    /// Windows: the command writes a file on the phone and adb pull fetches it.
    ///
    /// Older adb builds on Windows turn LF into CRLF on exec-out, so a binary read
    /// (a GPT, the DPP) arrives a few bytes longer; adb pull is binary safe in every
    /// version. The file goes to /tmp (the recovery) or /data/local/tmp. cmd must
    /// redirect its own stderr, as for exec-out.
    pub fn read_via_pull(&self, cmd: &str, timeout: f64) -> (i32, Vec<u8>) {
        let name = REMOTE_READ;
        let script = format!("d=/tmp; [ -d $d ] || d=/data/local/tmp; {cmd} > $d/{name}; echo lumia-read-rc=$? lumia-read-path=$d/{name}");
        let (rc, out) = self.adb_quiet(&["shell", &script], timeout);
        let found = out.find("lumia-read-rc=").and_then(|at| {
            let mut words = out[at..].split_whitespace();
            let code = words.next()?.strip_prefix("lumia-read-rc=")?.parse::<i32>().ok()?;
            let path = words.next()?.strip_prefix("lumia-read-path=")?.to_string();
            (!path.is_empty()).then_some((code, path))
        });
        let (code, remote) = match found {
            Some(found) if rc == 0 => found,
            _ => {
                self.log(&format!("$ adb shell {} > {name}  (rc={rc})\n{}", util::head(cmd, 80), out.trim_end()));
                return (if rc != 0 { rc } else { 1 }, Vec::new());
            }
        };
        let local = match util::temp_file("lumia-read-") {
            Ok(local) => local,
            Err(e) => {
                self.log(&format!("no temporary file for adb pull: {e}"));
                return (1, Vec::new());
            }
        };
        let (rc, out) = self.adb_quiet(&["pull", &remote, &local.to_string_lossy()], timeout);
        let result = if rc != 0 {
            self.log(&format!("$ adb pull {remote}  (rc={rc})\n{}", out.trim_end()));
            (rc, Vec::new())
        } else {
            match std::fs::read(&local) {
                Ok(data) => (code, data),
                Err(e) => {
                    self.log(&format!("{}: {e}", local.display()));
                    (1, Vec::new())
                }
            }
        };
        let _ = std::fs::remove_file(&local);
        self.adb_quiet(&["shell", &format!("rm -f {remote}")], 60.0);
        result
    }

    fn version_text(&self, exe: &Path, arg: &str) -> String {
        let (rc, text) = sysdeps::run(&[exe.as_os_str(), arg.as_ref()], Some(15.0));
        if rc == 0 {
            text
        } else {
            String::new()
        }
    }

    /// (1, 0, 41) from `adb version`, or None if it cannot be read.
    pub fn adb_version(&self) -> Option<(u32, u32, u32)> {
        parse_adb_version(&self.version_text(&self.adb_exe()?, "version"))
    }

    /// Names of the found tools that are too old to use (tools given on the command line are trusted).
    pub fn outdated_tools(&self) -> Vec<&'static str> {
        let mut old = Vec::new();
        if self.adb_exe().is_some() && self.adb_override.is_none() && self.adb_version().is_none_or(|v| v < MIN_ADB) {
            old.push("adb");
        }
        if let Some(exe) = self.fastboot_exe().filter(|_| self.fastboot_override.is_none()) {
            // fastboot learned --version together with the adb versions that work
            if !self.version_text(&exe, "--version").contains("fastboot version") {
                old.push("fastboot");
            }
        }
        old
    }

    /// First line of `adb version` and `fastboot --version`, for the log.
    pub fn tool_versions(&self) -> Vec<String> {
        let mut out = Vec::new();
        for (name, exe, arg) in [("adb", self.adb_exe(), "version"), ("fastboot", self.fastboot_exe(), "--version")] {
            let Some(exe) = exe else { continue };
            let (rc, text) = sysdeps::run(&[exe.as_os_str(), arg.as_ref()], Some(15.0));
            let first = text.trim().lines().next().filter(|_| rc == 0).unwrap_or("version unknown: probably very old");
            out.push(format!("{name}: {} ({first})", exe.display()));
        }
        out
    }

    /// Starts adb without waiting (twrp sideload blocks until adbd restarts).
    pub fn adb_background(&self, args: &[&str]) -> std::io::Result<Child> {
        self.log(&format!("$ adb {}  (background)", args.join(" ")));
        let exe = self.adb_exe().ok_or_else(|| std::io::Error::new(std::io::ErrorKind::NotFound, "adb not found"))?;
        let cmd = self.command_of(&exe, args);
        sysdeps::command(&cmd[0]).args(&cmd[1..]).stdout(Stdio::null()).stderr(Stdio::null()).spawn()
    }

    /// Runs adb, calling on_text(piece) for every line or \r-separated piece of its output.
    ///
    /// Returns (rc, whole output). rc 124 on timeout (the process is killed).
    pub fn adb_stream(&self, args: &[&str], on_text: &mut dyn FnMut(&str), timeout: f64) -> (i32, String) {
        use std::io::Read;
        let Some(exe) = self.adb_exe() else { return (127, "adb not found".into()) };
        let cmd = self.command_of(&exe, args);
        let shown = args.join(" ");
        let started = std::io::pipe().and_then(|(reader, writer)| {
            let mut c = sysdeps::command(&cmd[0]);
            c.args(&cmd[1..]).stdout(writer.try_clone()?).stderr(writer);
            Ok((reader, c.spawn()?))
        });
        let (mut reader, mut child) = match started {
            Ok(started) => started,
            Err(e) => {
                self.log(&format!("$ adb {shown}  (not started)\n{e}"));
                return (127, e.to_string());
            }
        };
        let (tx, rx) = mpsc::channel::<Vec<u8>>();
        std::thread::spawn(move || {
            let mut chunk = [0u8; 4096];
            while let Ok(n) = reader.read(&mut chunk) {
                if n == 0 || tx.send(chunk[..n].to_vec()).is_err() {
                    break;
                }
            }
        });
        let deadline = Instant::now() + Duration::from_secs_f64(timeout);
        let (mut buf, mut out) = (String::new(), String::new());
        loop {
            match rx.recv_timeout(Duration::from_millis(500)) {
                Ok(bytes) => {
                    let text = String::from_utf8_lossy(&bytes);
                    out.push_str(&text);
                    buf.push_str(&text);
                    for piece in take_pieces(&mut buf) {
                        on_text(&piece);
                    }
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    if Instant::now() > deadline {
                        let _ = child.kill();
                        let _ = child.wait();
                        self.log(&format!("$ adb {shown}  (timeout)\n{}", out.trim_end()));
                        return (124, out);
                    }
                }
            }
        }
        if !buf.trim().is_empty() {
            on_text(buf.trim());
        }
        let rc = child.wait().map(sysdeps::exit_code).unwrap_or(-1);
        self.log(&format!("$ adb {shown}  (rc={rc})\n{}", out.trim_end()));
        (rc, out)
    }

    /// Starts the adb server outside our pipes, so it never holds them open (no-op if running).
    pub fn start_adb_server(&self) {
        let Some(exe) = self.adb_exe() else { return };
        if let Ok(mut child) = sysdeps::command(&exe).arg("start-server").stdout(Stdio::null()).stderr(Stdio::null()).spawn() {
            sysdeps::wait_child(&mut child, Some(60.0));
        }
    }

    pub fn fastboot_serials(&self) -> Vec<String> {
        let (_rc, out) = self.fastboot_opt(&["devices"], 10.0, true);
        let serials =
            out.lines().filter(|l| l.trim().ends_with("fastboot")).filter_map(|l| l.split_whitespace().next()).map(str::to_string);
        serials.filter(|s| self.serial.as_ref().is_none_or(|own| own == s)).collect()
    }

    /// [(serial, state)] as adb lists them (device, recovery, sideload, unauthorized…).
    pub fn adb_devices(&self) -> Vec<(String, String)> {
        let (_rc, out) = self.adb_quiet(&["devices"], 10.0);
        let mut found = Vec::new();
        for l in out.lines().skip(1) {
            let line = l.trim_start();
            if let Some((serial, state)) = line.split_once(char::is_whitespace) {
                if !state.trim().is_empty() && !l.starts_with('*') {
                    found.push((serial.to_string(), state.trim().to_string()));
                }
            }
        }
        found.into_iter().filter(|(s, _)| self.serial.as_ref().is_none_or(|own| own == s)).collect()
    }

    pub fn adb_states(&self) -> Vec<String> {
        self.adb_devices().into_iter().map(|(_, state)| state).collect()
    }

    pub fn getvar(&self, name: &str) -> Option<String> {
        let (_rc, out) = self.fastboot_opt(&["getvar", name], 15.0, true);
        let prefix = format!("{name}:");
        out.lines().find_map(|l| l.strip_prefix(&prefix)).map(|v| v.trim().to_string())
    }

    // mode ------------------------------------------------------------------
    pub fn snapshot(&self) -> Snapshot {
        self.snapshot_opt(true)
    }

    pub fn snapshot_opt(&self, use_tools: bool) -> Snapshot {
        let usb = if self.scan_usb { self.system.usb_devices() } else { Vec::new() };
        let mut names: Vec<&'static str> = Vec::new();
        let mut problem = String::new();
        for d in &usb {
            if let Some(mode) = usb_mode(&d.vid, &d.pid) {
                names.push(mode);
                if !d.status.is_empty() && d.status != "OK" && d.status != "Unknown" && sysdeps::IS_WINDOWS {
                    problem = Lf!(
                        "Windows segnala {s} per {id}: driver mancante?",
                        "Windows reports {s} for {id}: missing driver?",
                        s = d.status,
                        id = d.id()
                    );
                }
            }
        }
        if use_tools
            && (names.contains(&"fastboot") || names.is_empty())
            && self.fastboot_exe().is_some()
            && !self.fastboot_serials().is_empty()
        {
            let product = self.getvar("product").filter(|p| !p.is_empty()).unwrap_or_else(|| "?".into());
            return Snapshot::new("fastboot", product, usb, problem);
        }
        if use_tools && self.adb_exe().is_some() && !names.iter().any(|n| ["mass", "fastboot", "edl", "bootmgr", "flash"].contains(n)) {
            for state in self.adb_states() {
                match state.as_str() {
                    "device" => return Snapshot::new("adb", "", usb, problem),
                    "recovery" => return Snapshot::new("recovery", "", usb, problem),
                    "sideload" => return Snapshot::new("sideload", "", usb, problem),
                    "unauthorized" => return Snapshot::new("unauthorized", "", usb, problem),
                    _ => {}
                }
            }
        }
        for pref in ["edl", "mass", "fastboot", "k1", "flash", "bootmgr", "windows"] {
            if names.contains(&pref) {
                return Snapshot::new(pref, "", usb, problem);
            }
        }
        if usb.iter().any(|d| d.vid == "18d1") {
            return Snapshot::new("android", "", usb, problem);
        }
        Snapshot::new("none", "", usb, problem)
    }
}

/// Refreshes the phone mode in the background while menus wait for keys.
///
/// Paused during operations: a background `fastboot devices` must never run
/// while a transfer is in progress.
pub struct Poller {
    inner: Arc<Inner>,
}

struct Inner {
    phone: Arc<Phone>,
    interval: Duration,
    snap: Mutex<Snapshot>,
    version: AtomicU64,
    active: AtomicBool,
    busy: Mutex<()>,
    wake: (Mutex<bool>, Condvar),
}

impl Inner {
    fn store(&self, s: Snapshot, always: bool) {
        let mut snap = self.snap.lock().unwrap();
        if always || s.mode != snap.mode || s.detail != snap.detail || s.problem != snap.problem {
            self.version.fetch_add(1, Ordering::SeqCst);
        }
        *snap = s;
    }

    fn run(&self) {
        loop {
            {
                let (lock, cond) = &self.wake;
                let woken = lock.lock().unwrap();
                let (mut woken, _) = cond.wait_timeout_while(woken, self.interval, |w| !*w).unwrap();
                *woken = false;
            }
            let s = {
                let _busy = self.busy.lock().unwrap();
                if !self.active.load(Ordering::SeqCst) {
                    continue;
                }
                // never kill the UI thread
                let phone = self.phone.clone();
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || phone.snapshot()))
                    .unwrap_or_else(|_| Snapshot::new("none", "error", Vec::new(), ""))
            };
            self.store(s, false);
        }
    }
}

impl Poller {
    pub fn new(phone: Arc<Phone>, interval: f64) -> Poller {
        let inner = Arc::new(Inner {
            phone,
            interval: Duration::from_secs_f64(interval),
            snap: Mutex::new(Snapshot::none()),
            version: AtomicU64::new(0),
            active: AtomicBool::new(false),
            busy: Mutex::new(()),
            wake: (Mutex::new(false), Condvar::new()),
        });
        let worker = inner.clone();
        std::thread::spawn(move || worker.run());
        Poller { inner }
    }

    pub fn snap(&self) -> Snapshot {
        self.inner.snap.lock().unwrap().clone()
    }

    /// Goes up every time the mode, its detail or the problem changes.
    pub fn version(&self) -> u64 {
        self.inner.version.load(Ordering::SeqCst)
    }

    pub fn start(&self) {
        self.inner.active.store(true, Ordering::SeqCst);
        *self.inner.wake.0.lock().unwrap() = true;
        self.inner.wake.1.notify_all();
    }

    /// Stops polling and waits for a running poll to finish.
    pub fn stop(&self) {
        self.inner.active.store(false, Ordering::SeqCst);
        drop(self.inner.busy.lock().unwrap());
    }

    /// Fresh snapshot taken in the foreground.
    pub fn now(&self) -> Snapshot {
        self.stop();
        let s = self.inner.phone.snapshot();
        self.inner.store(s.clone(), true);
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adb_versions_are_read() {
        assert_eq!(parse_adb_version("Android Debug Bridge version 1.0.41\nVersion 35.0.2-12147458\n"), Some((1, 0, 41)));
        assert_eq!(parse_adb_version("Android Debug Bridge version 1.0.32\r\n"), Some((1, 0, 32)));
        assert!(parse_adb_version("Android Debug Bridge version 1.0.32").unwrap() < MIN_ADB);
        assert!(parse_adb_version("Android Debug Bridge version 1.0.39").unwrap() >= MIN_ADB);
        assert_eq!(parse_adb_version("Android Debug Bridge version 1.0"), None);
        assert_eq!(parse_adb_version("adb: not this"), None);
    }

    #[test]
    fn output_is_cut_at_line_ends_and_carriage_returns() {
        let mut buf = String::from("serving: 'rom.zip'  (~1%)\rserving: 'rom.zip'  (~2%)\r\n\n  Total xfer: 1.00x\nhalf a li");
        assert_eq!(take_pieces(&mut buf), ["serving: 'rom.zip'  (~1%)", "serving: 'rom.zip'  (~2%)", "Total xfer: 1.00x"]);
        assert_eq!(buf, "half a li");
        assert!(take_pieces(&mut buf).is_empty());
        buf.push_str("ne\n");
        assert_eq!(take_pieces(&mut buf), ["half a line"]);
        assert_eq!(buf, "");
        assert_eq!(tail("perché no", 4), "é no");
        assert_eq!(tail("ab", 80), "ab");
    }

    #[test]
    fn modes_have_names_in_both_languages() {
        assert_eq!(usb_mode("045e", "9006"), Some("mass"));
        assert_eq!(usb_mode("18d1", "d00d"), Some("fastboot"));
        assert_eq!(usb_mode("1234", "5678"), None);
        assert_eq!(mode_text("fastboot"), "fastboot");
        assert_eq!(mode_text("something else"), "something else");
        let mut s = Snapshot::none();
        assert!(!s.text().is_empty());
        s.mode = "fastboot";
        s.detail = "bandit".into();
        assert_eq!(s.text(), "fastboot — bandit");
    }
}
