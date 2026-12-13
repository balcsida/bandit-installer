//! Everything that differs between Linux, macOS and Windows.
//!
//! Linux: block devices, lsblk/sysfs, mount, sudo.
//! macOS: `/dev/rdiskN`, diskutil, ioreg, sudo.
//! Windows: `\\.\PhysicalDriveN`, PowerShell storage cmdlets, volume paths,
//! UAC elevation, bcdedit.
//!
//! The phone's partitions are always found by reading its GPT directly
//! (gpt.rs), so the partition names come from the phone, not from the OS.

use std::ffi::OsStr;
use std::fmt;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::gpt::{self, Gpt, Partition};

pub mod image;
#[cfg(all(unix, not(target_os = "macos")))]
pub mod linux;
#[cfg(target_os = "macos")]
pub mod macos;
#[cfg(any(target_os = "macos", test))]
pub mod mactext;
#[cfg(unix)]
pub mod unix;
#[cfg(windows)]
pub mod windows;

pub const IS_WINDOWS: bool = cfg!(windows);

pub fn platform_tools_url() -> &'static str {
    if IS_WINDOWS {
        "https://dl.google.com/android/repository/platform-tools-latest-windows.zip"
    } else if cfg!(target_os = "macos") {
        "https://dl.google.com/android/repository/platform-tools-latest-darwin.zip"
    } else {
        "https://dl.google.com/android/repository/platform-tools-latest-linux.zip"
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct SysError(pub String);

impl fmt::Display for SysError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for SysError {}

impl From<SysError> for crate::core::Error {
    fn from(e: SysError) -> Self {
        crate::core::Error::Abort(e.0)
    }
}

fn fail<T>(text: impl Into<String>) -> Result<T, SysError> {
    Err(SysError(text.into()))
}

#[derive(Clone, Debug)]
pub struct Disk {
    /// Linux /dev/sdb, macOS /dev/disk4, Windows disk number.
    pub ident: String,
    /// Path opened for raw reads.
    pub raw: PathBuf,
    pub size: u64,
    pub model: String,
    pub bus: String,
    pub note: String,
    pub gpt: Option<Gpt>,
    pub gpt_error: Option<String>,
}

impl Disk {
    pub fn new(
        ident: impl Into<String>,
        raw: impl Into<PathBuf>,
        size: u64,
        model: impl Into<String>,
        bus: impl Into<String>,
        note: impl Into<String>,
    ) -> Disk {
        Disk {
            ident: ident.into(),
            raw: raw.into(),
            size,
            model: model.into(),
            bus: bus.into(),
            note: note.into(),
            gpt: None,
            gpt_error: None,
        }
    }

    pub fn label(&self) -> String {
        let or = |s: &str| if s.is_empty() { "?".to_string() } else { s.to_string() };
        format!("{}  {:.1} GB  {} ({})", self.ident, self.size as f64 / 1e9, or(&self.model), or(&self.bus))
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct UsbDevice {
    pub vid: String,
    pub pid: String,
    pub name: String,
    pub status: String,
}

impl UsbDevice {
    pub fn new(vid: &str, pid: &str, name: &str, status: &str) -> UsbDevice {
        UsbDevice { vid: vid.to_lowercase(), pid: pid.to_lowercase(), name: name.to_string(), status: status.to_string() }
    }

    pub fn id(&self) -> String {
        format!("{}:{}", self.vid, self.pid)
    }
}

// ---------------------------------------------------------------------------
// running commands
// ---------------------------------------------------------------------------

/// A command with an empty standard input and, on Windows, no console window of its own.
pub fn command(exe: impl AsRef<OsStr>) -> Command {
    let mut c = Command::new(exe);
    c.stdin(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        c.creation_flags(CREATE_NO_WINDOW);
    }
    c
}

/// The exit code as a shell shows it: negative signal number when a signal ended the process.
pub fn exit_code(status: ExitStatus) -> i32 {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(signal) = status.signal() {
            return -signal;
        }
    }
    status.code().unwrap_or(-1)
}

pub fn command_line<S: AsRef<OsStr>>(cmd: &[S]) -> String {
    cmd.iter().map(|s| s.as_ref().to_string_lossy().into_owned()).collect::<Vec<_>>().join(" ")
}

/// Reads everything a process writes, on threads, so that it never blocks on a full pipe.
struct Gather {
    parts: Vec<mpsc::Receiver<Vec<u8>>>,
}

impl Gather {
    fn new(readers: Vec<Box<dyn Read + Send>>) -> Gather {
        let parts = readers
            .into_iter()
            .map(|mut reader| {
                let (tx, rx) = mpsc::channel();
                std::thread::spawn(move || {
                    let mut all = Vec::new();
                    let _ = reader.read_to_end(&mut all);
                    let _ = tx.send(all);
                });
                rx
            })
            .collect();
        Gather { parts }
    }

    /// What was read. A program left behind that keeps the pipe open (a daemon) is not waited for.
    fn finish(self) -> Vec<Vec<u8>> {
        self.parts.into_iter().map(|rx| rx.recv_timeout(Duration::from_secs(2)).unwrap_or_default()).collect()
    }
}

/// Waits for a process; `None` when `timeout` passes first (the process is then killed).
pub fn wait_child(child: &mut Child, timeout: Option<f64>) -> Option<i32> {
    let Some(timeout) = timeout else { return child.wait().ok().map(exit_code) };
    let end = Instant::now() + Duration::from_secs_f64(timeout.max(0.0));
    let mut nap = Duration::from_millis(1);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Some(exit_code(status)),
            Ok(None) => {}
            Err(_) => return Some(-1),
        }
        if Instant::now() >= end {
            let _ = child.kill();
            let _ = child.wait();
            return None;
        }
        std::thread::sleep(nap);
        nap = (nap * 2).min(Duration::from_millis(20));
    }
}

