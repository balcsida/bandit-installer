//! Test: a disk image as a phone in mass storage mode.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use super::{fail, run_env, which, Disk, Folder, Mounted, SysError, System, UsbDevice};
use crate::gpt::Partition;
use crate::util;

/// A phone in mass storage mode simulated by a disk image (only with --test).
///
/// - `LUMIA_TEST_DISK`: the eMMC image (raw, may be sparse)
/// - `LUMIA_TEST_DIRS`: "MainOS=/folder;…", folders that stand for partitions whose file
///   system mtools cannot read (NTFS)
///
/// FAT partitions are read and written inside the image with mtools, so no root, loop
/// device or mount is needed. Used by the tests and to rehearse a whole install on a
/// copy of a real phone's full backup.
pub struct ImageSystem {
    root: PathBuf,
    image: PathBuf,
    dirs: BTreeMap<String, PathBuf>,
}

fn mtools(args: &[&str]) -> Result<String, SysError> {
    let (rc, out) = run_env(args, None, &[("MTOOLS_SKIP_CHECK", "1"), ("MTOOLS_NO_VFAT", "0")]);
    if rc != 0 {
        return fail(format!("{} failed: {}", args[0], out.trim()));
    }
    Ok(out)
}

/// Every folder (None) and file (its SHA-256) under a folder, by relative path with `/`.
fn tree(root: &Path) -> BTreeMap<String, Option<String>> {
    fn walk(dir: &Path, prefix: &str, out: &mut BTreeMap<String, Option<String>>) {
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let rel = format!("{prefix}{}", entry.file_name().to_string_lossy());
            let path = entry.path();
            if path.is_dir() {
                out.insert(rel.clone(), None);
                walk(&path, &format!("{rel}/"), out);
            } else {
                out.insert(rel, Some(util::sha256_file(&path).unwrap_or_default()));
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(root, "", &mut out);
    out
}

struct ImageMount {
    mnt: PathBuf,
    img: String,
    write: bool,
    before: BTreeMap<String, Option<String>>,
}

impl ImageMount {
    fn write_back(&self) -> Result<(), SysError> {
        let after = tree(&self.mnt);
        let mut gone: Vec<&String> = self.before.keys().filter(|rel| !after.contains_key(*rel)).collect();
        gone.sort_by_key(|rel| std::cmp::Reverse(rel.len()));
        for rel in gone {
            let tool = if self.before[rel].is_none() { "mrd" } else { "mdel" };
            mtools(&[tool, "-i", &self.img, &format!("::/{rel}")])?;
        }
        let mut now: Vec<(&String, &Option<String>)> = after.iter().collect();
        now.sort_by_key(|(rel, _)| rel.len());
        for (rel, hash) in now {
            let dst = format!("::/{rel}");
            if hash.is_none() {
                if !self.before.contains_key(rel) {
                    mtools(&["mmd", "-i", &self.img, &dst])?;
                }
            } else if self.before.get(rel) != Some(hash) {
                let local = rel.split('/').fold(self.mnt.clone(), |p, part| p.join(part));
                mtools(&["mcopy", "-o", "-i", &self.img, &local.to_string_lossy(), &dst])?;
            }
        }
        Ok(())
    }
}

impl Mounted for ImageMount {
    fn path(&self) -> &Path {
        &self.mnt
    }

    fn finish(self: Box<Self>, ok: bool) -> Result<(), SysError> {
        if ok && self.write {
            self.write_back()?;
        }
        Ok(())
    }
}

impl Drop for ImageMount {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.mnt);
    }
}

impl ImageSystem {
    pub fn new(root: &Path, image: &Path, dirs: BTreeMap<String, PathBuf>) -> ImageSystem {
        let image = std::path::absolute(image).unwrap_or_else(|_| image.to_path_buf());
        ImageSystem { root: root.to_path_buf(), image, dirs }
    }
}

