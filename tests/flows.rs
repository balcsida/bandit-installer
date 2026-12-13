//! Flow tests: the Full, Clean and Update modes against a fake phone (no real device).
//!
//! The installer runs in --text mode with --adb/--fastboot pointing at the fake phone
//! (tests/fake/fakephone.rs), a simulated Lumia 1520 whose eMMC is a sparse disk image with
//! the real 1520 partition table. Every adb/fastboot call goes to the fake; USB scanning is
//! switched off (BANDIT_NO_USB_SCAN). The installer's folder is a temporary one, with the
//! payload and a checksums.sha256 that pins the fake TWRP image.

mod common;

use std::collections::BTreeSet;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};

use bandit_installer::core::{Error, Kit, State, Ui};
use bandit_installer::phone::Phone;
use bandit_installer::steps::{Ctx, Opts};
use bandit_installer::testkit::{
    boot_image, fat_tree, noise, PhoneDisk, PhoneSpec, BT_MAC, DISK_SECTORS, LUMIA1520, MODEM_PARTS, WLAN_MACS,
};
use bandit_installer::{android, devices, fat, layout, sysdeps};
use common::{read_gpt, read_part, readb, readt, sha, QuietUi, REPO};
use serde_json::{json, Value};

struct Lab {
    tmp: PathBuf,
    /// The installer's folder: payload and checksums.sha256.
    root: PathBuf,
    adb: PathBuf,
    fastboot: PathBuf,
    twrp: PathBuf,
    twrp_sha: String,
    other_twrp: PathBuf,
    martini_twrp: PathBuf,
    rom: PathBuf,
    rom_sha: String,
    /// boot.img of the ROM.
    boot: Vec<u8>,
    other_rom: PathBuf,
    nometa_rom: PathBuf,
    lk: Vec<u8>,
    windows: PhoneDisk,
    android: PhoneDisk,
    android930: PhoneDisk,
    guid: String,
}

fn make_rom(tmp: &Path, name: &str, devices: Option<&str>, folder: &str) -> PathBuf {
    let dir = tmp.join(folder);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(name);
    let mut z = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
    let options = zip::write::SimpleFileOptions::default();
    let mut put = |name: &str, data: &[u8]| {
        z.start_file(name, options).unwrap();
        z.write_all(data).unwrap();
    };
    if let Some(devices) = devices {
        put("META-INF/com/android/metadata", format!("ota-type=BLOCK\npost-sdk-level=30\npre-device={devices}\n").as_bytes());
    }
    put("META-INF/com/google/android/update-binary", b"fake");
    put("boot.img", &boot_image("rom", 3 * 4096));
    put("system.new.dat.br", &noise(&format!("system {folder}"), 4096));
    z.finish().unwrap();
    let mut sums = std::fs::OpenOptions::new().append(true).create(true).open(dir.join("SHA256SUMS")).unwrap();
    writeln!(sums, "{}  {name}", sha(&readb(&path))).unwrap();
    path
}

