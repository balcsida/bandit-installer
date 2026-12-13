//! macOS: `/dev/rdiskN`, diskutil, ioreg, sudo.

use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};

use serde_json::Value;

use super::mactext::{disk_from_info, parse_plist, usb_from_ioreg, whole_disks};
use super::{fail, run, run_split, unix, which, Disk, Folder, Mounted, SysError, System, UsbDevice};
use crate::gpt::Partition;
use crate::util;

/// What sudo keeps of the environment: the language and the terminal.
const KEEP: [&str; 5] = ["LANG", "LC_ALL", "TERM", "BANDIT_LANG", "BANDIT_ROOT"];

pub struct MacSystem {
    root: PathBuf,
    test_mode: bool,
}

/// What a command printed as a property list.
fn plist(cmd: &[&str]) -> Result<Value, SysError> {
    let (rc, out, err) = run_split(cmd, Some(120.0));
    if rc != 0 {
        let said = if err.is_empty() { &out } else { &err };
        return fail(format!("{} failed ({rc}): {}", cmd.join(" "), String::from_utf8_lossy(said).trim()));
    }
    parse_plist(&String::from_utf8_lossy(&out)).ok_or_else(|| SysError(format!("{}: the answer is not a property list", cmd.join(" "))))
}

/// What is mounted: (device node, folder, read-only).
fn mounts() -> Vec<(String, PathBuf, bool)> {
    fn text(chars: &[libc::c_char]) -> String {
        let bytes: Vec<u8> = chars.iter().take_while(|c| **c != 0).map(|c| *c as u8).collect();
        String::from_utf8_lossy(&bytes).into_owned()
    }
    // SAFETY: the first call only counts the file systems. The second fills at most the rows the vector has room
    // for, and only the rows it reports as filled are read afterwards.
    unsafe {
        let count = libc::getfsstat(std::ptr::null_mut(), 0, libc::MNT_NOWAIT);
        if count <= 0 {
            return Vec::new();
        }
        let mut rows: Vec<libc::statfs> = Vec::with_capacity(count as usize + 8);
        let room = (rows.capacity() * std::mem::size_of::<libc::statfs>()) as libc::c_int;
        let filled = libc::getfsstat(rows.as_mut_ptr(), room, libc::MNT_NOWAIT);
        if filled <= 0 {
            return Vec::new();
        }
        rows.set_len((filled as usize).min(rows.capacity()));
        rows.iter()
            .map(|r| (text(&r.f_mntfromname), PathBuf::from(text(&r.f_mntonname)), r.f_flags & libc::MNT_RDONLY as u32 != 0))
            .collect()
    }
}

/// (folder, read-only) of the mounts of a device node.
fn mounts_of(node: &str) -> Vec<(PathBuf, bool)> {
    mounts().into_iter().filter(|(from, ..)| from == node).map(|(_, on, read_only)| (on, read_only)).collect()
}

impl MacSystem {
    pub fn new(root: &Path, test_mode: bool) -> MacSystem {
        MacSystem { root: root.to_path_buf(), test_mode }
    }
}

struct MacMount {
    node: String,
    path: PathBuf,
    /// The folder made to mount on, removed at the end.
    made: PathBuf,
    done: bool,
}

impl MacMount {
    fn release(&mut self) {
        if !self.done {
            self.done = true;
            // SAFETY: sync() takes no arguments and only flushes the file systems.
            unsafe { libc::sync() };
            if run(&["diskutil", "unmount", &self.node], Some(120.0)).0 != 0 {
                run(&["umount".as_ref(), self.path.as_os_str()], Some(120.0));
            }
            let _ = std::fs::remove_dir(&self.made);
        }
    }
}

impl Mounted for MacMount {
    fn path(&self) -> &Path {
        &self.path
    }

    fn finish(mut self: Box<Self>, _ok: bool) -> Result<(), SysError> {
        self.release();
        Ok(())
    }
}

impl Drop for MacMount {
    fn drop(&mut self) {
        self.release();
    }
}

