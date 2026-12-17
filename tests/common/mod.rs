//! What the tests that run the real program share: folders, the program itself, disk images.
#![allow(dead_code)]

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use bandit_installer::core::{Answers, Choice, Field, Kind, Result, Ui, UiBase};
use bandit_installer::gpt;

pub const REPO: &str = env!("CARGO_MANIFEST_DIR");
pub const INSTALLER: &str = env!("CARGO_BIN_EXE_bandit-installer");
pub const FAKEPHONE: &str = env!("CARGO_BIN_EXE_fakephone");

/// An empty folder of its own for a group of tests, under target/tmp.
pub fn lab(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    if dir.exists() {
        std::fs::remove_dir_all(&dir).unwrap_or_else(|e| panic!("{}: {e}", dir.display()));
    }
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

pub fn sha(data: &[u8]) -> String {
    bandit_installer::util::sha256_hex(data)
}

pub fn readb(path: &Path) -> Vec<u8> {
    std::fs::read(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

pub fn readt(path: &Path) -> String {
    String::from_utf8_lossy(&readb(path)).into_owned()
}

pub fn copy_tree(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap_or_else(|e| panic!("{}: {e}", from.display())) {
        let entry = entry.unwrap();
        let dest = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_tree(&entry.path(), &dest);
        } else {
            std::fs::copy(entry.path(), &dest).unwrap();
        }
    }
}

/// True when every one of these programs is installed.
pub fn have(tools: &[&str]) -> bool {
    tools.iter().all(|t| bandit_installer::sysdeps::which(t).is_some())
}

/// The fake phone as `adb` and as `fastboot` in `dir`: (adb, fastboot).
pub fn fake_tools(dir: &Path) -> (PathBuf, PathBuf) {
    std::fs::create_dir_all(dir).unwrap();
    let exe = if cfg!(windows) { ".exe" } else { "" };
    let (adb, fastboot) = (dir.join(format!("adb{exe}")), dir.join(format!("fastboot{exe}")));
    for tool in [&adb, &fastboot] {
        std::fs::copy(FAKEPHONE, tool).unwrap_or_else(|e| panic!("{}: {e}", tool.display()));
    }
    (adb, fastboot)
}

pub fn read_gpt(img: &Path) -> gpt::Gpt {
    let mut f = std::fs::File::open(img).unwrap_or_else(|e| panic!("{}: {e}", img.display()));
    gpt::read_gpt(&mut f).unwrap()
}

/// The first `n` bytes of a partition of a disk image (all of it without `n`).
pub fn read_part(img: &Path, name: &str, n: Option<usize>) -> Vec<u8> {
    let mut f = std::fs::File::open(img).unwrap();
    let g = gpt::read_gpt(&mut f).unwrap();
    let p = g.by_name(name).unwrap_or_else(|| panic!("no partition {name} in {}", img.display()));
    gpt::read_at(&mut f, p.offset(), n.unwrap_or(p.size() as usize)).unwrap()
}

/// Runs a program with `stdin` typed in; (exit code, stdout followed by stderr).
pub fn run(cmd: &mut Command, stdin: &str, timeout_s: u64) -> (i32, String) {
    let mut child =
        cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap_or_else(|e| panic!("{cmd:?}: {e}"));
    let mut input = child.stdin.take().unwrap();
    let typed = stdin.to_string();
    let writer = std::thread::spawn(move || {
        let _ = input.write_all(typed.as_bytes());
    });
    let gather = |mut pipe: Box<dyn Read + Send>| {
        std::thread::spawn(move || {
            let mut data = Vec::new();
            let _ = pipe.read_to_end(&mut data);
            data
        })
    };
    let (out, err) = (gather(Box::new(child.stdout.take().unwrap())), gather(Box::new(child.stderr.take().unwrap())));
    let end = Instant::now() + Duration::from_secs(timeout_s);
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if Instant::now() > end {
            let _ = child.kill();
            let _ = child.wait();
            panic!("{cmd:?}: still running after {timeout_s} s");
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    let _ = writer.join();
    let mut text = String::from_utf8_lossy(&out.join().unwrap()).into_owned();
    text.push_str(&String::from_utf8_lossy(&err.join().unwrap()));
    (status.code().unwrap_or(-1), text)
}

/// The installer in terminal mode, in English, without asking for more rights.
pub fn installer(root: &Path, work: &Path) -> Command {
    let mut cmd = Command::new(INSTALLER);
    cmd.args(["--text", "--no-elevate", "--lang", "en", "--work"]).arg(work);
    cmd.env("BANDIT_ROOT", root).env("BANDIT_NO_USB_SCAN", "1");
    for key in ["ANDROID_SERIAL", "BANDIT_LANG", "LUMIA_TEST_DISK", "LUMIA_TEST_DIRS", "LUMIA_BCD_WRITER"] {
        cmd.env_remove(key);
    }
    cmd
}

/// A front end that answers yes and counts the questions. It dismisses a choice unless told what to pick.
pub struct QuietUi {
    base: UiBase,
    picked: std::sync::atomic::AtomicUsize,
    pub asked: std::sync::atomic::AtomicU32,
    pub said: std::sync::Mutex<Vec<String>>,
}

impl QuietUi {
    pub fn new() -> QuietUi {
        QuietUi { base: UiBase::new(None), picked: usize::MAX.into(), asked: Default::default(), said: Default::default() }
    }

    /// The option the next choices get; `usize::MAX` to dismiss them again.
    pub fn pick(&self, option: usize) {
        self.picked.store(option, std::sync::atomic::Ordering::SeqCst);
    }

    pub fn asked(&self) -> u32 {
        self.asked.load(std::sync::atomic::Ordering::SeqCst)
    }
}

impl Ui for QuietUi {
    fn base(&self) -> &UiBase {
        &self.base
    }

    fn emit(&self, _kind: Kind, text: &str) {
        self.said.lock().unwrap().push(text.to_string());
    }

    fn emit_block(&self, title: &str, _lines: &[String]) {
        self.said.lock().unwrap().push(title.to_string());
    }

    fn confirm(&self, _title: &str, _body: &str, _yes: &str, _no: Option<&str>, _word: Option<&str>, _danger: bool) -> Result<bool> {
        self.asked.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(true)
    }

    fn choose(&self, _title: &str, _body: &str, options: &[Choice]) -> Result<Option<usize>> {
        Ok(Some(self.picked.load(std::sync::atomic::Ordering::SeqCst)).filter(|i| *i < options.len()))
    }

    fn form(&self, _title: &str, _body: &str, _fields: &[Field], _submit: &str) -> Result<Option<Answers>> {
        Ok(None)
    }

    fn progress(&self, _label: &str, _done: u64, _total: Option<u64>) {}

    fn status(&self, _text: &str) {}
}
