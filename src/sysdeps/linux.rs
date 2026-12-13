//! Linux: block devices, lsblk/sysfs, mount, sudo.

use std::os::unix::ffi::OsStrExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};

use serde_json::Value;

use super::{fail, run, which, Disk, Folder, Mounted, SysError, System, UsbDevice};
use crate::gpt::Partition;
use crate::util;

/// What sudo keeps of the environment: the language, the terminal and the display for the window.
const KEEP: [&str; 13] = [
    "LANG",
    "LC_ALL",
    "TERM",
    "BANDIT_LANG",
    "BANDIT_ROOT",
    "DISPLAY",
    "WAYLAND_DISPLAY",
    "XDG_RUNTIME_DIR",
    "XAUTHORITY",
    "DBUS_SESSION_BUS_ADDRESS",
    "XDG_CURRENT_DESKTOP",
    "XDG_SESSION_TYPE",
    "GDK_BACKEND",
];

pub struct LinuxSystem {
    root: PathBuf,
    test_mode: bool,
}

/// (folder, file system, options) of the mounts of a device node.
fn mounts_of(node: &str) -> Vec<(String, String, Vec<String>)> {
    let real = std::fs::canonicalize(node).unwrap_or_else(|_| PathBuf::from(node));
    let mut out = Vec::new();
    for line in std::fs::read_to_string("/proc/self/mounts").unwrap_or_default().lines() {
        let f: Vec<&str> = line.split_whitespace().collect();
        if f.len() < 4 {
            continue;
        }
        if std::fs::canonicalize(f[0]).unwrap_or_else(|_| PathBuf::from(f[0])) == real {
            out.push((f[1].replace("\\040", " "), f[2].to_string(), f[3].split(',').map(str::to_string).collect()));
        }
    }
    out
}

fn text(v: &Value, key: &str) -> String {
    v.get(key).and_then(Value::as_str).unwrap_or("").to_string()
}

/// The USB disks in what `lsblk -J -b -d -o NAME,PATH,SIZE,TYPE,TRAN,MODEL,VENDOR` printed.
pub fn parse_lsblk(out: &str, test_mode: bool) -> Result<Vec<Disk>, SysError> {
    let data: Value = serde_json::from_str(out).map_err(|e| SysError(format!("lsblk: {e}")))?;
    let mut disks = Vec::new();
    for d in data.get("blockdevices").and_then(Value::as_array).into_iter().flatten() {
        let (kind, tran) = (text(d, "type"), text(d, "tran"));
        if !(kind == "loop" && test_mode) && (kind != "disk" || tran != "usb") {
            continue;
        }
        let model: Vec<String> =
            [text(d, "vendor"), text(d, "model")].iter().map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect();
        let size = match d.get("size") {
            Some(Value::Number(n)) => n.as_u64().unwrap_or(0),
            Some(Value::String(s)) => s.parse().unwrap_or(0),
            _ => 0,
        };
        let path = text(d, "path");
        disks.push(Disk::new(path.clone(), path, size, model.join(" "), if tran.is_empty() { kind } else { tran }, ""));
    }
    Ok(disks)
}

impl LinuxSystem {
    pub fn new(root: &Path, test_mode: bool) -> LinuxSystem {
        LinuxSystem { root: root.to_path_buf(), test_mode }
    }
}

struct LinuxMount {
    path: PathBuf,
    done: bool,
}

impl LinuxMount {
    fn release(&mut self) {
        if !self.done {
            self.done = true;
            // SAFETY: sync() takes no arguments and only flushes the file systems.
            unsafe { libc::sync() };
            run(&["umount".as_ref(), self.path.as_os_str()], None);
            let _ = std::fs::remove_dir(&self.path);
        }
    }
}

impl Mounted for LinuxMount {
    fn path(&self) -> &Path {
        &self.path
    }

    fn finish(mut self: Box<Self>, _ok: bool) -> Result<(), SysError> {
        self.release();
        Ok(())
    }
}

impl Drop for LinuxMount {
    fn drop(&mut self) {
        self.release();
    }
}