/// Runs a command; returns (rc, stdout+stderr as text). 127 when it is not found, 124 on a timeout.
pub fn run<S: AsRef<OsStr>>(cmd: &[S], timeout: Option<f64>) -> (i32, String) {
    run_env(cmd, timeout, &[])
}

/// As [`run`], with more environment variables for the command.
pub fn run_env<S: AsRef<OsStr>>(cmd: &[S], timeout: Option<f64>, env: &[(&str, &str)]) -> (i32, String) {
    let name = cmd[0].as_ref().to_string_lossy().into_owned();
    let pipe = std::io::pipe().and_then(|(reader, writer)| Ok((reader, writer.try_clone()?, writer)));
    let (reader, out, err) = match pipe {
        Ok(pipe) => pipe,
        Err(e) => return (127, format!("{name}: {e}")),
    };
    let mut c = command(&cmd[0]);
    c.args(&cmd[1..]).stdout(out).stderr(err);
    for (key, value) in env {
        c.env(key, value);
    }
    let spawned = c.spawn();
    drop(c); // closes this process's copies of the write end
    let mut child = match spawned {
        Ok(child) => child,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return (127, format!("command not found: {name}")),
        Err(e) => return (127, format!("{name}: {e}")),
    };
    let gather = Gather::new(vec![Box::new(reader)]);
    let rc = wait_child(&mut child, timeout);
    let out = gather.finish().remove(0);
    (rc.unwrap_or(124), String::from_utf8_lossy(&out).into_owned())
}

/// As [`run`], failing when the command does.
pub fn run_check<S: AsRef<OsStr>>(cmd: &[S], timeout: Option<f64>) -> Result<String, SysError> {
    let (rc, out) = run(cmd, timeout);
    match rc {
        0 => Ok(out),
        127 if out.starts_with("command not found") => fail(out),
        124 => fail(format!("timeout: {}", command_line(cmd))),
        _ => fail(format!("{} failed ({rc}):\n{}", command_line(cmd), out.trim())),
    }
}

