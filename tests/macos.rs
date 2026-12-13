//! The macOS back end on a real Mac: a disk image attached as a disk stands for the phone
//! in mass storage, and the system's own tools answer (diskutil, the list of mounts, the
//! raw device). Reading and writing the disk needs no root, as the device of a disk image belongs
//! to who attached it; the volumes are mounted as root only, which is how the installer runs.
//!
//! Compiled on macOS only.
#![cfg(target_os = "macos")]

mod common;

use std::io::{Seek, SeekFrom, Write};
use std::path::Path;
use std::process::Command;

use bandit_installer::gpt;
use bandit_installer::sysdeps::macos::MacSystem;
use bandit_installer::sysdeps::{self, with_mounted, System};
use bandit_installer::testkit::{PhoneDisk, PhoneSpec, LUMIA930};

/// A disk image attached as a disk (not mounted), detached at the end.
struct Attached {
    node: String,
}

impl Attached {
    fn new(img: &Path) -> Attached {
        // a file that is the bytes of a disk: newer systems know it by its name, older ones are told
        let plain: &[&str] = &["attach", "-nomount"];
        let told: &[&str] = &["attach", "-nomount", "-imagekey", "diskimage-class=CRawDiskImage"];
        let mut said = String::new();
        for args in [plain, told] {
            let out = Command::new("hdiutil").args(args).arg(img).output().expect("hdiutil runs");
            let text = String::from_utf8_lossy(&out.stdout).into_owned();
            // "/dev/disk4   GUID_partition_scheme", then its slices
            if let Some(node) = text.split_whitespace().next().filter(|node| out.status.success() && node.starts_with("/dev/disk")) {
                return Attached { node: node.to_string() };
            }
            said.push_str(&format!("hdiutil {}: {text}{}\n", args.join(" "), String::from_utf8_lossy(&out.stderr)));
        }
        panic!("{said}");
    }
}

impl Drop for Attached {
    fn drop(&mut self) {
        let _ = Command::new("hdiutil").args(["detach", "-force", &self.node]).output();
    }
}

fn tool(name: &str, args: &[&str]) {
    let out = Command::new(name).args(args).output().unwrap_or_else(|e| panic!("{name}: {e}"));
    let said = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert!(out.status.success(), "{name} {}: {said}", args.join(" "));
}

/// A made-up Lumia 930 with Windows, as a disk of this Mac: (the phone, its image file, the disk, the system, the disk as listed).
fn phone_disk(name: &str) -> (PhoneDisk, std::path::PathBuf, Attached, MacSystem, sysdeps::Disk) {
    let tmp = common::lab(name);
    let img = tmp.join("phone.img");
    let phone = PhoneDisk::windows(&PhoneSpec { table: LUMIA930, seed: name, model: Some("RM-1045"), lk: None, bcd: b"a made-up hive" });
    phone.write(&img).unwrap();
    let attached = Attached::new(&img);
    let system = MacSystem::new(&tmp, true);
    let mut disk = system
        .list_disks()
        .unwrap()
        .into_iter()
        .find(|d| d.ident == attached.node)
        .unwrap_or_else(|| panic!("{} is not in the list of disks", attached.node));
    sysdeps::read_disk_gpt(&system, &mut disk);
    assert!(disk.gpt.is_some(), "no table: {:?}", disk.gpt_error);
    (phone, img, attached, system, disk)
}