static LAB: LazyLock<Lab> = LazyLock::new(|| {
    let tmp = common::lab("flows");
    let root = tmp.join("installer");
    common::copy_tree(&Path::new(REPO).join("payload"), &root.join("payload"));
    let (adb, fastboot) = common::fake_tools(&tmp.join("fake"));
    let image = |name: &str, tag: &str| {
        let path = tmp.join(name);
        std::fs::write(&path, boot_image(tag, 12288)).unwrap();
        path
    };
    let twrp = image(devices::BANDIT.twrp_name, "twrp");
    let twrp_sha = sha(&readb(&twrp));
    let other_twrp = image("twrp-other.img", "other");
    // a TWRP pinned for another phone
    let martini_twrp = image("twrp-3.7.0_9-2-martini.img", "twrp-martini");
    let pins = format!("# test\n{twrp_sha}  {}\n{}  twrp-3.7.0_9-2-martini.img\n", devices::BANDIT.twrp_name, sha(&readb(&martini_twrp)));
    std::fs::write(root.join(android::CHECKSUMS), pins).unwrap();

    let rom = make_rom(&tmp, "lineage-18.1-20261102-UNOFFICIAL-bandit.zip", Some("bandit,RM-937,RM-938,RM-939,RM-940"), "rom");
    let other_rom = make_rom(&tmp, "lineage-18.1-20261102-UNOFFICIAL-talkman.zip", Some("talkman"), "other");
    // a ROM without OTA metadata
    let nometa_rom = make_rom(&tmp, "lineage-18.1-20261102-UNOFFICIAL-bandit.zip", None, "nometa");

    let lk = readb(&Path::new(REPO).join("payload/bandit/lk1st/base-0ff/emmc_appsboot.mbn"));
    let windows =
        PhoneDisk::windows(&PhoneSpec { table: LUMIA1520, seed: "flows", model: Some("RM-937"), lk: Some(&lk), bcd: b"not a real hive" });
    let android = windows.with_android_table();
    // the same Android layout, but the DPP of a Lumia 930: a phone that is not the chosen one
    let mut android930 = android.clone();
    android930.put("DPP", fat_tree(android.size("DPP"), &[("Nokia/product.dat", b"TYPE:RM-1045\r\nLPSN:TEST0002\r\n")]));
    let guid = bandit_installer::gpt::guid_text(&windows.raw.disk_guid);
    Lab {
        rom_sha: sha(&readb(&rom)),
        boot: boot_image("rom", 3 * 4096),
        tmp,
        root,
        adb,
        fastboot,
        twrp,
        twrp_sha,
        other_twrp,
        martini_twrp,
        rom,
        other_rom,
        nometa_rom,
        lk,
        windows,
        android,
        android930,
        guid,
    }
});

/// One run of the installer against the fake phone.
struct Case {
    dir: PathBuf,
    rc: i32,
    out: String,
}

#[derive(Default)]
struct Setup<'a> {
    stdin: &'a str,
    /// "android" (default), "android930" or "windows"
    disk: &'a str,
    /// state of the phone: "device" (default), "fastboot"…
    phone: &'a str,
    env: &'a [(&'a str, &'a str)],
    args: &'a [&'a str],
    steps: Option<Value>,
}

fn run_installer(name: &str, mode: &str, setup: Setup) -> Case {
    let lab = &*LAB;
    let dir = lab.tmp.join("cases").join(name);
    std::fs::create_dir_all(&dir).unwrap();
    let disk = match setup.disk {
        "" | "android" => &lab.android,
        "android930" => &lab.android930,
        _ => &lab.windows,
    };
    disk.write(&dir.join("disk.img")).unwrap();
    std::fs::write(dir.join("state"), if setup.phone.is_empty() { "device" } else { setup.phone }).unwrap();
    let work = dir.join("work");
    std::fs::create_dir_all(&work).unwrap();
    if let Some(steps) = setup.steps {
        let state = json!({"phones": {lab.guid.as_str(): {"steps": steps}}, "last": lab.guid});
        std::fs::write(work.join("state.json"), state.to_string()).unwrap();
    }
    let mut cmd = common::installer(&lab.root, &work);
    cmd.args(["--mode", mode, "--adb"]).arg(&lab.adb).arg("--fastboot").arg(&lab.fastboot);
    if !setup.args.contains(&"--twrp") {
        cmd.arg("--twrp").arg(&lab.twrp);
    }
    if !setup.args.contains(&"--rom") {
        cmd.arg("--rom").arg(&lab.rom);
    }
    cmd.args(setup.args);
    cmd.env("FAKE_STATE", &dir).env("LUMIA_USB_STEADY_S", "0");
    for key in [
        "FAKE_SERIAL",
        "FAKE_INSTALLED",
        "FAKE_SIDELOAD_FAIL",
        "FAKE_SIDELOAD_LOST",
        "FAKE_REREAD_BUSY",
        "FAKE_BOOT_BAD",
        "FAKE_MOUNTED",
        "FAKE_NO_HEAD",
        "FAKE_ORS_DOWN",
        "FAKE_CRLF",
        "FAKE_HAND_SIDELOAD",
        "BANDIT_TWRP_WAIT_S",
    ] {
        cmd.env_remove(key);
    }
    cmd.envs(setup.env.iter().copied());
    let (rc, out) = common::run(&mut cmd, setup.stdin, 600);
    std::fs::write(dir.join("out.txt"), &out).unwrap();
    Case { dir, rc, out }
}

