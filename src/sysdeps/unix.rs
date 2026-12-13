//! What Linux and macOS share: root, sudo, and files that go back to the person.

use std::os::unix::ffi::OsStrExt;
use std::os::unix::process::CommandExt;
use std::path::Path;

use super::{which, SysError};

pub fn is_root() -> bool {
    // SAFETY: geteuid() has no arguments and cannot fail.
    unsafe { libc::geteuid() == 0 }
}

/// Re-runs the installer with sudo (replaces this process). Only returns when that fails.
///
/// `keep`: the environment variables that sudo must pass on.
pub fn sudo(args: &[String], keep: &[&str]) -> SysError {
    let Some(sudo) = which("sudo") else { return SysError("sudo not found: run the installer as root".into()) };
    let exe = match std::env::current_exe() {
        Ok(exe) => exe,
        Err(e) => return SysError(format!("sudo: {e}")),
    };
    let mut c = std::process::Command::new(sudo);
    c.arg("env");
    for key in keep {
        if let Ok(value) = std::env::var(key) {
            c.arg(format!("{key}={value}"));
        }
    }
    let e = c.arg(exe).args(args).exec();
    SysError(format!("sudo: {e}"))
}

/// Files written as root go back to the user who ran sudo.
pub fn give_back(path: &Path) {
    let id = |key: &str| std::env::var(key).ok().and_then(|v| v.parse::<u32>().ok());
    let Some(uid) = id("SUDO_UID") else { return };
    if !is_root() || !path.exists() {
        return;
    }
    let gid = id("SUDO_GID").unwrap_or(uid);
    fn walk(path: &Path, uid: u32, gid: u32) {
        if let Ok(c) = std::ffi::CString::new(path.as_os_str().as_bytes()) {
            // SAFETY: the path is a NUL-terminated string; lchown() does not follow links.
            unsafe { libc::lchown(c.as_ptr(), uid, gid) };
        }
        if path.is_dir() && !path.is_symlink() {
            for entry in std::fs::read_dir(path).into_iter().flatten().flatten() {
                walk(&entry.path(), uid, gid);
            }
        }
    }
    walk(path, uid, gid);
}