/// Runs a command; returns (rc, stdout, stderr) as bytes. 124 with nothing on a timeout.
pub fn run_split<S: AsRef<OsStr>>(cmd: &[S], timeout: Option<f64>) -> (i32, Vec<u8>, Vec<u8>) {
    let mut c = command(&cmd[0]);
    c.args(&cmd[1..]).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = match c.spawn() {
        Ok(child) => child,
        Err(e) => return (127, Vec::new(), format!("{}: {e}", cmd[0].as_ref().to_string_lossy()).into_bytes()),
    };
    let gather = Gather::new(vec![Box::new(child.stdout.take().unwrap()), Box::new(child.stderr.take().unwrap())]);
    match wait_child(&mut child, timeout) {
        Some(rc) => {
            let mut parts = gather.finish();
            let err = parts.pop().unwrap();
            (rc, parts.pop().unwrap(), err)
        }
        None => (124, Vec::new(), Vec::new()),
    }
}

/// The full path of a program found through PATH.
pub fn which(name: &str) -> Option<PathBuf> {
    let direct = Path::new(name);
    if direct.components().count() > 1 {
        return direct.is_file().then(|| direct.to_path_buf());
    }
    let extensions: Vec<String> = if IS_WINDOWS {
        let listed = std::env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".into());
        std::iter::once(String::new()).chain(listed.split(';').filter(|e| !e.is_empty()).map(str::to_string)).collect()
    } else {
        vec![String::new()]
    };
    for dir in std::env::split_paths(&std::env::var_os("PATH")?) {
        for ext in &extensions {
            let candidate = dir.join(format!("{name}{ext}"));
            if candidate.is_file() && is_executable(&candidate) {
                return Some(candidate);
            }
        }
    }
    None
}

#[cfg(unix)]
fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path).is_ok_and(|m| m.permissions().mode() & 0o111 != 0)
}

#[cfg(not(unix))]
fn is_executable(_path: &Path) -> bool {
    true
}

// ---------------------------------------------------------------------------
// the system
// ---------------------------------------------------------------------------

/// A partition made available as a folder.
pub trait Mounted {
    fn path(&self) -> &Path;

    /// Ends the use of the folder. With `ok` false, changes are not written back where they are written at the end.
    fn finish(self: Box<Self>, ok: bool) -> Result<(), SysError>;
}

/// A folder that needs nothing done when its use ends.
pub struct Folder(pub PathBuf);

impl Mounted for Folder {
    fn path(&self) -> &Path {
        &self.0
    }

    fn finish(self: Box<Self>, _ok: bool) -> Result<(), SysError> {
        Ok(())
    }
}

pub trait System: Send + Sync {
    fn name(&self) -> &'static str;

    fn root_dir(&self) -> &Path;

    fn test_mode(&self) -> bool {
        false
    }

    fn is_admin(&self) -> bool;

    /// Restarts the installer with administrator or root rights. Only returns when that fails.
    ///
    /// `window`: the new copy shows a window of its own, so it needs no console (Windows).
    fn elevate(&self, args: &[String], window: bool) -> SysError;

    /// Files written as root (Linux, macOS) go back to the user who ran sudo.
    fn give_back(&self, _path: &Path) {}

    fn list_disks(&self) -> Result<Vec<Disk>, SysError>;

    fn open_raw(&self, disk: &Disk, write: bool) -> std::io::Result<std::fs::File> {
        std::fs::OpenOptions::new().read(true).write(write).open(&disk.raw)
    }

    /// Makes sure that what was written through [`System::open_raw`] has reached the disk.
    fn sync_raw(&self, file: &std::fs::File) -> std::io::Result<()> {
        file.sync_all()
    }

    fn partition_node(&self, disk: &Disk, part: &Partition) -> Result<String, SysError>;

    fn partition_mounted(&self, disk: &Disk, part: &Partition) -> Result<bool, SysError>;

    /// A folder with the partition's files (mounting it if needed).
    fn mount(&self, disk: &Disk, part: &Partition, fstype: &str, write: bool) -> Result<Box<dyn Mounted>, SysError>;