impl Case {
    fn file(&self, name: &str) -> String {
        std::fs::read_to_string(self.dir.join(name)).unwrap_or_default()
    }

    fn disk(&self) -> PathBuf {
        self.dir.join("disk.img")
    }

    fn rc(&self, want: i32) -> &Case {
        assert_eq!(self.rc, want, "{}", self.out);
        self
    }

    fn says(&self, text: &str) -> &Case {
        assert!(self.out.contains(text), "{text:?} is not in:\n{}", self.out);
        self
    }

    fn installed(&self) -> &Case {
        assert_eq!(self.file("installed").split_whitespace().collect::<Vec<_>>(), ["sideload", LAB.rom_sha.as_str()], "{}", self.out);
        assert!(read_part(&self.disk(), "boot", Some(LAB.boot.len())) == LAB.boot, "the boot partition is not boot.img");
        assert_eq!(self.file("rebooted").split_whitespace().last(), Some("system"));
        assert_eq!(self.file("state"), "off");
        self
    }

    fn untouched(&self) -> &Case {
        let calls = self.file("calls.log");
        assert!(!calls.contains("fastboot boot") && !calls.contains("reboot"), "{calls}");
        self
    }

    fn steps(&self) -> Value {
        let state: Value = serde_json::from_str(&readt(&self.dir.join("work/state.json"))).unwrap();
        state["phones"][LAB.guid.as_str()]["steps"].clone()
    }

    fn has_windows(&self) -> &Case {
        assert!(read_gpt(&self.disk()).has("MainOS"), "MainOS is gone");
        self
    }