impl System for MacSystem {
    fn name(&self) -> &'static str {
        "macos"
    }

    fn root_dir(&self) -> &Path {
        &self.root
    }

    fn test_mode(&self) -> bool {
        self.test_mode
    }

    fn is_admin(&self) -> bool {
        unix::is_root()
    }

    /// Re-runs the installer with sudo (replaces this process).
    fn elevate(&self, args: &[String], _window: bool) -> SysError {
        unix::sudo(args, &KEEP)
    }

    fn give_back(&self, path: &Path) {
        unix::give_back(path)
    }

    fn list_disks(&self) -> Result<Vec<Disk>, SysError> {
        let all = ["diskutil", "list", "-plist"];
        // only what is plugged in is asked about; the tests stand a disk image for the phone, which is not
        let plugged = ["diskutil", "list", "-plist", "external", "physical"];
        let list = if self.test_mode { plist(&all)? } else { plist(&plugged).or_else(|_| plist(&all))? };
        let mut disks = Vec::new();
        for name in whole_disks(&list) {
            // a disk unplugged between the two commands is only passed over
            if let Ok(info) = plist(&["diskutil", "info", "-plist", &name]) {
                disks.extend(disk_from_info(&info, self.test_mode));
            }
        }
        Ok(disks)
    }

    /// Writes to a raw device go straight to the disk: only the drive's own cache is left to empty.
    fn sync_raw(&self, file: &std::fs::File) -> std::io::Result<()> {
        const DKIOCSYNCHRONIZECACHE: libc::c_ulong = 0x2000_6416; // _IO('d', 22)

        // SAFETY: the request takes no argument and the file is open for the whole call.
        unsafe { libc::ioctl(file.as_raw_fd(), DKIOCSYNCHRONIZECACHE) };
        Ok(())
    }

    fn partition_node(&self, disk: &Disk, part: &Partition) -> Result<String, SysError> {
        // macOS numbers the slices of a disk as the table numbers its entries
        let node = format!("{}s{}", disk.ident, part.index);
        if !Path::new(&node).exists() {
            return fail(format!("no device node for partition {} ({}) of {}", part.index, part.name, disk.ident));
        }
        Ok(node)
    }

    fn partition_mounted(&self, disk: &Disk, part: &Partition) -> Result<bool, SysError> {
        Ok(!mounts_of(&self.partition_node(disk, part)?).is_empty())
    }

    fn mount(&self, disk: &Disk, part: &Partition, fstype: &str, write: bool) -> Result<Box<dyn Mounted>, SysError> {
        let node = self.partition_node(disk, part)?;
        // macOS reads NTFS and does not write it
        let write = write && fstype != "ntfs";
        for (folder, read_only) in mounts_of(&node) {
            if !write || !read_only {
                return Ok(Box::new(Folder(folder)));
            }
            // a volume is mounted once: this one goes away, to come back below as one that can be written
            let (rc, out) = run(&["diskutil", "unmount", &node], Some(120.0));
            if rc != 0 {
                return fail(format!("{node} is mounted read-only and cannot be unmounted: {}", out.trim()));
            }
        }
        let mnt = util::temp_dir("bandit-").map_err(|e| SysError(format!("cannot make a folder to mount on: {e}")))?;
        let dir = mnt.to_string_lossy().into_owned();
        let mut cmd = vec!["diskutil", "mount"];
        if !write {
            cmd.push("readOnly");
        }
        cmd.extend(["-mountPoint", &dir, &node]);
        let (mut rc, mut out) = run(&cmd, Some(120.0));
        if mounts_of(&node).is_empty() {
            // the mount programs themselves, where Disk Arbitration will not
            let kind = if fstype == "ntfs" { "ntfs" } else { "msdos" };
            let (rc2, out2) = run(&["mount", "-t", kind, "-o", if write { "rw" } else { "rdonly" }, &node, &dir], Some(120.0));
            (rc, out) = (rc2, format!("{}\n{}", out.trim(), out2.trim()));
        }
        // where it really is: /tmp is /private/tmp in the list of mounts
        let Some((path, _)) = mounts_of(&node).into_iter().next() else {
            let _ = std::fs::remove_dir(&mnt);
            return fail(format!("cannot mount {node} ({rc}): {}", out.trim()));
        };
        Ok(Box::new(MacMount { node, path, made: mnt, done: false }))
    }

    fn unmount_all(&self, disk: &Disk) -> Vec<String> {
        run(&["diskutil", "unmountDisk", &disk.ident], Some(180.0));
        // what is still there of /dev/disk4s1, /dev/disk4s2…
        let slices = format!("{}s", disk.ident);
        let slice = |node: &str| node.strip_prefix(&slices).is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
        mounts().into_iter().filter(|(from, ..)| slice(from)).map(|(_, on, _)| on.display().to_string()).collect()
    }

    fn usb_devices(&self) -> Vec<UsbDevice> {
        // the USB plane of the registry; the devices by their class where a system has no such plane
        for query in [["-p", "IOUSB"].as_slice(), ["-r", "-c", "IOUSBHostDevice"].as_slice()] {
            let cmd = [["ioreg", "-a", "-l"].as_slice(), query].concat();
            let (rc, out, _) = run_split(&cmd, Some(30.0));
            let found = if rc == 0 { parse_plist(&String::from_utf8_lossy(&out)).map(|tree| usb_from_ioreg(&tree)) } else { None };
            if let Some(found) = found.filter(|found| !found.is_empty()) {
                return found;
            }
        }
        Vec::new()
    }

    fn missing_requirements(&self) -> Vec<(String, String)> {
        if which("diskutil").is_none() {
            return vec![("diskutil".into(), "macOS".into())];
        }
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_real_tools_answer() {
        let system = MacSystem::new(Path::new("/tmp"), false);
        assert_eq!(system.name(), "macos");
        assert!(system.missing_requirements().is_empty());
        // the disk this system runs from is mounted on /
        assert!(mounts().iter().any(|(from, on, _)| on == Path::new("/") && from.starts_with("/dev/disk")));
        assert!(mounts_of("/dev/null").is_empty());
        let all = plist(&["diskutil", "list", "-plist"]).unwrap();
        let whole = whole_disks(&all);
        assert!(!whole.is_empty(), "this computer has at least one disk");
        let info = plist(&["diskutil", "info", "-plist", &whole[0]]).unwrap();
        assert!(info.get("TotalSize").or(info.get("Size")).and_then(Value::as_u64).unwrap() > 0);
        assert!(plist(&["diskutil", "info", "-plist", "disk9999"]).is_err());
        // listing the USB disks and devices must work, whatever is plugged in
        system.list_disks().unwrap();
        MacSystem::new(Path::new("/tmp"), true).list_disks().unwrap();
        assert!(system.usb_devices().iter().all(|d| d.vid.len() == 4 && d.pid.len() == 4));
    }
}