impl System for ImageSystem {
    fn name(&self) -> &'static str {
        "linux-test-image"
    }

    fn root_dir(&self) -> &Path {
        &self.root
    }

    fn test_mode(&self) -> bool {
        true
    }

    fn is_admin(&self) -> bool {
        true
    }

    fn elevate(&self, _args: &[String], _window: bool) -> SysError {
        SysError("not needed with a test disk image".into())
    }

    fn list_disks(&self) -> Result<Vec<Disk>, SysError> {
        let Ok(meta) = std::fs::metadata(&self.image) else { return Ok(Vec::new()) };
        if !meta.is_file() {
            return Ok(Vec::new());
        }
        let shown = self.image.to_string_lossy().into_owned();
        Ok(vec![Disk::new(shown, &self.image, meta.len(), "Test image", "usb", util::base_name(&self.image))])
    }

    fn partition_node(&self, _disk: &Disk, part: &Partition) -> Result<String, SysError> {
        Ok(format!("{}@@{}", self.image.display(), part.offset()))
    }

    fn partition_mounted(&self, _disk: &Disk, _part: &Partition) -> Result<bool, SysError> {
        Ok(false)
    }

    fn mount(&self, disk: &Disk, part: &Partition, fstype: &str, write: bool) -> Result<Box<dyn Mounted>, SysError> {
        if let Some(dir) = self.dirs.get(&part.name) {
            return Ok(Box::new(Folder(dir.clone())));
        }
        if fstype != "vfat" {
            return fail(format!("{}: {fstype} is not readable from a test image (use LUMIA_TEST_DIRS)", part.name));
        }
        let img = self.partition_node(disk, part)?;
        let mnt =
            util::temp_dir("lumia-img-").map_err(|e| SysError(format!("cannot make a folder for the files of {}: {e}", part.name)))?;
        let mut mount = ImageMount { mnt, img, write, before: BTreeMap::new() };
        let listing = mtools(&["mdir", "-b", "-i", &mount.img, "::/"])?;
        let names: Vec<String> = listing
            .lines()
            .map(str::trim)
            .filter(|x| !x.is_empty())
            .map(|x| format!("::/{}", x.trim_end_matches('/').rsplit('/').next().unwrap_or("")))
            .collect();
        if !names.is_empty() {
            let dir = mount.mnt.to_string_lossy().into_owned();
            let mut args = vec!["mcopy", "-s", "-n", "-p", "-m", "-i", &mount.img];
            args.extend(names.iter().map(String::as_str));
            args.push(&dir);
            mtools(&args)?;
        }
        mount.before = tree(&mount.mnt);
        Ok(Box::new(mount))
    }

    fn unmount_all(&self, _disk: &Disk) -> Vec<String> {
        Vec::new()
    }

    fn usb_devices(&self) -> Vec<UsbDevice> {
        Vec::new()
    }

    fn missing_requirements(&self) -> Vec<(String, String)> {
        if which("mcopy").is_none() {
            return vec![("mtools".into(), "mcopy, mdir, mmd, mdel, mrd".into())];
        }
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folders_stand_for_partitions_mtools_cannot_read() {
        let dir = util::temp_dir("bandit-image-test-").unwrap();
        let image = dir.join("disk.img");
        std::fs::write(&image, vec![0u8; 4096]).unwrap();
        std::fs::create_dir_all(dir.join("mainos/Windows")).unwrap();
        std::fs::write(dir.join("mainos/Windows/x.txt"), b"x").unwrap();
        let system = ImageSystem::new(&dir, &image, BTreeMap::from([("MainOS".to_string(), dir.join("mainos"))]));
        let disks = system.list_disks().unwrap();
        assert_eq!((disks.len(), disks[0].size, disks[0].model.as_str()), (1, 4096, "Test image"));
        let part = |name: &str| Partition {
            index: 27,
            name: name.into(),
            type_guid: String::new(),
            part_guid: String::new(),
            first: 2048,
            last: 4095,
            attrs: 0,
        };
        assert!(system.partition_node(&disks[0], &part("MainOS")).unwrap().ends_with("disk.img@@1048576"));
        let m = system.mount(&disks[0], &part("MainOS"), "ntfs", false).unwrap();
        assert!(m.path().join("Windows/x.txt").is_file());
        m.finish(true).unwrap();
        assert_eq!(
            system.mount(&disks[0], &part("Data"), "ntfs", false).err().unwrap().0,
            "Data: ntfs is not readable from a test image (use LUMIA_TEST_DIRS)"
        );

        let t = tree(&dir.join("mainos"));
        assert_eq!(t.keys().collect::<Vec<_>>(), ["Windows", "Windows/x.txt"]);
        assert!(
            t["Windows"].is_none()
                && t["Windows/x.txt"].as_deref() == Some("2d711642b726b04401627ca9fbac32f5c8530fb1903cc4db02258717921a4881")
        );
        assert!(system.is_admin() && system.test_mode() && system.usb_devices().is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(ImageSystem::new(&dir, &image, BTreeMap::new()).list_disks().unwrap().is_empty());
    }
}