#[test]
fn a_disk_image_is_read_and_written_as_a_disk() {
    let (phone, img, attached, system, disk) = phone_disk("macos-raw");

    // the disk is listed with its size and the device that reads it raw
    assert_eq!(disk.size, std::fs::metadata(&img).unwrap().len());
    assert_eq!(disk.bus, "image");
    assert_eq!(disk.raw.to_str().unwrap(), attached.node.replace("/dev/disk", "/dev/rdisk"));
    // outside the tests a disk image is not a phone
    assert!(MacSystem::new(system.root_dir(), false).list_disks().unwrap().iter().all(|d| d.ident != attached.node));

    // the partition table was read through the raw device, and so are the partitions and the end of the disk
    let table = disk.gpt.clone().unwrap();
    assert!(table.looks_like_lumia());
    let efiesp = table.by_name("EFIESP").unwrap().clone();
    let dpp = table.by_name("DPP").unwrap().clone();
    let modem = table.by_name("MODEM_FS1").unwrap().clone();
    let sector = gpt::SECTOR as usize;
    let mut raw = system.open_raw(&disk, false).unwrap();
    assert_eq!(gpt::read_at(&mut raw, efiesp.offset(), 8 * sector).unwrap(), &phone.part("EFIESP")[..8 * sector]);
    assert_eq!(gpt::read_at(&mut raw, modem.offset(), modem.size() as usize).unwrap(), phone.part("MODEM_FS1"));
    let tail = gpt::read_at(&mut raw, disk.size - 33 * gpt::SECTOR, 33 * sector).unwrap();
    assert_eq!(tail.len(), 33 * sector);
    assert_eq!(&tail[32 * sector..32 * sector + 8], b"EFI PART", "the copy of the table header is the last sector");
    drop(raw);

    // the slices are numbered as the table numbers its entries
    let node = system.partition_node(&disk, &dpp).unwrap();
    assert_eq!(node, format!("{}s{}", attached.node, dpp.index));
    assert_eq!(system.partition_node(&disk, &efiesp).unwrap(), format!("{}s{}", attached.node, efiesp.index));

    // raw writes land where they are sent
    let pattern: Vec<u8> = (0..8 * sector).map(|i| (i % 251) as u8).collect();
    let mut raw = system.open_raw(&disk, true).unwrap();
    raw.seek(SeekFrom::Start(modem.offset())).unwrap();
    raw.write_all(&pattern).unwrap();
    system.sync_raw(&raw).unwrap();
    drop(raw);
    let mut raw = system.open_raw(&disk, false).unwrap();
    assert_eq!(gpt::read_at(&mut raw, modem.offset(), pattern.len()).unwrap(), pattern);
    drop(raw);
    drop(attached);
    assert_eq!(common::read_part(&img, "MODEM_FS1", Some(pattern.len())), pattern, "and they are in the image file");
}

#[test]
fn the_volumes_of_the_phone_are_mounted() {
    if !sysdeps::unix::is_root() {
        eprintln!("skipped: the volumes are mounted as root, as the installer runs (sudo <this test>)");
        return;
    }
    let (_phone, _img, attached, system, disk) = phone_disk("macos-mount");
    let table = disk.gpt.clone().unwrap();
    let efiesp = table.by_name("EFIESP").unwrap().clone();
    let dpp = table.by_name("DPP").unwrap().clone();
    let node = system.partition_node(&disk, &dpp).unwrap();

    // a FAT volume made by macOS itself: mounted to write, then to read
    tool("newfs_msdos", &["-v", "BANDIT", &node.replace("/dev/disk", "/dev/rdisk")]);
    assert!(!system.partition_mounted(&disk, &dpp).unwrap());
    with_mounted(&system, &disk, &dpp, "vfat", true, |root| {
        assert!(system.partition_mounted(&disk, &dpp).unwrap());
        std::fs::create_dir_all(root.join("EFI/boot")).unwrap();
        std::fs::write(root.join("EFI/boot/emmc_appsboot.mbn"), b"lk1st").unwrap();
        Ok(())
    })
    .unwrap();
    assert!(!system.partition_mounted(&disk, &dpp).unwrap(), "what the installer mounted, it unmounts");
    with_mounted(&system, &disk, &dpp, "vfat", false, |root| {
        assert_eq!(std::fs::read(root.join("EFI/boot/emmc_appsboot.mbn")).unwrap(), b"lk1st");
        assert!(std::fs::write(root.join("no.txt"), b"x").is_err(), "mounted read-only");
        Ok(())
    })
    .unwrap();
    assert!(!system.partition_mounted(&disk, &dpp).unwrap());

    // a volume that macOS mounted read-only comes back as one that can be written
    tool("diskutil", &["mount", "readOnly", &node]);
    with_mounted(&system, &disk, &dpp, "vfat", true, |root| {
        std::fs::write(root.join("second.txt"), b"written").unwrap();
        Ok(())
    })
    .unwrap();

    // a volume that macOS mounted is used where it is and left there; unmount_all takes every one away
    tool("diskutil", &["mount", &node]);
    with_mounted(&system, &disk, &dpp, "vfat", true, |root| {
        assert_eq!(std::fs::read(root.join("second.txt")).unwrap(), b"written");
        Ok(())
    })
    .unwrap();
    assert!(system.partition_mounted(&disk, &dpp).unwrap(), "a mount that was there stays");
    assert_eq!(system.unmount_all(&disk), Vec::<String>::new());
    assert!(!system.partition_mounted(&disk, &dpp).unwrap());

    // the EFIESP that the tests make up (fat.rs) is a volume for macOS too
    with_mounted(&system, &disk, &efiesp, "vfat", false, |root| {
        assert_eq!(std::fs::read(root.join("EFI/Microsoft/Boot/BCD")).unwrap(), b"a made-up hive");
        Ok(())
    })
    .unwrap();

    // with every volume unmounted the disk can be opened to write, as the restore of EFIESP does
    assert_eq!(system.unmount_all(&disk), Vec::<String>::new());
    drop(system.open_raw(&disk, true).unwrap());
    drop(attached);
}