    /// The names in the `provisioned` folder phase 2 left in the work folder.
    fn provisioned(&self) -> Vec<String> {
        let mut found = Vec::new();
        for entry in std::fs::read_dir(self.dir.join("work/backups")).into_iter().flatten().flatten() {
            let pdir = entry.path().join("provisioned");
            if entry.file_name().to_string_lossy().starts_with("phase2-") && pdir.is_dir() {
                found = std::fs::read_dir(pdir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
            }
        }
        found.sort();
        found
    }

    fn phase2_disk(&self) -> &Case {
        let img = self.disk();
        let g = read_gpt(&img);
        for gone in ["MainOS", "Data", "MMOS"] {
            assert!(!g.has(gone), "{gone} is still there");
        }
        let want = layout::make_plan(&LAB.windows.raw, None).unwrap();
        let android: Vec<&str> = layout::ANDROID_LAYOUT.iter().map(|l| l.0).collect();
        let got: BTreeSet<(usize, String, u64, u64)> = g
            .partitions
            .iter()
            .filter(|p| android.contains(&p.name.as_str()))
            .map(|p| (p.index as usize, p.name.clone(), p.first, p.last))
            .collect();
        let planned: BTreeSet<(usize, String, u64, u64)> =
            want.created.iter().map(|c| (c.slot, c.name.to_string(), c.first, c.last)).collect();
        assert_eq!(got, planned);
        assert!(
            fat::FatImage::new(read_part(&img, "aboot", None)).unwrap().read("emmc_appsboot.mbn").unwrap() == LAB.lk,
            "lk1st is not in aboot"
        );
        for (src, dst) in [("MODEM_FS1", "modemst1"), ("MODEM_FS2", "modemst2"), ("MODEM_FSC", "fsc"), ("MODEM_FSG", "fsg"), ("SSD", "ssd")]
        {
            let data = LAB.windows.part(src);
            assert!(read_part(&img, dst, Some(data.len())) == data, "{dst} is not a copy of {src}");
        }
        assert_eq!(read_part(&img, "persistent", Some(4096)), vec![0u8; 4096]);
        let persist = self.dir.join("persist");
        let macs: String = WLAN_MACS.iter().enumerate().map(|(i, m)| format!("Intf{i}MacAddress={m}\n")).collect();
        assert_eq!(readt(&persist.join("wlan_mac.bin")), macs);
        assert_eq!(readt(&persist.join("bdaddr.txt")), "0C:1D:2E:3F:4A:5B\n");
        assert_eq!(BT_MAC, "0C1D2E3F4A5B");
        assert!(readb(&persist.join("WCNSS_qcom_wlan_nv.bin")) == noise("flows/clpc", 29816), "the Wi-Fi calibration differs");
        let ext4 = layout::ANDROID_LAYOUT.iter().filter(|l| l.2 == "ext4").count();
        assert_eq!(self.file("formatted").split_whitespace().count(), ext4 - 1, "every ext4 partition but persistent");
        self
    }
}

fn full_steps(default: &str) -> Option<Value> {
    let t = "2026-11-02T10:00:00";
    Some(json!({
        "backup": {"time": t, "path": LAB.tmp.join("no-backup"), "full": true},
        "firmware": {"time": t},
        "chain": {"time": t, "options": {"default": default, "android_only": default == "android"}},
        "lk1st": {"time": t, "product": "lk1st-msm8974"},
    }))
}

fn windows_in_lk1st<'a>() -> Setup<'a> {
    Setup { stdin: "ERASE WINDOWS\n", disk: "windows", phone: "fastboot", steps: full_steps("android"), ..Setup::default() }
}

// ------------------------------------------------------------------ Update

#[test]
fn update_from_android() {
    let c = run_installer("update", "update", Setup::default());
    c.rc(0).says("Phone RM-937: Lumia 1520 (bandit)").installed();
    assert!(c.file("calls.log").contains("adb reboot bootloader"));
    assert_eq!(c.file("booted-image"), LAB.twrp_sha);
    assert_eq!(c.file("wiped"), "");
    assert!(c.steps().get("rom").is_some());
    assert_eq!(c.steps()["rom"]["sha256"], LAB.rom_sha.as_str());
}

#[test]
fn update_from_fastboot() {
    let c = run_installer("update-fb", "update", Setup { phone: "fastboot", ..Setup::default() });
    c.rc(0).installed();
    assert!(!c.file("calls.log").contains("adb reboot bootloader"));
}

#[test]
fn update_other_system_refused() {
    let c = run_installer(
        "update-other",
        "update",
        Setup { stdin: "no\n", env: &[("FAKE_INSTALLED", "sdk=33 lineage=20.0 device=cityman")], ..Setup::default() },
    );
    c.rc(1).says("not LineageOS 18.1 for bandit");
    assert_eq!(c.file("installed"), "");
}

#[test]
fn update_unreadable_system_confirmed() {
    run_installer("update-none", "update", Setup { stdin: "UPDATE\n", env: &[("FAKE_INSTALLED", "none")], ..Setup::default() })
        .rc(0)
        .installed();
}

#[test]
fn update_without_head_c() {
    run_installer("update-nohead", "update", Setup { env: &[("FAKE_NO_HEAD", "1")], ..Setup::default() }).rc(0).installed();
}

#[test]
fn update_when_exec_out_changes_line_ends() {
    // older adb builds on Windows: binary reads must still be exact there
    let c = run_installer("update-crlf", "update", Setup { env: &[("FAKE_CRLF", "1")], ..Setup::default() });
    if cfg!(windows) {
        c.rc(0).says("Phone RM-937: Lumia 1520 (bandit)").installed();
    }
}

#[test]
fn update_sideload_retry() {
    let c = run_installer("update-retry", "update", Setup { env: &[("FAKE_SIDELOAD_LOST", "1")], ..Setup::default() });
    c.rc(0).installed();
    assert_eq!(c.file("n-twrp-sideload").trim(), "2");
}

#[test]
fn update_word_in_lower_case_asked_again() {
    let c = run_installer(
        "update-lower",
        "update",
        Setup { stdin: "update\nUPDATE\n", env: &[("FAKE_INSTALLED", "none")], ..Setup::default() },
    );
    c.rc(0).says("Type UPDATE in capital letters").installed();
}

#[test]
fn update_twrp_never_takes_commands() {
    let c = run_installer(
        "update-ors-down",
        "update",
        Setup { env: &[("FAKE_ORS_DOWN", "1"), ("BANDIT_TWRP_WAIT_S", "60")], ..Setup::default() },
    );
    c.rc(1)
        .says("TWRP does not take commands yet (adb said: TWRP does not appear to be running")
        .says("did not start within 60 s (last adb answer:")
        .says("adb devices:");
    assert_eq!(c.file("installed"), "");
}

#[test]
fn update_sideload_started_by_hand() {
    // ADB Sideload started on the phone's screen while the installer waits for TWRP: the shell is
    // closed ("error: closed"). The installer says so, waits for Cancel on the phone and goes on.
    let c = run_installer("update-hand-sideload", "update", Setup { env: &[("FAKE_HAND_SIDELOAD", "1")], ..Setup::default() });
    c.rc(0).says("TWRP is in ADB Sideload mode").says("press Cancel on the phone").says("TWRP is out of ADB Sideload mode").installed();
    assert!(!c.out.contains("is not root"), "{}", c.out);
}

#[test]
fn update_usb_is_steady_without_sys_usb_state() {
    // the fake answers as TWRP 3.7.0_9-2 does on an RM-1045: sys.usb.state is never set
    let c = run_installer("update-steady", "update", Setup::default());
    c.rc(0).installed();
    assert!(!c.out.contains("did not settle"), "{}", c.out);
}

#[test]
fn update_install_failed() {
    let c = run_installer("update-fail", "update", Setup { env: &[("FAKE_SIDELOAD_FAIL", "1")], ..Setup::default() });
    c.rc(1).says("ROM installation failed");
    assert_eq!(c.file("state"), "recovery");
}

#[test]
fn update_boot_mismatch() {
    let c = run_installer("update-boot", "update", Setup { env: &[("FAKE_BOOT_BAD", "1")], ..Setup::default() });
    c.rc(1).says("does not match boot.img");
    assert_eq!(c.file("state"), "recovery");
}

#[test]
fn bad_rom_checksum() {
    let zeros = "0".repeat(64);
    run_installer("bad-rom", "update", Setup { args: &["--rom-sha256", &zeros], ..Setup::default() })
        .rc(1)
        .says("does not match its checksum")
        .untouched();
}

#[test]
fn rom_for_other_device() {
    let rom = LAB.other_rom.to_string_lossy();
    run_installer("other-dev", "update", Setup { args: &["--rom", &rom], ..Setup::default() })
        .rc(1)
        .says("not for the Lumia 1520 (bandit)")
        .untouched();
}

#[test]
fn rom_without_metadata() {
    let rom = LAB.nometa_rom.to_string_lossy();
    run_installer("no-meta", "update", Setup { args: &["--rom", &rom], ..Setup::default() })
        .rc(1)
        .says("does not say which phone it is for")
        .untouched();
}

#[test]
fn twrp_of_other_phone() {
    let twrp = LAB.martini_twrp.to_string_lossy();
    run_installer("twrp-930", "update", Setup { args: &["--twrp", &twrp], ..Setup::default() })
        .rc(1)
        .says("a TWRP for another phone")
        .untouched();
}

#[test]
fn twrp_not_pinned() {
    let twrp = LAB.other_twrp.to_string_lossy();
    run_installer("bad-twrp", "update", Setup { args: &["--twrp", &twrp], ..Setup::default() })
        .rc(1)
        .says("is not the expected file")
        .untouched();
}

#[test]
fn update_on_wrong_phone() {
    let c = run_installer("wrong-phone", "update", Setup { disk: "android930", ..Setup::default() });
    c.rc(1).says("The phone is an RM-1045 (Lumia 930 (martini))");
    assert_eq!(c.file("installed"), "");
    assert!(!c.file("calls.log").contains("sideload"));
}

#[test]
fn clean_on_wrong_phone() {
    let c = run_installer("wrong-phone-clean", "clean", Setup { stdin: "ERASE\n", disk: "android930", ..Setup::default() });
    c.rc(1).says("RM-1045");
    assert_eq!(c.file("wiped"), "");
}

// ------------------------------------------------------------------ Clean

#[test]
fn clean() {
    let c = run_installer("clean", "clean", Setup { stdin: "ERASE\n", ..Setup::default() });
    c.rc(0).installed();
    assert_eq!(c.file("wiped").lines().collect::<Vec<_>>(), ["format data", "wipe cache", "wipe dalvik"]);
}

#[test]
fn clean_not_confirmed() {
    let c = run_installer("clean-stop", "clean", Setup { stdin: "nope\n", ..Setup::default() });
    c.rc(1);
    assert_eq!((c.file("wiped"), c.file("installed")), (String::new(), String::new()));
}

#[test]
fn clean_on_windows_layout() {
    let c = run_installer("clean-win", "clean", Setup { stdin: "ERASE\n", disk: "windows", phone: "fastboot", ..Setup::default() });
    c.rc(1).says("use the Full mode");
    assert_eq!(c.file("wiped"), "");
}

// ------------------------------------------------------------------ Full (phase 2)

#[test]
fn full_from_lk1st() {
    let c = run_installer("full", "full", windows_in_lk1st());
    c.rc(0).phase2_disk().installed();
    assert_eq!(c.provisioned().len(), 12, "11 partitions and SHA256SUMS");
    assert_eq!(c.file("calls.log").matches("fastboot boot").count(), 2, "phase 2, then the ROM");
    assert_eq!(c.file("wiped").lines().collect::<Vec<_>>(), ["format data", "wipe cache", "wipe dalvik"]);
    let steps = c.steps();
    for key in ["p2-provisioned", "p2-gpt", "phase2", "rom"] {
        assert!(steps.get(key).is_some(), "{key} is not in {steps}");
    }
    // what phase 2 keeps on the PC
    let folder = PathBuf::from(steps["phase2"]["folder"].as_str().unwrap());
    let plan: Value = serde_json::from_str(&readt(&folder.join("plan.json"))).unwrap();
    assert_eq!(plan["sectors"], DISK_SECTORS);
    assert_eq!(plan["removed"].as_array().unwrap().len(), 3);
    assert_eq!(plan["created"][0], json!([26, "aboot", 249856, 251903, "fat16"]));
    assert_eq!(readb(&folder.join("gpt-primary-before.bin")), LAB.windows.raw.primary());
    for name in MODEM_PARTS {
        assert!(readb(&folder.join("provisioned").join(format!("{name}.bin"))) == LAB.windows.part(name), "{name}");
    }
}

#[test]
fn full_not_confirmed() {
    let c = run_installer("full-stop", "full", Setup { stdin: "no\n", ..windows_in_lk1st() });
    c.rc(1).has_windows();
    assert_eq!(c.provisioned().len(), 12, "the backup is made before asking");
    assert_eq!(c.file("wiped"), "");
}

#[test]
fn full_refuses_mounted_emmc() {
    run_installer("full-mounted", "full", Setup { env: &[("FAKE_MOUNTED", "1")], ..windows_in_lk1st() })
        .rc(1)
        .says("eMMC partitions mounted")
        .has_windows();
}

#[test]
fn full_refuses_windows_default() {
    run_installer("full-windefault", "full", Setup { steps: full_steps("windows"), ..windows_in_lk1st() })
        .rc(1)
        .says("not the default entry")
        .has_windows();
}

#[test]
fn full_reread_busy() {
    let c = run_installer("full-busy", "full", Setup { env: &[("FAKE_REREAD_BUSY", "1"), ("FAKE_NO_HEAD", "1")], ..windows_in_lk1st() });
    c.rc(0).phase2_disk().installed();
    assert_eq!(c.file("calls.log").matches("fastboot boot").count(), 3, "phase 2, again after the table, ROM");
}

#[test]
fn full_resume_after_table() {
    let c = run_installer(
        "full-resume",
        "full",
        Setup { stdin: "", disk: "android", phone: "fastboot", steps: full_steps("android"), ..Setup::default() },
    );
    c.rc(0).says("phase 2 was interrupted").installed();
    let data = LAB.windows.part("MODEM_FS1");
    assert!(read_part(&c.disk(), "modemst1", Some(data.len())) == data);
}

// ------------------------------------------------------------------ the twrp folder

thread_local! {
    static DOWNLOADS: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
}

fn new_twrp() -> Vec<u8> {
    boot_image("twrp-new", 12288)
}

fn fake_download(_ui: &dyn Ui, url: &str, dest: &Path) -> bandit_installer::core::Result<()> {
    DOWNLOADS.with(|d| d.borrow_mut().push(url.to_string()));
    std::fs::write(dest, new_twrp()).unwrap();
    Ok(())
}

/// Which image of the twrp folder the installer takes when no --twrp is given.
struct TwrpFolder {
    root: PathBuf,
    ui: Arc<QuietUi>,
    ctx: Ctx,
}

impl TwrpFolder {
    fn new(name: &str) -> TwrpFolder {
        let root = LAB.tmp.join("twrp-folder").join(name);
        std::fs::create_dir_all(root.join("twrp")).unwrap();
        std::fs::write(root.join(android::CHECKSUMS), format!("{}  {}\n", sha(&new_twrp()), devices::BANDIT.twrp_name)).unwrap();
        let system = sysdeps::get_system(&root, false);
        let phone = Arc::new(Phone::new(system.clone(), Some(LAB.adb.clone()), Some(LAB.fastboot.clone()), None));
        let state = Arc::new(State::load(&root.join("state.json")));
        let kit = Arc::new(Kit::load(&Path::new(REPO).join("payload")).unwrap());
        let ui = Arc::new(QuietUi::new());
        let opts = Opts { device: Some("bandit".into()), ..Opts::default() };
        let mut ctx = Ctx::new(&root, &root.join("work"), system, phone, state, &kit, ui.clone(), opts).unwrap();
        ctx.download = fake_download;
        TwrpFolder { root, ui, ctx }
    }