impl System for LinuxSystem {
    fn name(&self) -> &'static str {
        "linux"
    }

    fn root_dir(&self) -> &Path {
        &self.root
    }

    fn test_mode(&self) -> bool {
        self.test_mode
    }

    fn is_admin(&self) -> bool {
        // SAFETY: geteuid() has no arguments and cannot fail.
        unsafe { libc::geteuid() == 0 }
    }

    /// Re-runs the installer with sudo (replaces this process).
    fn elevate(&self, args: &[String], _window: bool) -> SysError {
        let Some(sudo) = which("sudo") else { return SysError("sudo not found: run the installer as root".into()) };
        let exe = match std::env::current_exe() {
            Ok(exe) => exe,
            Err(e) => return SysError(format!("sudo: {e}")),
        };
        let mut c = std::process::Command::new(sudo);
        c.arg("env");
        for key in KEEP {
            if let Ok(value) = std::env::var(key) {
                c.arg(format!("{key}={value}"));
            }
        }
        let e = c.arg(exe).args(args).exec();
        SysError(format!("sudo: {e}"))
    }

    fn give_back(&self, path: &Path) {
        let id = |key: &str| std::env::var(key).ok().and_then(|v| v.parse::<u32>().ok());
        let Some(uid) = id("SUDO_UID") else { return };
        if !self.is_admin() || !path.exists() {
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

    fn list_disks(&self) -> Result<Vec<Disk>, SysError> {
        let (rc, out) = run(&["lsblk", "-J", "-b", "-d", "-o", "NAME,PATH,SIZE,TYPE,TRAN,MODEL,VENDOR"], None);
        if rc != 0 {
            return fail(format!("lsblk failed: {out}"));
        }
        parse_lsblk(&out, self.test_mode)
    }

    fn partition_node(&self, disk: &Disk, part: &Partition) -> Result<String, SysError> {
        let name = util::base_name(&disk.raw);
        let sysdir = PathBuf::from(format!("/sys/block/{name}"));
        for entry in std::fs::read_dir(&sysdir).into_iter().flatten().flatten() {
            let number = std::fs::read_to_string(entry.path().join("partition")).ok().and_then(|t| t.trim().parse::<u32>().ok());
            if number == Some(part.index) {
                return Ok(format!("/dev/{}", entry.file_name().to_string_lossy()));
            }
        }
        fail(format!("no device node for partition {} ({}) of {}", part.index, part.name, disk.raw.display()))
    }

    fn partition_mounted(&self, disk: &Disk, part: &Partition) -> Result<bool, SysError> {
        Ok(!mounts_of(&self.partition_node(disk, part)?).is_empty())
    }

    fn mount(&self, disk: &Disk, part: &Partition, fstype: &str, write: bool) -> Result<Box<dyn Mounted>, SysError> {
        let node = self.partition_node(disk, part)?;
        for (target, _fs, opts) in mounts_of(&node) {
            if write && opts.iter().any(|o| o == "ro") {
                continue;
            }
            return Ok(Box::new(Folder(PathBuf::from(target))));
        }
        let mnt = util::temp_dir("bandit-").map_err(|e| SysError(format!("cannot make a folder to mount on: {e}")))?;
        let dir = mnt.to_string_lossy().into_owned();
        let (mut rc, mut out);
        if fstype == "ntfs" {
            (rc, out) = run(&["mount", "-t", "ntfs3", "-o", "ro", &node, &dir], None);
            if rc != 0 {
                (rc, out) = run(&["mount", "-t", "ntfs-3g", "-o", "ro", &node, &dir], None);
            }
        } else {
            (rc, out) = run(&["mount", "-t", "vfat", "-o", if write { "rw" } else { "ro" }, &node, &dir], None);
        }
        if rc != 0 {
            let _ = std::fs::remove_dir(&mnt);
            return fail(format!("cannot mount {node}: {}", out.trim()));
        }
        Ok(Box::new(LinuxMount { path: mnt, done: false }))
    }

    fn unmount_all(&self, disk: &Disk) -> Vec<String> {
        let mut busy = Vec::new();
        for p in disk.gpt.iter().flat_map(|g| &g.partitions) {
            let Ok(node) = self.partition_node(disk, p) else { continue };
            for (target, _fs, _opts) in mounts_of(&node) {
                if run(&["umount", &target], None).0 != 0 {
                    busy.push(target);
                }
            }
        }
        busy
    }

    fn usb_devices(&self) -> Vec<UsbDevice> {
        let mut out = Vec::new();
        for entry in std::fs::read_dir("/sys/bus/usb/devices").into_iter().flatten().flatten() {
            let read = |name: &str| std::fs::read_to_string(entry.path().join(name)).map(|t| t.trim().to_string());
            let (Ok(vid), Ok(pid)) = (read("idVendor"), read("idProduct")) else { continue };
            out.push(UsbDevice::new(&vid, &pid, &read("product").unwrap_or_default(), "OK"));
        }
        out
    }

    fn missing_requirements(&self) -> Vec<(String, String)> {
        if which("lsblk").is_none() {
            return vec![("lsblk".into(), "util-linux".into())];
        }
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usb_disks_are_picked_from_lsblk() {
        let out = r#"{"blockdevices": [
            {"name":"sda","path":"/dev/sda","size":512110190592,"type":"disk","tran":"nvme","model":"SSD","vendor":null},
            {"name":"sdb","path":"/dev/sdb","size":"31268536320","type":"disk","tran":"usb","model":"MMC Storage ","vendor":"Qualcomm"},
            {"name":"loop3","path":"/dev/loop3","size":31268536320,"type":"loop","tran":null,"model":null,"vendor":null}
        ]}"#;
        let disks = parse_lsblk(out, false).unwrap();
        assert_eq!(disks.len(), 1);
        assert_eq!(
            (disks[0].ident.as_str(), disks[0].size, disks[0].model.as_str(), disks[0].bus.as_str()),
            ("/dev/sdb", 31_268_536_320, "Qualcomm MMC Storage", "usb")
        );
        let with_loops = parse_lsblk(out, true).unwrap();
        assert_eq!(with_loops.len(), 2);
        assert_eq!(with_loops[1].bus, "loop");
        assert!(parse_lsblk("not json", false).is_err());
    }

    #[test]
    fn mounts_are_read_from_proc() {
        // Whatever is mounted on / is found through its device node, or nothing is: never a panic.
        let system = LinuxSystem::new(Path::new("/tmp"), false);
        assert_eq!(system.name(), "linux");
        let _ = mounts_of("/dev/null");
        assert!(system.usb_devices().iter().all(|d| d.vid.len() == 4));
    }
}
