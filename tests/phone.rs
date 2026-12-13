//! adb and fastboot as the installer drives them, against the fake phone.
//!
//! One test: the fake finds its state through FAKE_STATE, which belongs to the whole process.

mod common;

use std::path::Path;
use std::sync::Arc;

use bandit_installer::phone::{Phone, MIN_ADB};
use bandit_installer::sysdeps;
use bandit_installer::testkit::{PhoneDisk, PhoneSpec, LUMIA1520};

#[test]
fn tools_and_binary_reads() {
    let tmp = common::lab("phone");
    let root = tmp.join("installer");
    let (adb, fastboot) = common::fake_tools(&root.join("tools").join("platform-tools"));
    let state = tmp.join("state");
    std::fs::create_dir_all(&state).unwrap();
    std::env::set_var("FAKE_STATE", &state);
    std::env::set_var("BANDIT_NO_USB_SCAN", "1");
    std::env::remove_var("ANDROID_SERIAL");
    let system = sysdeps::get_system(&root, false);
    let set = |name: &str, text: &str| std::fs::write(state.join(name), text).unwrap();

    // adb/fastboot too old for TWRP (adb 1.0.32 from a 2015 C:\adb) are detected
    let found = Phone::new(system.clone(), None, None, None);
    assert_eq!(found.adb_exe().as_deref(), Some(adb.as_path()));
    assert_eq!(found.fastboot_exe().as_deref(), Some(fastboot.as_path()));
    assert_eq!((found.adb_version(), found.outdated_tools()), (Some((1, 0, 41)), vec![]), "current tools");
    set("adb_version", "1.0.32");
    assert_eq!((found.adb_version(), found.outdated_tools()), (Some((1, 0, 32)), vec!["adb", "fastboot"]), "the old C:\\adb");
    assert!(found.tool_versions()[1].contains("version unknown"));
    set("adb_version", "1.0.39");
    assert_eq!(found.adb_version(), Some(MIN_ADB));
    assert_eq!(found.outdated_tools(), Vec::<&str>::new(), "the oldest accepted");
    set("adb_version", "?");
    assert_eq!((found.adb_version(), found.outdated_tools()), (None, vec!["adb"]), "an unreadable version is old");
    set("adb_version", "1.0.32");
    let given = Phone::new(system.clone(), Some(adb.clone()), Some(fastboot.clone()), None);
    assert_eq!(given.outdated_tools(), Vec::<&str>::new(), "tools given on the command line are trusted");
    set("adb_version", "1.0.41");

    // what the phone is doing
    let phone = Arc::new(given);
    set("state", "fastboot");
    assert_eq!(phone.fastboot_serials(), ["bandit0001"]);
    assert_eq!(phone.getvar("product").as_deref(), Some("lk1st-msm8974"));
    let snap = phone.snapshot();
    assert_eq!((snap.mode, snap.detail.as_str()), ("fastboot", "lk1st-msm8974"));
    set("state", "recovery");
    assert_eq!(phone.adb_devices(), [("bandit0001".to_string(), "recovery".to_string())]);
    assert_eq!(phone.snapshot().mode, "recovery");
    let other = Phone::new(system, Some(adb), Some(fastboot), Some("someone-else".into()));
    assert_eq!(other.adb(&["shell", "id -u"], 30.0).0, 1, "another serial is another phone");

    // binary reads through a file in the recovery and adb pull: exact, whatever adb does to line ends
    let disk = PhoneDisk::windows(&PhoneSpec { table: LUMIA1520, seed: "phone", model: Some("RM-937"), lk: None, bcd: b"x" });
    disk.write(&state.join("disk.img")).unwrap();
    let read = "dd if=/dev/block/mmcblk0 bs=512 count=34 2>/dev/null";
    let (rc, data) = phone.read_via_pull(read, 60.0);
    assert_eq!(rc, 0);
    assert!(data == disk.raw.primary(), "{} bytes read", data.len());
    assert!(data.contains(&b'\n'));
    let calls = common::readt(&state.join("calls.log"));
    assert!(calls.contains("adb pull /tmp/.lumia-read"), "{calls}");
    assert!(!Path::new(&state).join("remote").join("tmp_.lumia-read").exists(), "the temporary file is removed");
    std::env::set_var("FAKE_CRLF", "1");
    let (rc, data) = phone.adb_bytes(&["exec-out", read], 60.0);
    assert_eq!(rc, 0);
    assert_eq!(data == disk.raw.primary(), cfg!(windows), "exec-out is only replaced on Windows");
    std::env::remove_var("FAKE_CRLF");
    assert_eq!(phone.adb_bytes(&["exec-out", read], 60.0).1, disk.raw.primary());
    set("state", "off");
    let (rc, data) = phone.read_via_pull(read, 60.0);
    assert!(rc != 0 && data.is_empty(), "a failed command gives an error and no data");
}