    /// Unmounts every partition of the phone (before raw backups/restores); the folders still busy.
    fn unmount_all(&self, disk: &Disk) -> Vec<String>;

    fn usb_devices(&self) -> Vec<UsbDevice>;

    /// "builtin", or "bcdedit" on Windows when asked for.
    fn bcd_backend(&self) -> &'static str {
        "builtin"
    }

    /// (what is missing, where it comes from)
    fn missing_requirements(&self) -> Vec<(String, String)>;

    // tools -----------------------------------------------------------------
    fn tool_dir(&self) -> PathBuf {
        self.root_dir().join("tools").join("platform-tools")
    }

    fn find_tool(&self, name: &str) -> Option<PathBuf> {
        let local = self.tool_dir().join(format!("{name}{}", if IS_WINDOWS { ".exe" } else { "" }));
        if local.is_file() {
            return Some(local);
        }
        which(name)
    }

    fn install_platform_tools(&self, zip_path: &Path) -> Result<(), SysError> {
        let dest = self.root_dir().join("tools");
        unzip(zip_path, &dest)?;
        #[cfg(unix)]
        for name in ["adb", "fastboot"] {
            use std::os::unix::fs::PermissionsExt;
            let tool = self.tool_dir().join(name);
            if tool.exists() {
                let _ = std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o755));
            }
        }
        Ok(())
    }

    fn free_space(&self, path: &Path) -> std::io::Result<u64> {
        free_space(path)
    }
}

/// Unpacks a zip into a folder, refusing names that would land outside it.
pub fn unzip(zip_path: &Path, dest: &Path) -> Result<(), SysError> {
    let at = |path: &Path| {
        let shown = path.display().to_string();
        move |e: std::io::Error| SysError(format!("{shown}: {e}"))
    };
    std::fs::create_dir_all(dest).map_err(at(dest))?;
    let file = std::fs::File::open(zip_path).map_err(at(zip_path))?;
    let mut archive = zip::ZipArchive::new(file).map_err(|e| SysError(format!("{}: {e}", zip_path.display())))?;
    let mut targets = Vec::new();
    for i in 0..archive.len() {
        let entry = archive.by_index(i).map_err(|e| SysError(format!("{}: {e}", zip_path.display())))?;
        let Some(rel) = entry.enclosed_name() else { return fail(format!("unsafe path in zip: {}", entry.name())) };
        targets.push((i, dest.join(rel), entry.is_dir()));
    }
    for (i, target, is_dir) in targets {
        if is_dir {
            std::fs::create_dir_all(&target).map_err(at(&target))?;
            continue;
        }
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(at(parent))?;
        }
        let mut entry = archive.by_index(i).map_err(|e| SysError(format!("{}: {e}", zip_path.display())))?;
        let mut out = std::fs::File::create(&target).map_err(at(&target))?;
        std::io::copy(&mut entry, &mut out).map_err(at(&target))?;
    }
    Ok(())
}

#[cfg(unix)]
#[allow(clippy::unnecessary_cast)] // the two fields are narrower than 64 bits on some systems
pub fn free_space(path: &Path) -> std::io::Result<u64> {
    use std::os::unix::ffi::OsStrExt;
    let c = std::ffi::CString::new(path.as_os_str().as_bytes())?;
    // SAFETY: the path is a NUL-terminated string and statvfs() fills the struct it is given.
    unsafe {
        let mut st: libc::statvfs = std::mem::zeroed();
        if libc::statvfs(c.as_ptr(), &mut st) != 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(st.f_bavail as u64 * st.f_frsize as u64)
    }
}

#[cfg(windows)]
pub fn free_space(path: &Path) -> std::io::Result<u64> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    let mut free = 0u64;
    // SAFETY: the path is a NUL-terminated string and the call fills the one number it is given.
    let ok = unsafe { GetDiskFreeSpaceExW(wide.as_ptr(), &mut free, std::ptr::null_mut(), std::ptr::null_mut()) };
    if ok == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(free)
}

