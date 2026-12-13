//! Mass storage tests: backup, firmware, boot chain and EFIESP restore on a disk image.
//!
//! The installer runs with --test and LUMIA_TEST_DISK pointing at a sparse image with the
//! phone's partition table (sysdeps::image::ImageSystem): FAT partitions are read and
//! written with mtools, MainOS (NTFS) is a folder given in LUMIA_TEST_DIRS. Nothing needs
//! root.
//!
//! The boot chain test runs on a made-up BCD hive (bcd::sample_bcd). No real BCD is shipped
//! with the tests (it comes from a phone): set LUMIA_TEST_BCD to the EFI/Microsoft/Boot/BCD
//! of a phone's EFIESP backup to run it on that one.
//!
//! Needs mtools (mcopy, mdir, mtype…): without it these tests do nothing.

mod common;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::LazyLock;

use bandit_installer::bcd::{self, BcdView};
use bandit_installer::testkit::{noise, PhoneDisk, PhoneSpec, LUMIA1520, LUMIA930};
use common::{read_part, readb, readt, sha, REPO};
use serde_json::Value;

struct Lab {
    tmp: PathBuf,
    root: PathBuf,
    mainos: PathBuf,
    /// The segments of the two firmware files in MainOS.
    adsp: Vec<Vec<u8>>,
    mba: Vec<Vec<u8>>,
    disks: Vec<(&'static str, PhoneDisk)>,
    /// The BCD of the "chain" disk, and whether it comes from a phone.
    bcd: Vec<u8>,
    real_bcd: bool,
}

/// A small ELF with program headers, enough for images::pil_split. Returns its segments.
fn fake_pil(path: &Path, segments: usize) -> Vec<Vec<u8>> {
    let (ph_off, ph_size) = (52u32, 32u32);
    let blobs: Vec<Vec<u8>> = (0..segments).map(|i| noise(&format!("{} {i}", path.display()), 64 + i)).collect();
    let mut data = b"\x7fELF\x01\x01\x01".to_vec();
    data.extend([0u8; 9]);
    for v in [2u16, 40] {
        data.extend(v.to_le_bytes());
    }
    for v in [1u32, 0, ph_off, 0, 0] {
        data.extend(v.to_le_bytes());
    }
    for v in [52u16, ph_size as u16, segments as u16, 0, 0, 0] {
        data.extend(v.to_le_bytes());
    }
    let mut off = ph_off + ph_size * segments as u32;
    for b in &blobs {
        for v in [1u32, off, 0, 0, b.len() as u32, b.len() as u32, 4, 0x1000] {
            data.extend(v.to_le_bytes());
        }
        off += b.len() as u32;
    }
    data.extend(blobs.concat());
    std::fs::write(path, data).unwrap();
    blobs
}

static LAB: LazyLock<Option<Lab>> = LazyLock::new(|| {
    if !common::have(&["mcopy", "mdir", "mtype", "mmd"]) {
        eprintln!("skipped: mtools is needed");
        return None;
    }
    let tmp = common::lab("mass");
    let root = tmp.join("installer");
    common::copy_tree(&Path::new(REPO).join("payload"), &root.join("payload"));
    std::fs::copy(Path::new(REPO).join("checksums.sha256"), root.join("checksums.sha256")).unwrap();

    let phone_bcd = std::env::var_os("LUMIA_TEST_BCD").filter(|p| Path::new(p).is_file()).map(|p| readb(Path::new(&p)));
    let real_bcd = phone_bcd.is_some();
    let bcd = phone_bcd.unwrap_or_else(|| bcd::sample_bcd(false));
    let disk =
        |table: &str, seed: &str, model: Option<&str>, bcd: &[u8]| PhoneDisk::windows(&PhoneSpec { table, seed, model, lk: None, bcd });
    // a phone not unlocked yet: WPinternals adds IS_UNLOCKED when it unlocks
    let locked: String = LUMIA1520.lines().filter(|r| !r.contains("IS_UNLOCKED")).map(|r| format!("{r}\n")).collect();
    let fake = b"not a real hive";
    let disks = vec![
        ("bandit", disk(LUMIA1520, "bandit", Some("RM-937"), fake)),
        ("martini", disk(LUMIA930, "martini", Some("RM-1045"), fake)),
        ("icon", disk(LUMIA930, "icon", Some("RM-927"), fake)),
        ("nodpp", disk(LUMIA1520, "nodpp", None, fake)),
        ("locked", disk(&locked, "locked", Some("RM-937"), fake)),
        ("chain", disk(LUMIA930, "chain", Some("RM-1045"), &bcd)),
    ];

    let mainos = tmp.join("MainOS");
    let drv = mainos.join("Windows/System32/DriverStore/FileRepository/qcadsp.inf_arm_x");
    std::fs::create_dir_all(&drv).unwrap();
    let adsp = fake_pil(&drv.join("QCADSP8974.MBN"), 3);
    // the modem MBA has a single segment and no hash segment, as on a real 930
    let mba = fake_pil(&drv.join("qcdsp1v28974.mbn"), 1);
    std::fs::write(drv.join("qcwlan8974cfg.dat"), b"wlan cfg").unwrap();
    let cfg = mainos.join("Windows/System32/config");
    std::fs::create_dir_all(&cfg).unwrap();
    for hive in ["SYSTEM", "SOFTWARE"] {
        std::fs::write(cfg.join(hive), format!("regf{hive}")).unwrap();
    }
    Some(Lab { tmp, root, mainos, adsp, mba, disks, bcd, real_bcd })
});

struct Case {
    dir: PathBuf,
    img: PathBuf,
    work: PathBuf,
    rc: i32,
    out: String,
}

fn command(lab: &Lab, case: &Path, action: &str, device: Option<&str>) -> Command {
    let mut cmd = common::installer(&lab.root, &case.join("work"));
    cmd.args(["--test", "--action", action, "--adb", "/bin/false", "--fastboot", "/bin/false"]);
    if let Some(device) = device {
        cmd.args(["--device", device]);
    }
    cmd.env("LUMIA_TEST_DISK", case.join("disk.img"))
        .env("LUMIA_TEST_DIRS", format!("MainOS={}", lab.mainos.display()))
        .env("MTOOLS_SKIP_CHECK", "1");
    cmd
}

fn run_installer(lab: &Lab, name: &str, action: &str, disk: &str, stdin: &str, device: Option<&str>) -> Case {
    let dir = lab.tmp.join("cases").join(name);
    std::fs::create_dir_all(&dir).unwrap();
    let img = dir.join("disk.img");
    lab.disks.iter().find(|d| d.0 == disk).unwrap().1.write(&img).unwrap();
    let (rc, out) = common::run(&mut command(lab, &dir, action, device), stdin, 900);
    std::fs::write(dir.join("out.txt"), &out).unwrap();
    Case { work: dir.join("work"), dir, img, rc, out }
}

impl Case {
    fn rc(&self, want: i32) -> &Case {
        assert_eq!(self.rc, want, "{}", self.out);
        self
    }