    fn put(&self, name: &str, data: &[u8]) {
        std::fs::write(self.root.join("twrp").join(name), data).unwrap();
    }

    fn downloads(&self) -> Vec<String> {
        DOWNLOADS.with(|d| d.borrow().clone())
    }
}

#[test]
fn twrp_folder_older_image_left_in_folder() {
    // the image of an earlier installer is not pinned any more: skipped, the current one is downloaded
    let mut t = TwrpFolder::new("older");
    t.put("twrp-3.7.0_9-1-bandit.img", &boot_image("twrp-old", 12288));
    let path = android::resolve_twrp(&mut t.ctx).unwrap();
    assert_eq!(path.file_name().unwrap().to_string_lossy(), devices::BANDIT.twrp_name);
    assert_eq!(t.downloads(), [devices::BANDIT.twrp_url]);
    assert_eq!(t.ui.asked(), 1);
    assert_eq!(t.ctx.twrp, Some(path));
}

#[test]
fn twrp_folder_pinned_image_under_another_name() {
    let mut t = TwrpFolder::new("renamed");
    t.put("twrp-copy-bandit.img", &new_twrp());
    let path = android::resolve_twrp(&mut t.ctx).unwrap();
    assert_eq!(path.file_name().unwrap().to_string_lossy(), "twrp-copy-bandit.img");
    assert_eq!(t.downloads(), Vec::<String>::new());
}

#[test]
fn twrp_folder_wrong_file_with_the_expected_name() {
    let mut t = TwrpFolder::new("wrong");
    t.put(devices::BANDIT.twrp_name, &boot_image("twrp-old", 12288));
    assert!(matches!(android::resolve_twrp(&mut t.ctx), Err(Error::Abort(text)) if text.contains("is not the expected file")));
    assert_eq!(t.downloads(), Vec::<String>::new());
}