/// Runs `f` on a folder with the partition's files.
pub fn with_mounted<T>(
    system: &dyn System,
    disk: &Disk,
    part: &Partition,
    fstype: &str,
    write: bool,
    f: impl FnOnce(&Path) -> crate::core::Result<T>,
) -> crate::core::Result<T> {
    let mounted = system.mount(disk, part, fstype, write)?;
    let result = f(mounted.path());
    let end = mounted.finish(result.is_ok());
    let value = result?;
    end?;
    Ok(value)
}

pub fn get_system(root_dir: &Path, test_mode: bool) -> Arc<dyn System> {
    if test_mode {
        if let Some(image) = std::env::var_os("LUMIA_TEST_DISK").filter(|v| !v.is_empty()) {
            let listed = std::env::var("LUMIA_TEST_DIRS").unwrap_or_default();
            let dirs = listed
                .split(';')
                .filter_map(|item| item.split_once('='))
                .map(|(k, v)| (k.trim().to_string(), PathBuf::from(v.trim())))
                .collect();
            return Arc::new(image::ImageSystem::new(root_dir, Path::new(&image), dirs));
        }
    }
    #[cfg(windows)]
    return Arc::new(windows::WindowsSystem::new(root_dir, test_mode));
    #[cfg(target_os = "macos")]
    return Arc::new(macos::MacSystem::new(root_dir, test_mode));
    #[cfg(all(unix, not(target_os = "macos")))]
    return Arc::new(linux::LinuxSystem::new(root_dir, test_mode));
}

/// Reads the GPT of a disk into it, or why it cannot be read.
pub fn read_disk_gpt(system: &dyn System, disk: &mut Disk) {
    let read = system.open_raw(disk, false).map_err(gpt::GptError::Io).and_then(|mut f| gpt::read_gpt(&mut f));
    match read {
        Ok(g) => {
            disk.gpt = Some(g);
            disk.gpt_error = None;
        }
        Err(e) => {
            disk.gpt = None;
            disk.gpt_error = Some(e.to_string());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_report_output_missing_tools_and_timeouts() {
        let exe = std::env::current_exe().unwrap();
        let (rc, out) = run(&[exe.as_os_str(), OsStr::new("--list")], Some(60.0));
        assert_eq!(rc, 0);
        assert!(out.contains("commands_report_output_missing_tools_and_timeouts"));
        let (rc, out) = run(&["bandit-no-such-tool", "x"], Some(5.0));
        assert_eq!((rc, out.as_str()), (127, "command not found: bandit-no-such-tool"));
        assert_eq!(run_check(&["bandit-no-such-tool"], None).unwrap_err().0, "command not found: bandit-no-such-tool");
        let (rc, _, err) = run_split(&["bandit-no-such-tool"], None);
        assert_eq!(rc, 127);
        assert!(!err.is_empty());

        // A program that waits (a test binary asked to sleep through its own filter) is killed at the timeout.
        let sleeper: &[&str] = if IS_WINDOWS { &["powershell.exe", "-NoProfile", "-Command", "Start-Sleep 20"] } else { &["sleep", "20"] };
        let start = Instant::now();
        let (rc, _) = run(sleeper, Some(0.5));
        assert_eq!(rc, 124);
        assert!(start.elapsed() < Duration::from_secs(10));
        assert_eq!(run_split(sleeper, Some(0.5)).0, 124);
    }

    #[test]
    fn programs_are_found_on_the_path() {
        let name = if IS_WINDOWS { "cmd" } else { "sh" };
        assert!(which(name).is_some_and(|p| p.is_file()));
        assert!(which("bandit-no-such-tool").is_none());
        assert!(free_space(&std::env::temp_dir()).unwrap() > 0);
    }

    #[test]
    fn labels_and_usb_ids() {
        let d = Disk::new("/dev/sdb", "/dev/sdb", 31_268_536_320, "", "usb", "");
        assert_eq!(d.label(), "/dev/sdb  31.3 GB  ? (usb)");
        assert_eq!(UsbDevice::new("045E", "9006", "Phone", "OK").id(), "045e:9006");
    }
}
