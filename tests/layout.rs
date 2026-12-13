//! The partition tables against other programs: sfdisk and, when installed, parted.
//!
//! The made-up disks of every other test come from `testkit::raw_gpt`; here the same table
//! is written by sfdisk and the two must agree. With parted, the Android4Lumia950
//! partition.sh sequence is run on a copy, and the table computed by `layout` must match it
//! entry by entry. (The checks that need no other program are unit tests in src/testkit.rs.)

mod common;

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use bandit_installer::gpt::SECTOR;
use bandit_installer::layout;
use bandit_installer::testkit::{rows, PhoneDisk, DISK_SECTORS, LUMIA1520, LUMIA930};

const PARTITION_SH: &str = r#"
export LC_ALL=C
D="$1"
sub() { parted "$D" print | grep -Ev '^(Model:|Disk|Sector size|Partition Table|Number)' | grep "$1" | awk '{print $1}'; }
for p in Data MainOS MMOS; do n=$(sub "$p"); [ -n "$n" ] && parted "$D" --script rm "$n"; done
parts=(aboot 1MiB boot 34MiB recovery 34MiB misc 16MiB modem 70MiB cache 150MiB persist 68MiB persistent 68MiB
       fsc 1MiB fsg 2MiB metadata 2MiB ssd 2MiB modemst1 2MiB modemst2 2MiB vendor 260MiB system 3072MiB userdata 100%)
for ((i=0; i<${#parts[@]}; i+=2)); do
    end_size=$(parted "$D" unit MiB print | tail -n 2 | awk '{print $3}')
    if [ "${parts[i+1]}" != "100%" ]; then total=$(( ${parts[i+1]//[^0-9]/} + ${end_size//[^0-9]/} )); else total="100%"; fi
    parted "$D" unit MiB --script mkpart "${parts[i]}" "$end_size" "$total"
done
"#;

fn sfdisk_script(table: &str) -> String {
    let mut lines = vec!["label: gpt".to_string(), "first-lba: 34".into(), format!("last-lba: {}", DISK_SECTORS - 34), String::new()];
    for row in rows(table) {
        let attrs = if row.no_drive_letter { ", attrs=\"GUID:63\"" } else { "" };
        lines.push(format!("start={}, size={}, type={}, name=\"{}\"{attrs}", row.start, row.size, row.type_guid, row.name));
    }
    lines.join("\n") + "\n"
}

/// A sparse image with the phone's table, written by sfdisk.
fn sfdisk_disk(path: &Path, table: &str) {
    std::fs::File::create(path).unwrap().set_len(DISK_SECTORS * SECTOR).unwrap();
    let mut child = Command::new("sfdisk")
        .args(["-q", "--no-reread", "--no-tell-kernel"])
        .arg(path)
        .env("LC_ALL", "C")
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(sfdisk_script(table).as_bytes()).unwrap();
    assert!(child.wait().unwrap().success(), "sfdisk failed");
}

/// (slot, name, type, first, last, attrs) read with the installer's parser.
fn entries(path: &Path) -> Vec<(u32, String, String, u64, u64, u64)> {
    let mut all: Vec<_> =
        common::read_gpt(path).partitions.into_iter().map(|p| (p.index, p.name, p.type_guid, p.first, p.last, p.attrs)).collect();
    all.sort();
    all
}

fn tables() -> Option<(PathBuf, [(&'static str, &'static str); 2])> {
    if !common::have(&["sfdisk"]) {
        eprintln!("skipped: sfdisk is needed");
        return None;
    }
    Some((Path::new(env!("CARGO_TARGET_TMPDIR")).to_path_buf(), [("bandit", LUMIA1520), ("martini", LUMIA930)]))
}

#[test]
fn the_made_up_disks_have_the_table_sfdisk_writes() {
    let Some((_, tables)) = tables() else { return };
    let tmp = common::lab("layout-sfdisk");
    for (name, table) in tables {
        let (theirs, ours) = (tmp.join(format!("{name}-sfdisk.img")), tmp.join(format!("{name}-ours.img")));
        sfdisk_disk(&theirs, table);
        PhoneDisk::empty(table, name).write(&ours).unwrap();
        assert_eq!(entries(&ours), entries(&theirs), "{name}");
        let (a, b) = (common::read_gpt(&ours), common::read_gpt(&theirs));
        assert_eq!(a.last_lba, b.last_lba, "{name}");
        // and the plan made from one is the plan made from the other
        let mut f = std::fs::File::open(&theirs).unwrap();
        let plan = layout::make_plan(&layout::RawGpt::read(&mut f, DISK_SECTORS).unwrap(), None).unwrap();
        let mine = layout::make_plan(&PhoneDisk::empty(table, name).raw, None).unwrap();
        let places = |p: &layout::Plan| p.created.iter().map(|c| (c.slot, c.name, c.first, c.last)).collect::<Vec<_>>();
        assert_eq!(places(&plan), places(&mine), "{name}");
        assert_eq!(layout::verify(&plan, None, None), Vec::<String>::new());
    }
}

#[test]
fn sfdisk_accepts_the_written_table() {
    let Some((_, tables)) = tables() else { return };
    let tmp = common::lab("layout-verify");
    for (name, table) in tables {
        let path = tmp.join(format!("{name}.img"));
        PhoneDisk::empty(table, name).with_android_table().write(&path).unwrap();
        let out = Command::new("sfdisk").arg("--verify").arg(&path).env("LC_ALL", "C").output().unwrap();
        let said = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        assert!(out.status.success() && !said.to_lowercase().contains("problem"), "{name}: {said}");
    }
}

#[test]
fn the_table_matches_partition_sh() {
    let Some((_, tables)) = tables() else { return };
    if !common::have(&["parted", "bash"]) {
        eprintln!("skipped: parted is needed for the reference");
        return;
    }
    let tmp = common::lab("layout-parted");
    for (name, table) in tables {
        let (ours, reference) = (tmp.join(format!("{name}-ours.img")), tmp.join(format!("{name}-parted.img")));
        sfdisk_disk(&ours, table);
        let mut f = std::fs::File::open(&ours).unwrap();
        let plan = layout::make_plan(&layout::RawGpt::read(&mut f, DISK_SECTORS).unwrap(), None).unwrap();
        drop(f);
        bandit_installer::testkit::write_at(&ours, 0, &plan.after.primary()).unwrap();
        bandit_installer::testkit::write_at(&ours, plan.after.backup_lba_start() * SECTOR, &plan.after.backup()).unwrap();
        sfdisk_disk(&reference, table);
        let out = Command::new("bash").args(["-c", PARTITION_SH, "partition.sh"]).arg(&reference).output().unwrap();
        assert!(out.status.success(), "{name}: {}", String::from_utf8_lossy(&out.stderr));
        assert_eq!(entries(&ours), entries(&reference), "{name}");
    }
}