    fn says(&self, text: &str) -> &Case {
        assert!(self.out.contains(text), "{text:?} is not in:\n{}", self.out);
        self
    }

    fn silent_about(&self, text: &str) -> &Case {
        assert!(!self.out.contains(text), "{text:?} is in:\n{}", self.out);
        self
    }

    fn state(&self) -> Value {
        serde_json::from_str(&readt(&self.work.join("state.json"))).unwrap()
    }

    fn dirs(&self, sub: &str, prefix: &str) -> Vec<PathBuf> {
        let found = std::fs::read_dir(self.work.join(sub)).into_iter().flatten().flatten();
        found.filter(|e| e.file_name().to_string_lossy().starts_with(prefix)).map(|e| e.path()).collect()
    }

    fn only_dir(&self, sub: &str, prefix: &str) -> PathBuf {
        let mut hits = self.dirs(sub, prefix);
        assert_eq!(hits.len(), 1, "{hits:?}");
        hits.remove(0)
    }

    fn names(dir: &Path) -> Vec<String> {
        std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect()
    }
}

/// A file of a FAT partition of a disk image, read by mtools.
fn mtype(img: &Path, offset: u64, path: &str) -> Option<Vec<u8>> {
    let out = Command::new("mtype")
        .arg("-i")
        .arg(format!("{}@@{offset}", img.display()))
        .arg(format!("::{path}"))
        .env("MTOOLS_SKIP_CHECK", "1")
        .output()
        .unwrap();
    out.status.success().then_some(out.stdout)
}

// ------------------------------------------------------------------ backup

#[test]
fn backup_bandit() {
    let Some(lab) = LAB.as_ref() else { return };
    let c = run_installer(lab, "backup-bandit", "backup", "bandit", "n\n", Some("bandit"));
    c.rc(0).says("Phone RM-937: Lumia 1520 (bandit)");
    let bk = c.only_dir("backups", "telefono-");
    for name in ["DPP", "MODEM_FS1", "SSD", "EFIESP", "PLAT", "IS_UNLOCKED"] {
        assert!(readb(&bk.join("partizioni").join(format!("{name}.img"))) == read_part(&c.img, name, None), "{name}");
    }
    assert!(readb(&bk.join("gpt-primaria.bin")) == lab.disks[0].1.raw.primary());
    let info: Value = serde_json::from_str(&readt(&bk.join("gpt.json"))).unwrap();
    let saved: Vec<&str> = info["partitions"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|p| p["name"].as_str())
        .filter(|n| bk.join("partizioni").join(format!("{n}.img")).exists())
        .collect();
    assert!(!saved.contains(&"MainOS") && saved.contains(&"DPP"), "{saved:?}");
    assert!(!Case::names(&bk).iter().any(|f| f.contains("-full.img")));
    let st = c.state();
    let phone = &st["phones"][st["last"].as_str().unwrap()];
    assert_eq!((phone["device"].as_str(), phone["rm"].as_str()), (Some("bandit"), Some("RM-937")));
    assert!(phone["steps"].get("backup").is_some());
    assert!(readt(&bk.join("SHA256SUMS")).contains(&sha(&read_part(&c.img, "DPP", None))));
}

#[test]
fn backup_martini() {
    let Some(lab) = LAB.as_ref() else { return };
    let c = run_installer(lab, "backup-martini", "backup", "martini", "n\n", Some("martini"));
    c.rc(0).says("Phone RM-1045: Lumia 930 (martini)");
    let bk = c.only_dir("backups", "telefono-");
    assert!(readb(&bk.join("partizioni/DPP.img")) == read_part(&c.img, "DPP", None));
}

#[test]
fn wrong_profile_refused() {
    let Some(lab) = LAB.as_ref() else { return };
    let c = run_installer(lab, "backup-wrong", "backup", "bandit", "n\n", Some("martini"));
    c.rc(1).says("RM-937 (Lumia 1520 (bandit))").says("--device bandit");
    assert!(c.dirs("backups", "telefono-").is_empty());
}

#[test]
fn lumia_icon_refused() {
    let Some(lab) = LAB.as_ref() else { return };
    run_installer(lab, "backup-icon", "backup", "icon", "n\n", Some("martini")).rc(1).says("RM-927: not a supported model");
}

#[test]
fn unreadable_model_warns() {
    let Some(lab) = LAB.as_ref() else { return };
    run_installer(lab, "backup-nodpp", "backup", "nodpp", "n\n", Some("bandit")).rc(0).says("Could not read the phone model (DPP)");
}

#[test]
fn backup_full_image() {
    let Some(lab) = LAB.as_ref() else { return };
    let c = run_installer(lab, "backup-full", "backup", "martini", "y\n", Some("martini"));
    c.rc(0);
    let bk = c.only_dir("backups", "telefono-");
    let full: Vec<String> = Case::names(&bk).into_iter().filter(|f| f.starts_with("lumia-martini-full.img")).collect();
    assert_eq!(full.len(), 1, "{:?}", Case::names(&bk));
    // the image unpacks to the whole disk: its start is the partition table
    let packed = std::fs::File::open(bk.join(&full[0])).unwrap();
    let mut start = vec![0u8; 34 * 512];
    std::io::Read::read_exact(&mut zstd::Decoder::new(packed).unwrap(), &mut start).unwrap();
    assert!(start == lab.disks[1].1.raw.primary());
}

#[test]
fn full_refuses_locked_phone_first() {
    let Some(lab) = LAB.as_ref() else { return };
    let c = run_installer(lab, "full-locked", "full", "locked", "", Some("bandit"));
    // nothing else was asked or checked
    c.rc(1).says("The phone is not unlocked (no IS_UNLOCKED)").silent_about("Checking TWRP").silent_about("Phone backup");
    assert!(c.dirs("backups", "telefono-").is_empty());
}

#[test]
fn full_accepts_prepared_phone() {
    let Some(lab) = LAB.as_ref() else { return };
    let c = run_installer(lab, "full-prepared", "full", "bandit", "", Some("bandit"));
    // then goes on (stops later: no TWRP in this test)
    c.says("Preparation done: phone unlocked and in mass storage").says("Checking TWRP");
}

// ------------------------------------------------------------------ firmware

#[test]
fn firmware() {
    let Some(lab) = LAB.as_ref() else { return };
    let c = run_installer(lab, "firmware", "firmware", "martini", "", Some("martini"));
    c.rc(0).says("qcdsp1v28974.mbn -> mba.b00").says("qcwcnss8974.mbn not found");
    let fw = c.only_dir("private", "firmware-");
    assert_eq!(readb(&fw.join("acpi/ACPI/dsdt.aml")), b"DSDTmartini");
    assert_eq!(readb(&fw.join("registro/SYSTEM")), b"regfSYSTEM");
    let split = fw.join("split");
    for (i, blob) in lab.adsp.iter().enumerate() {
        assert_eq!(&readb(&split.join(format!("adsp.b{i:02}"))), blob);
    }
    assert_eq!(readb(&split.join("adsp.mdt")), [&lab.adsp[0][..], &lab.adsp[1][..]].concat());
    assert_eq!(readb(&split.join("mba.b00")), lab.mba[0]);
    assert!(!split.join("mba.mdt").exists());
    fn any_file(dir: &Path, name: &str) -> bool {
        std::fs::read_dir(dir).unwrap().flatten().any(|e| {
            if e.path().is_dir() {
                any_file(&e.path(), name)
            } else {
                e.file_name().to_string_lossy().to_lowercase() == name
            }
        })
    }
    assert!(any_file(&fw.join("stock"), "qcwlan8974cfg.dat"));
}

// ------------------------------------------------------------------ modes

#[test]
fn full_mode_locked_for_martini() {
    let Some(lab) = LAB.as_ref() else { return };
    run_installer(lab, "full-martini", "full", "martini", "", Some("martini"))
        .rc(1)
        .says("The Full mode is not available yet for the Lumia 930 (martini)");
}

#[test]
fn full_mode_opens_for_martini_testers() {
    let Some(lab) = LAB.as_ref() else { return };
    let dir = lab.tmp.join("cases").join("full-martini-untested");
    std::fs::create_dir_all(&dir).unwrap();
    lab.disks.iter().find(|d| d.0 == "martini").unwrap().1.write(&dir.join("disk.img")).unwrap();
    let mut cmd = command(lab, &dir, "full", Some("martini"));
    cmd.arg("--allow-untested");
    let (_, out) = common::run(&mut cmd, "", 900);
    assert!(out.contains("Not yet run end to end on this phone: this is a test (--allow-untested)."), "{out}");
    assert!(!out.contains("not available yet for the Lumia 930"), "{out}");
}

#[test]
fn clean_mode_open_for_martini() {
    let Some(lab) = LAB.as_ref() else { return };
    run_installer(lab, "clean-martini", "clean", "martini", "", Some("martini")).silent_about("not available yet for the Lumia 930");
}

#[test]
fn martini_phase2_offers_the_twrp_download() {
    let Some(lab) = LAB.as_ref() else { return };
    let c = run_installer(lab, "phase2-martini", "phase2", "martini", "", Some("martini"));
    c.rc(1).says("Download TWRP?").says("releases/download/twrp-martini-20261212/twrp-3.7.0_9-2-martini.img");
}

// ------------------------------------------------------------------ boot chain

#[test]
fn chain_refuses_fake_bcd() {
    let Some(lab) = LAB.as_ref() else { return };
    let c = run_installer(lab, "chain-fake-bcd", "chain", "martini", "", Some("martini"));
    c.rc(1);
    assert!(read_part(&c.img, "EFIESP", None) == lab.disks[1].1.part("EFIESP"), "EFIESP was changed");
}

#[test]
fn chain_and_restore_martini() {
    let Some(lab) = LAB.as_ref() else { return };
    let disk = &lab.disks.iter().find(|d| d.0 == "chain").unwrap().1;
    let before = disk.part("EFIESP");
    let efiesp = disk.offset("EFIESP");
    // form: lk1st variant 1 (0x7CC00000), then four fields left at their defaults
    // (Android at power-on, volume down -> Windows, not Android only, no menu); INSTALL; no restart now
    let c = run_installer(lab, "chain", "chain", "chain", "1\n\n\n\n\nINSTALL\nn\n", Some("martini"));
    c.rc(0).says("entry 0x7cc00000");
    let payload = Path::new(REPO).join("payload");
    // the warning about a build nobody has booted yet follows what the kit says of this one
    let kit: Value = serde_json::from_str(&readt(&payload.join("payload.json"))).unwrap();
    let variant = kit["devices"]["martini"]["lk1st"].as_array().unwrap().iter().find(|e| e["id"] == "base-7cc").unwrap();
    assert_eq!(c.out.contains("has never been tried on a Lumia 930"), variant["status"] != "verified", "{}", c.out);
    assert!(mtype(&c.img, efiesp, "/emmc_appsboot.mbn").unwrap() == readb(&payload.join("martini/lk1st/base-7cc/emmc_appsboot.mbn")));
    assert!(mtype(&c.img, efiesp, "/Windows/System32/Boot/bootshim.efi").unwrap() == readb(&payload.join("bootshim/BootShim.efi")));
    let view = BcdView::from_bytes(mtype(&c.img, efiesp, "/EFI/Microsoft/Boot/BCD").unwrap()).unwrap();
    let old = BcdView::from_bytes(lab.bcd.clone()).unwrap();
    assert_eq!(view.bootshim_entries().len(), 1);
    assert_eq!(view.default(), view.bootshim_entries()[0]);
    let targets = |key: u32| view.actions().into_iter().filter(|a| a.0 == key).flat_map(|a| a.2).collect::<Vec<_>>();
    let volup: Vec<String> =
        targets(bcd::KEY_VOLUP).iter().map(|g| view.path(g).to_lowercase().rsplit('\\').next().unwrap().to_string()).collect();
    assert_eq!(volup, ["ffuloader.efi"]);
    assert_eq!(
        targets(bcd::KEY_VOLDOWN),
        [old.default()],
        "volume down starts what was the default{}",
        if lab.real_bcd { " (phone BCD)" } else { "" }
    );
    let bk = c.only_dir("backups", "efiesp-");
    assert!(readb(&bk.join("efiesp-partition.img")) == before);
    assert!(read_part(&c.img, "EFIESP", None) != before);

    // restore the whole partition image, in the same work folder, on the disk the chain step
    // wrote: EFIESP byte for byte as before
    let mut cmd = command(lab, &c.dir, "restore", Some("martini"));
    cmd.env_remove("LUMIA_TEST_DIRS");
    let (rc, out) = common::run(&mut cmd, "1\n2\nRESTORE\n", 900);
    assert_eq!(rc, 0, "{out}");
    assert!(read_part(&c.img, "EFIESP", None) == before, "EFIESP is not as before:\n{out}");
}
