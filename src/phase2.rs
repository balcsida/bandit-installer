//! Phase 2: Android partitions on the Lumia 1520, the Lumia 950 XL way.
//!
//! Port of kit/phase2/phase2.py (run on an RM-937 on 2026-11-01), which does what the
//! Android4Lumia950 installer does with partition.sh and provision.sh, driven from the
//! PC over adb with a recovery booted in RAM from lk1st (adb as root):
//!
//!   1. the 11 provisioning partitions of the 1520 are copied to the PC (dump_provisioned)
//!      and checked with sha256sum on the phone and against the mass storage backup;
//!   2. the new GPT (layout.rs: identical, entry by entry, to what partition.sh leaves) is
//!      written with dd (backup copy at the end first, then the primary), read back and
//!      checked with an independent parser; MainOS, Data and MMOS disappear: Windows is gone;
//!   3. the kernel re-reads the table (otherwise the phone goes back to lk1st and the
//!      recovery is started again);
//!   4. format: ext4 with the recovery's mke2fs, FAT16 aboot (with lk1st, COPIED from EFIESP,
//!      where BootShim keeps loading it) and modem built on the PC, `persistent` zeroed (it
//!      is the raw FRP block: an ext4 there makes system_server crash in a loop);
//!   5. provisioning: modemst1/2, fsc, fsg, ssd from MODEM_FS1/2, MODEM_FSC, MODEM_FSG, SSD;
//!      wlan_mac.bin, bdaddr.txt and WCNSS_qcom_wlan_nv.bin from DPP into persist.
//!
//! Every dd that writes to the eMMC needs conv=notrunc: toybox dd otherwise ftruncate()s
//! the output, which fails on a block device (EINVAL). The TWRP of the Lumia 930 also has a
//! /sbin/dd that knows no conv= and reads the wrong place past 4 GiB (the backup GPT came
//! back as zeros), so every dd here is toybox's whenever the recovery has it.

use std::collections::BTreeMap;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};

use regex_lite::{Captures, Regex};
use serde_json::{json, Value};

use crate::android::{self, prefix_sha256};
use crate::core::{io_at, DeviceKit, Error, Result, Ui};
use crate::phone::Phone;
use crate::steps::{lines, tail, Ctx};
use crate::util::{self, sha256_hex as sha, stamp};
use crate::{bcd, fat, gpt, layout};

pub const DISK: &str = "/dev/block/mmcblk0";
pub const SECTOR: u64 = 512;
pub const PROVISIONED: [&str; 11] =
    ["DPP", "MODEM_FS1", "MODEM_FS2", "MODEM_FSC", "MODEM_FSG", "SSD", "DDR", "DBI", "UEFI_BS_NV", "UEFI_RT_NV", "BACKUP_BS_NV"];
pub const MODEM_COPY: [(&str, &str); 5] =
    [("MODEM_FS1", "modemst1"), ("MODEM_FS2", "modemst2"), ("MODEM_FSC", "fsc"), ("MODEM_FSG", "fsg"), ("SSD", "ssd")];
const TOOLS: [&str; 6] = ["dd", "sha256sum", "blockdev", "mount", "umount", "sync"];
const PARTS_CMD: &str = r#"for d in /sys/block/mmcblk0/mmcblk0p*; do echo "${d##*p} $(grep PARTNAME $d/uevent)"; done"#;

static DD_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(^|[;&|]\s*)dd ").unwrap_or_else(|e| panic!("{e}")));

fn stop<T>(text: impl Into<String>) -> Result<T> {
    Err(Error::Abort(text.into()))
}

type Names = BTreeMap<String, u32>;

/// adb helpers over the phone, with a folder for everything phase 2 saves.
pub struct Run {
    phone: Arc<Phone>,
    ui: Arc<dyn Ui>,
    pub dir: PathBuf,
    /// "toybox dd" once check() has found it
    dd: String,
    mkfs: String,
    lk: Option<Vec<u8>>,
}

impl Run {
    pub fn new(ctx: &Ctx, folder: &Path) -> Result<Run> {
        std::fs::create_dir_all(folder).map_err(io_at(folder))?;
        Ok(Run {
            phone: ctx.phone.clone(),
            ui: ctx.ui.clone(),
            dir: folder.to_path_buf(),
            dd: "dd".into(),
            mkfs: "mke2fs -F -t ext4".into(),
            lk: None,
        })
    }

    /// cmd with each dd command run as self.dd.
    fn with_dd(&self, cmd: &str) -> String {
        DD_RE.replace_all(cmd, |c: &Captures| format!("{}{} ", &c[1], self.dd)).into_owned()
    }

    pub fn sh(&self, cmd: &str) -> Result<String> {
        self.sh_opt(cmd, 120.0, true)
    }

    pub fn sh_opt(&self, cmd: &str, timeout: f64, check: bool) -> Result<String> {
        let cmd = self.with_dd(cmd);
        let (rc, out) = self.phone.adb(&["shell", &cmd], timeout);
        if check && rc != 0 {
            return stop(format!("adb shell {}… failed ({rc}): {}", util::head(&cmd, 80), tail(out.trim(), 400)));
        }
        Ok(out)
    }

    /// Binary stdout of a shell command (exec-out); stderr must be redirected in cmd.
    pub fn read(&self, cmd: &str) -> Result<Vec<u8>> {
        let cmd = self.with_dd(cmd);
        let (rc, data) = self.phone.adb_bytes(&["exec-out", &cmd], 300.0);
        if rc != 0 {
            return stop(format!("adb exec-out {} failed ({rc})", util::head(&cmd, 80)));
        }
        Ok(data)
    }

    pub fn push(&self, local: &Path, remote: &str) -> Result<()> {
        let (rc, out) = self.phone.adb(&["push", &util::show(local), remote], 300.0);
        if rc != 0 {
            return stop(format!("adb push {} failed: {}", util::base_name(local), tail(out.trim(), 300)));
        }
        Ok(())
    }

    pub fn save(&self, name: &str, data: &[u8]) -> Result<PathBuf> {
        let path = name.split('/').fold(self.dir.clone(), |p, part| p.join(part));
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(io_at(parent))?;
        }
        std::fs::write(&path, data).map_err(io_at(&path))?;
        Ok(path)
    }
}

// ---------------------------------------------------------------------------
// reading the phone
// ---------------------------------------------------------------------------

pub fn disk_sectors(r: &Run) -> Result<u64> {
    let out = r.sh("cat /sys/block/mmcblk0/size")?;
    match out.trim().parse::<u64>() {
        Ok(n) if out.trim().bytes().all(|b| b.is_ascii_digit()) => Ok(n),
        _ => stop(format!("eMMC size not readable: {:?}", out.trim())),
    }
}

/// A disk of which only two regions are known; zeros elsewhere.
struct TwoRegions<'a> {
    size: u64,
    regions: [(u64, &'a [u8]); 2],
    pos: u64,
}

impl Read for TwoRegions<'_> {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        let n = (out.len() as u64).min(self.size.saturating_sub(self.pos));
        let out = &mut out[..n as usize];
        out.fill(0);
        for (off, data) in &self.regions {
            let (a, b) = ((*off).max(self.pos), (off + data.len() as u64).min(self.pos + n));
            if a < b {
                out[(a - self.pos) as usize..(b - self.pos) as usize].copy_from_slice(&data[(a - off) as usize..(b - off) as usize]);
            }
        }
        self.pos += n;
        Ok(n as usize)
    }
}

impl Seek for TwoRegions<'_> {
    fn seek(&mut self, to: SeekFrom) -> std::io::Result<u64> {
        let pos = match to {
            SeekFrom::Start(p) => p as i128,
            SeekFrom::Current(d) => self.pos as i128 + d as i128,
            SeekFrom::End(d) => self.size as i128 + d as i128,
        };
        self.pos = u64::try_from(pos).map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidInput, "seek before the start"))?;
        Ok(self.pos)
    }
}

/// What phase 2 reads of the partition table.
pub struct Table {
    pub parsed: gpt::Gpt,
    pub raw: layout::RawGpt,
    pub head: Vec<u8>,
    pub tail: Vec<u8>,
}

pub fn read_gpt(r: &Run, sectors: u64) -> Result<Table> {
    let head = r.read(&format!("dd if={DISK} bs=512 count=34 2>/dev/null"))?;
    if head.len() as u64 != 34 * SECTOR {
        return stop(format!("short GPT read: {} bytes", head.len()));
    }
    let tail = r.read(&format!("dd if={DISK} bs=512 skip={} count=33 2>/dev/null", sectors.saturating_sub(33)))?;
    if tail.len() as u64 != 33 * SECTOR {
        return stop(format!("short backup GPT read: {} bytes", tail.len()));
    }
    // the backup header is the last sector: a dd that reads the wrong place (see above)
    // gives zeros here, and then nothing may be written
    let last = &tail[32 * SECTOR as usize..];
    if &last[..8] != b"EFI PART" || gpt::le64(last, 24) != sectors - 1 {
        return stop(L!(
            "La copia di riserva della GPT letta dal telefono non è valida: lettura del disco \
             inaffidabile in questa recovery. Niente è stato scritto.",
            "The backup GPT read from the phone is not valid: disk reads are not reliable in \
             this recovery. Nothing was written."
        ));
    }
    let disk = || TwoRegions { size: sectors * SECTOR, regions: [(0, &head[..]), ((sectors - 33) * SECTOR, &tail[..])], pos: 0 };
    let parsed = gpt::read_gpt(&mut disk())?;
    let raw = layout::RawGpt::read(&mut disk(), sectors)?;
    Ok(Table { parsed, raw, head, tail })
}

/// name -> partition number, as the kernel sees them now (uevent PARTNAME).
pub fn partitions_by_name(r: &Run) -> Result<Names> {
    let mut m = Names::new();
    for line in r.sh(PARTS_CMD)?.lines() {
        let parts: Vec<&str> = line.split_whitespace().collect();
        if let [number, name] = parts[..] {
            if let (Ok(number), Some(name)) = (number.parse(), name.strip_prefix("PARTNAME=")) {
                m.insert(name.to_string(), number);
            }
        }
    }
    Ok(m)
}

fn android_names() -> Vec<&'static str> {
    layout::ANDROID_LAYOUT.iter().map(|(name, _, _)| *name).collect()
}

pub fn has_android_layout(names: &[&str]) -> bool {
    android_names().iter().all(|n| names.contains(n))
}

fn sees_all(names: &Names) -> bool {
    android_names().iter().all(|n| names.contains_key(*n))
}

/// Read-only checks in the recovery: root, tools, nothing of the eMMC mounted.
pub fn check(r: &mut Run) -> Result<()> {
    let ui = r.ui.clone();
    if r.sh("id -u")?.trim() != "0" {
        return stop(L!("adb non è root nella recovery.", "adb is not root in the recovery."));
    }
    let out = r.sh(&format!(
        "for t in {} mke2fs make_ext4fs; do command -v $t >/dev/null 2>&1 || echo MISSING:$t; done; echo bandit-tools-checked",
        TOOLS.join(" ")
    ))?;
    if !out.contains("bandit-tools-checked") {
        return stop("tool check did not run");
    }
    let missing: Vec<&str> = out.lines().filter_map(|l| l.strip_prefix("MISSING:")).map(str::trim).collect();
    let mut bad: Vec<&str> = TOOLS.iter().copied().filter(|t| missing.contains(t)).collect();
    if !bad.is_empty() || (missing.contains(&"mke2fs") && missing.contains(&"make_ext4fs")) {
        if bad.is_empty() {
            bad.push("mke2fs");
        }
        let bad = bad.join(", ");
        return stop(Lf!(
            "Mancano nella recovery: {bad}. Usa la recovery della ROM con --phase2-recovery.",
            "Missing in the recovery: {bad}. Use the ROM's recovery with --phase2-recovery."
        ));
    }
    r.mkfs = if missing.contains(&"mke2fs") { "make_ext4fs" } else { "mke2fs -F -t ext4" }.to_string();
    if r.sh_opt("toybox dd if=/dev/zero of=/dev/null bs=512 count=1 2>/dev/null && echo bandit-toybox-dd", 120.0, false)?
        .contains("bandit-toybox-dd")
    {
        r.dd = "toybox dd".into();
        ui.detail(L!("dd: quello di toybox", "dd: toybox's"));
    }
    let fs = r.sh("cat /proc/filesystems")?;
    if !fs.contains("vfat") || !fs.contains("ext4") {
        return stop(L!("Il kernel della recovery non ha vfat o ext4.", "The recovery kernel lacks vfat or ext4."));
    }
    let mounts = r.sh_opt("grep mmcblk0 /proc/mounts; echo bandit-mounts-checked", 120.0, false)?;
    let mounted: Vec<&str> = mounts.lines().filter(|l| l.contains("mmcblk0") && !l.contains("bandit-mounts")).collect();
    if !mounted.is_empty() {
        return stop(format!(
            "{}{}",
            L!("Partizioni dell'eMMC montate nella recovery: ", "eMMC partitions mounted in the recovery: "),
            mounted.join("; ")
        ));
    }
    ui.ok(L!("Recovery: adb root, strumenti presenti, eMMC non montata", "Recovery: adb root, tools present, eMMC not mounted"));
    Ok(())
}

/// lk1st from EFIESP (bytes) and the BCD check result (true, false or None = unknown).
pub fn read_efiesp(r: &Run, names: &Names, kit: &DeviceKit) -> Result<(Vec<u8>, Option<bool>)> {
    let ui = &*r.ui;
    let Some(n) = names.get("EFIESP") else { return stop(L!("EFIESP non trovata.", "EFIESP not found.")) };
    let img = fat::FatImage::new(r.read(&format!("dd if={DISK}p{n} bs=4096 2>/dev/null"))?)?;
    let Ok(lk) = img.read("emmc_appsboot.mbn") else {
        return stop(L!(
            "lk1st (emmc_appsboot.mbn) non è su EFIESP: installa prima la catena di avvio.",
            "lk1st (emmc_appsboot.mbn) is not on EFIESP: install the boot chain first."
        ));
    };
    let digest = sha(&lk);
    for (code, section) in kit.kit.meta.get("devices").and_then(Value::as_object).into_iter().flatten() {
        let theirs = section.get("lk1st").and_then(Value::as_array).into_iter().flatten();
        if *code != kit.codename && theirs.into_iter().any(|e| e.get("sha256").and_then(Value::as_str) == Some(&digest)) {
            return stop(Lf!(
                "Su EFIESP c'è il lk1st di un altro telefono ({code}): reinstalla la catena di avvio con il telefono giusto.",
                "EFIESP holds the lk1st of another phone ({code}): install the boot chain again for the right phone."
            ));
        }
    }
    match kit.lk1st_entries().iter().find(|e| e.sha256() == digest) {
        Some(e) => {
            let id = e.id();
            ui.ok(&Lf!("lk1st su EFIESP = kit {id}", "lk1st on EFIESP = kit {id}"));
        }
        None => {
            let short = &digest[..16];
            ui.warn(&Lf!(
                "lk1st su EFIESP non è quello del kit (sha256 {short}…): viene copiato così com'è.",
                "lk1st on EFIESP is not the kit's one (sha256 {short}…): it is copied as it is."
            ));
        }
    }
    r.save("emmc_appsboot.mbn", &lk)?;
    let view = img
        .read("EFI/Microsoft/Boot/BCD")
        .map_err(|e| e.to_string())
        .and_then(|data| bcd::BcdView::from_bytes(data).map_err(|e| e.to_string()));
    let android_default = match view {
        Ok(view) => {
            let default = view.default().to_lowercase();
            Some(view.bootshim_entries().iter().any(|g| g.to_lowercase() == default))
        }
        Err(e) => {
            // unreadable BCD: fall back to the saved options
            ui.detail(&format!("BCD: {e}"));
            None
        }
    };
    Ok((lk, android_default))
}

pub fn plan_table(r: &Run, raw: &layout::RawGpt, sectors: u64) -> Result<layout::Plan> {
    let ui = &*r.ui;
    let plan = layout::make_plan(raw, None)?;
    let errors = layout::verify(&plan, None, None);
    if !errors.is_empty() {
        for e in &errors {
            ui.error(e);
        }
        return stop(L!(
            "La tabella calcolata non supera la verifica: niente è stato scritto.",
            "The computed table does not pass the check: nothing was written."
        ));
    }
    r.save("gpt-primary-new.bin", &plan.after.primary())?;
    r.save("gpt-backup-new.bin", &plan.after.backup())?;
    let removed: Vec<Value> = plan.removed.iter().map(|x| json!([x.slot, x.name, x.size])).collect();
    let created: Vec<Value> = plan.created.iter().map(|x| json!([x.slot, x.name, x.first, x.last, x.fs])).collect();
    let text = serde_json::to_string_pretty(
        &json!({"sectors": sectors, "backup_lba": plan.after.backup_lba_start(), "removed": removed, "created": created}),
    )?;
    r.save("plan.json", text.as_bytes())?;
    ui.show(L!("Nuova tabella delle partizioni (verificata)", "New partition table (verified)"), &plan.summary());
    Ok(plan)
}

// ---------------------------------------------------------------------------
// steps
// ---------------------------------------------------------------------------

fn first_word(text: &str) -> String {
    text.split_whitespace().next().unwrap_or("").to_string()
}

pub fn dump_provisioned(r: &Run, names: &Names, mass_backup: Option<&Path>) -> Result<PathBuf> {
    let ui = &*r.ui;
    ui.info(L!("Copia sul PC delle partizioni di provisioning…", "Copying the provisioning partitions to the PC…"));
    let out = r.dir.join("provisioned");
    std::fs::create_dir_all(&out).map_err(io_at(&out))?;
    let mut sums = Vec::new();
    for (i, name) in PROVISIONED.iter().enumerate() {
        ui.check_cancel()?;
        let Some(n) = names.get(*name) else {
            ui.detail(&format!("{name}: not on this phone, skipped"));
            continue;
        };
        let data = r.read(&format!("dd if={DISK}p{n} bs=4096 2>/dev/null"))?;
        let on_phone = first_word(&r.sh(&format!("sha256sum {DISK}p{n}"))?);
        if sha(&data) != on_phone {
            return stop(Lf!(
                "{name}: la copia differisce dal telefono. Cavo o porta USB instabili.",
                "{name}: the copy differs from the phone. Unstable USB cable or port."
            ));
        }
        r.save(&format!("provisioned/{name}.bin"), &data)?;
        let mut note = "";
        if let Some(saved) = mass_backup.map(|folder| folder.join(format!("{name}.img"))).filter(|p| p.is_file()) {
            note = if util::sha256_file(&saved).is_ok_and(|h| h == on_phone) {
                L!(" = backup in mass storage", " = mass storage backup")
            } else {
                L!(" (diversa dal backup in mass storage)", " (differs from the mass storage backup)")
            };
        }
        ui.progress("provisioning", i as u64 + 1, Some(PROVISIONED.len() as u64));
        ui.detail(&format!("{name}: {} bytes, sha256 {}…{note}", data.len(), util::head(&on_phone, 16)));
        sums.push(format!("{on_phone}  {name}.bin"));
    }
    let file = out.join("SHA256SUMS");
    std::fs::write(&file, format!("{}\n", sums.join("\n"))).map_err(io_at(&file))?;
    if !sums.iter().any(|s| s.ends_with("  DPP.bin")) {
        return stop(L!(
            "DPP non copiata: senza DPP non si ricavano MAC e calibrazione.",
            "DPP not copied: without it the MAC addresses and calibration cannot be made."
        ));
    }
    let (count, shown) = (sums.len(), util::show(&out));
    ui.ok(&Lf!(
        "{count} partizioni di provisioning copiate e verificate in {shown}",
        "{count} provisioning partitions copied and checked in {shown}"
    ));
    Ok(out)
}

pub fn write_gpt(r: &Run, plan: &layout::Plan) -> Result<()> {
    let ui = &*r.ui;
    ui.info(L!("Scrittura della nuova GPT…", "Writing the new GPT…"));
    let (prim, back) = (plan.after.primary(), plan.after.backup());
    let (pp, bp) = (r.save("gpt-primary-new.bin", &prim)?, r.save("gpt-backup-new.bin", &back)?);
    r.push(&pp, "/tmp/gpt-primary.bin")?;
    r.push(&bp, "/tmp/gpt-backup.bin")?;
    let sums = r.sh("sha256sum /tmp/gpt-primary.bin /tmp/gpt-backup.bin")?;
    let pushed: Vec<&str> = sums.split_whitespace().step_by(2).collect();
    if pushed != [sha(&prim), sha(&back)] {
        return stop(L!("I file della GPT copiati sul telefono sono diversi.", "The GPT files pushed to the phone differ."));
    }
    let start = plan.after.backup_lba_start();
    r.sh(&format!(
        "dd if=/tmp/gpt-backup.bin of={DISK} bs=512 seek={start} conv=notrunc,fsync && dd if=/tmp/gpt-primary.bin of={DISK} bs=512 seek=0 conv=notrunc,fsync && sync"
    ))?;
    let got_p = r.read(&format!("dd if={DISK} bs=512 count={} 2>/dev/null", prim.len() as u64 / SECTOR))?;
    let got_b = r.read(&format!("dd if={DISK} bs=512 skip={start} count={} 2>/dev/null", back.len() as u64 / SECTOR))?;
    if got_p != prim || got_b != back {
        return stop(L!(
            "La GPT riletta è diversa da quella scritta. Non riavviare: copia i log e chiedi aiuto.",
            "The GPT read back differs from what was written. Do not restart: keep the logs and ask for help."
        ));
    }
    let errors = layout::verify(plan, Some(&got_p), Some(&got_b));
    if !errors.is_empty() {
        return stop(format!("GPT read back fails the check: {}", errors.join("; ")));
    }
    ui.ok(L!("GPT scritta, riletta identica e verificata", "GPT written, read back identical and checked"));
    Ok(())
}

/// Asks the kernel to re-read the table; returns the new name map or None.
pub fn reread(r: &Run) -> Result<Option<Names>> {
    let out = r.sh_opt(&format!("blockdev --rereadpt {DISK} 2>&1; echo bandit-reread-done"), 120.0, false)?;
    r.ui.detail(&format!("blockdev --rereadpt: {}", out.replace("bandit-reread-done", "").trim()));
    for _ in 0..20 {
        let names = partitions_by_name(r)?;
        if sees_all(&names) && !layout::REMOVE.iter().any(|gone| names.contains_key(*gone)) {
            return Ok(Some(names));
        }
        r.ui.sleep(1.0)?;
    }
    Ok(None)
}

fn number_of(names: &Names, name: &str) -> Result<u32> {
    names.get(name).copied().ok_or_else(|| Error::Abort(format!("{name}: no such partition on the phone")))
}

fn part_size(r: &Run, n: u32) -> Result<u64> {
    let out = r.sh(&format!("cat /sys/block/mmcblk0/mmcblk0p{n}/size"))?;
    out.trim()
        .parse::<u64>()
        .map(|sectors| sectors * SECTOR)
        .map_err(|_| Error::Abort(format!("size of partition {n} not readable: {:?}", out.trim())))
}

pub fn format_all(r: &Run, names: &Names, lk: &[u8]) -> Result<()> {
    let ui = &*r.ui;
    ui.info(L!("Formattazione delle partizioni Android…", "Formatting the Android partitions…"));
    let total = layout::ANDROID_LAYOUT.len() as u64;
    for (i, (name, _size, fs)) in layout::ANDROID_LAYOUT.iter().enumerate() {
        ui.check_cancel()?;
        let n = number_of(names, name)?;
        let size = part_size(r, n)?;
        if *name == "persistent" {
            // ro.frp.pst: the persistent data block must be raw zeros, not ext4
            r.sh_opt(&format!("dd if=/dev/zero of={DISK}p{n} bs=1048576 count={} conv=notrunc,fsync && sync", size >> 20), 300.0, true)?;
            ui.detail(&format!("{name} (p{n}) zeroed (FRP block, not ext4)"));
        } else if *fs == "ext4" {
            let out = r.sh_opt(&format!("{} {DISK}p{n} 2>&1 | tail -2", r.mkfs), 1800.0, true)?;
            ui.detail(&format!("{name} (p{n}) ext4: {}", out.trim().lines().last().unwrap_or("done")));
        } else if *fs == "fat16" {
            let files: Vec<(String, Vec<u8>)> =
                if *name == "aboot" { vec![("emmc_appsboot.mbn".to_string(), lk.to_vec())] } else { Vec::new() };
            let img = fat::make_fat(size, &files, util::head(&name.to_uppercase(), 11), None, None)?;
            let path = r.save(&format!("{name}.img"), &img)?;
            r.push(&path, &format!("/tmp/{name}.img"))?;
            r.sh(&format!("dd if=/tmp/{name}.img of={DISK}p{n} bs=4096 conv=notrunc,fsync && sync && rm /tmp/{name}.img"))?;
            let back = r.read(&format!("dd if={DISK}p{n} bs=4096 count={} 2>/dev/null", img.len() / 4096))?;
            if back != img {
                return stop(format!("{name}: FAT image read back differs"));
            }
            ui.detail(&format!("{name} (p{n}) FAT16 written{}", if files.is_empty() { "" } else { ", lk1st inside" }));
        }
        ui.progress(L!("formattazione", "format"), i as u64 + 1, Some(total));
    }
    ui.ok(L!(
        "Partizioni formattate; lk1st copiato in aboot (resta anche su EFIESP)",
        "Partitions formatted; lk1st copied to aboot (it stays on EFIESP too)"
    ));
    Ok(())
}

pub fn provision(r: &Run, names: &Names, dpp_path: &Path) -> Result<()> {
    let ui = &*r.ui;
    ui.info(L!("Provisioning: modem e indirizzi MAC…", "Provisioning: modem and MAC addresses…"));
    for (src, dst) in MODEM_COPY {
        let (from, to) = (number_of(names, src)?, number_of(names, dst)?);
        r.sh(&format!("dd if={DISK}p{from} of={DISK}p{to} bs=4096 conv=notrunc,fsync && sync"))?;
        let a = first_word(&r.sh(&format!("sha256sum {DISK}p{from}"))?);
        let size = part_size(r, from)?;
        let b = prefix_sha256(&r.phone, &format!("{DISK}p{to}"), size, 300.0);
        if a.is_empty() || a != b {
            return stop(format!("{src} -> {dst}: copy differs"));
        }
        ui.detail(&format!("{src} -> {dst}: {size} bytes copied and checked"));
    }
    let dpp = fat::FatImage::new(std::fs::read(dpp_path).map_err(io_at(dpp_path))?)?;
    let mut files: Vec<(&str, Vec<u8>)> = Vec::new();
    match dpp.read("QCOM/WLAN.PROVISION") {
        Ok(wlan) => {
            // extract_wlan_mac
            let text: String = (0..4)
                .map(|i| format!("Intf{i}MacAddress={}\n", util::hex(wlan.get(3 + 6 * i..9 + 6 * i).unwrap_or(&[])).to_uppercase()))
                .collect();
            files.push(("wlan_mac.bin", text.into_bytes()));
        }
        Err(e) => ui.warn(&Lf!(
            "MAC Wi-Fi non trovato nel DPP ({e}): Android userà un indirizzo casuale.",
            "Wi-Fi MAC not found in DPP ({e}): Android will use a random address."
        )),
    }
    match dpp.read("QCOM/BT.PROVISION") {
        Ok(bt) => {
            // write_bdaddr
            let pairs: Vec<String> = bt.get(2..8).unwrap_or(&[]).iter().map(|b| format!("{b:02X}")).collect();
            files.push(("bdaddr.txt", format!("{}\n", pairs.join(":")).into_bytes()));
        }
        Err(e) => ui.warn(&Lf!("Indirizzo Bluetooth non trovato nel DPP ({e}).", "Bluetooth address not found in DPP ({e}).")),
    }
    match dpp.read("QCOM/WLAN_CLPC.PROVISION") {
        // the phone's calibrated WCNSS NV in the Android format (init.bandit.wifi.sh uses it)
        Ok(nv) => files.push(("WCNSS_qcom_wlan_nv.bin", nv)),
        Err(e) => ui.warn(&Lf!("Calibrazione Wi-Fi non trovata nel DPP ({e}).", "Wi-Fi calibration not found in DPP ({e}).")),
    }
    r.sh(&format!("mkdir -p /tmp/persist && mount -t ext4 {DISK}p{} /tmp/persist", number_of(names, "persist")?))?;
    let pushed = (|| {
        for (name, data) in &files {
            r.push(&r.save(name, data)?, &format!("/tmp/persist/{name}"))?;
        }
        r.sh("sync")
    })();
    let _ = r.sh_opt("umount /tmp/persist", 120.0, false);
    pushed?;
    let written: Vec<&str> = files.iter().map(|(name, _)| *name).collect();
    let (it, en) = (
        if written.is_empty() { "niente".to_string() } else { written.join(", ") },
        if written.is_empty() { "nothing".to_string() } else { written.join(", ") },
    );
    ui.ok(&Lf!("modemst1/2, fsc, fsg, ssd copiati; in persist: {it}", "modemst1/2, fsc, fsg, ssd copied; in persist: {en}"));
    Ok(())
}

// ---------------------------------------------------------------------------
// the whole phase, resumable
// ---------------------------------------------------------------------------

const ERASE_IT: [&str; 5] = [
    "Windows 10 Mobile viene CANCELLATO per sempre: le partizioni MainOS, Data e MMOS spariscono",
    "con tutte le app, le foto e i file del telefono. Al loro posto vanno le partizioni Android.",
    "Restano: catena di avvio, firmware, calibrazioni, modem (DPP, MODEM_FS*, UEFI…) e la modalità",
    "flash (volume su all'accensione).",
    "Per tornare a Windows serve un FFU con WPinternals (o Windows Device Recovery Tool).",
];
const ERASE_EN: [&str; 5] = [
    "Windows 10 Mobile is ERASED for good: the MainOS, Data and MMOS partitions disappear with",
    "all apps, photos and files on the phone. The Android partitions take their place.",
    "Kept: boot chain, firmware, calibration and modem data (DPP, MODEM_FS*, UEFI…) and flash",
    "mode (volume up at power-on).",
    "Going back to Windows needs an FFU with WPinternals (or Windows Device Recovery Tool).",
];

fn text_of<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or("")
}

/// Runs phase 2 with the recovery `recovery_image`. Resumes after an interruption:
/// with the Android table already written it formats and provisions again.
pub fn run_phase2(ctx: &mut Ctx, recovery_image: &Path, label: &str) -> Result<()> {
    let ui = ctx.ui.clone();
    ui.step(L!("Fase 2: partizioni Android", "Phase 2: Android partitions"));
    let folder = ctx.path(&["backups", &format!("phase2-{}", stamp())]);
    let mut r = Run::new(ctx, &folder)?;
    android::boot_recovery(ctx, recovery_image, label)?;
    match phase2_in_recovery(ctx, &mut r, recovery_image, label) {
        Err(Error::Other(e)) => stop(Lf!("Fase 2 fermata: {e}", "Phase 2 stopped: {e}")),
        other => other,
    }
}

fn phase2_in_recovery(ctx: &mut Ctx, r: &mut Run, recovery_image: &Path, label: &str) -> Result<()> {
    let ui = ctx.ui.clone();
    let folder = r.dir.clone();
    check(r)?;
    let sectors = disk_sectors(r)?;
    let table = read_gpt(r, sectors)?;
    r.save("gpt-primary-before.bin", &table.head)?;
    r.save("gpt-backup-before.bin", &table.tail)?;
    ctx.state.set_phone(&table.parsed.disk_guid, json!({}));
    let mut names = Some(partitions_by_name(r)?);
    let mut dpp_path: Option<PathBuf>;

    if has_android_layout(&table.parsed.names()) {
        ui.info(L!(
            "La tabella Android è già scritta (fase 2 interrotta): riprendo da formattazione e provisioning.",
            "The Android table is already written (phase 2 was interrupted): resuming with format and provisioning."
        ));
        let saved = ctx.state.done("p2-provisioned").map(|prov| PathBuf::from(text_of(&prov, "path")).join("DPP.bin"));
        dpp_path = saved.filter(|p| p.is_file());
    } else {
        let seen = names.take().unwrap_or_default();
        let plan = plan_table(r, &table.raw, sectors)?;
        let (lk, mut android_default) = read_efiesp(r, &seen, &ctx.kit)?;
        let chain = ctx.state.done("chain").unwrap_or(Value::Null);
        if android_default.is_none() {
            if let Some(o) = chain.get("options").filter(|o| o.is_object()) {
                android_default =
                    Some(text_of(o, "default") == "android" || o.get("android_only").and_then(Value::as_bool).unwrap_or(false));
            }
        }
        match android_default {
            Some(false) => {
                return stop(L!(
                    "Nel BCD Android (lk1st) non è il sistema predefinito: senza Windows il telefono non partirebbe. \
                     Rifai «Catena di avvio» in mass storage con «Avvia Android all'accensione». Niente è stato scritto.",
                    "Android (lk1st) is not the default entry in the BCD: without Windows the phone would not start. \
                     Run \"Boot chain\" again in mass storage with \"Start Android at power-on\". Nothing was written."
                ))
            }
            None => ui.warn(L!(
                "Non riesco a verificare che lk1st sia il predefinito nel BCD.",
                "Could not check that lk1st is the default boot entry in the BCD."
            )),
            Some(true) => {}
        }
        let backup = ctx.state.done("backup").unwrap_or(Value::Null);
        let backup_path = text_of(&backup, "path").to_string();
        let mass = (!backup_path.is_empty()).then(|| Path::new(&backup_path).join("partizioni"));
        let prov_dir = dump_provisioned(r, &seen, mass.as_deref())?;
        let prov_text = util::show(&prov_dir);
        ctx.state.mark("p2-provisioned", json!({"path": prov_text}));
        dpp_path = Some(prov_dir.join("DPP.bin"));
        let mut shown = lines(L!(&ERASE_IT, &ERASE_EN));
        if backup.get("full").and_then(Value::as_bool).unwrap_or(false) {
            shown.push(Lf!("Immagine completa del telefono: {backup_path}", "Full image of the phone: {backup_path}"));
        } else {
            shown.push(
                L!(
                    "ATTENZIONE: non c'è un backup completo del telefono fatto da questo installer.",
                    "WARNING: there is no full backup of the phone made by this installer."
                )
                .to_string(),
            );
        }
        shown.push(Lf!("Copia del provisioning: {prov_text}", "Provisioning copy: {prov_text}"));
        ui.show(L!("Prima di cancellare Windows", "Before erasing Windows"), &shown);
        let sure = ui.confirm(
            L!("Cancellare Windows e creare le partizioni Android?", "Erase Windows and create the Android partitions?"),
            L!(
                "Non si torna indietro senza un FFU. Scrivi la parola per confermare.",
                "There is no way back without an FFU. Type the words to confirm."
            ),
            L!("cancella Windows", "erase Windows"),
            Some(L!("annulla", "cancel")),
            Some(L!("CANCELLA WINDOWS", "ERASE WINDOWS")),
            true,
        )?;
        if !sure {
            return Err(Error::Cancelled);
        }
        write_gpt(r, &plan)?;
        ctx.state.mark("p2-gpt", json!({"folder": util::show(&folder)}));
        r.lk = Some(lk);
    }

    let names = match names.filter(sees_all) {
        Some(names) => names,
        None => match reread(r)? {
            Some(names) => names,
            None => {
                ui.info(L!(
                    "Il kernel non vede ancora le nuove partizioni: riavvio in lk1st e nuovo avvio della recovery.",
                    "The kernel does not see the new partitions yet: restarting into lk1st and starting the recovery again."
                ));
                ctx.phone.adb(&["reboot", "bootloader"], 30.0);
                android::boot_recovery(ctx, recovery_image, label)?;
                check(r)?;
                let names = partitions_by_name(r)?;
                if !sees_all(&names) {
                    return stop(L!(
                        "Anche dopo il riavvio il kernel non vede le partizioni Android.",
                        "Even after the restart the kernel does not see the Android partitions."
                    ));
                }
                names
            }
        },
    };
    let count = layout::ANDROID_LAYOUT.len();
    ui.ok(&Lf!("Il kernel vede le {count} partizioni Android", "The kernel sees the {count} Android partitions"));

    let lk = match r.lk.take() {
        Some(lk) => lk,
        None => read_efiesp(r, &names, &ctx.kit)?.0,
    };
    if dpp_path.is_none() {
        ui.info(L!(
            "Nessuna copia del DPP in questo PC: la rileggo dal telefono.",
            "No copy of DPP on this PC: reading it from the phone."
        ));
        dpp_path = Some(dump_provisioned(r, &names, None)?.join("DPP.bin"));
    }
    format_all(r, &names, &lk)?;
    provision(r, &names, &dpp_path.unwrap_or_default())?;
    ctx.give_back(&folder);
    let shown = util::show(&folder);
    ctx.state.mark("phase2", json!({"folder": shown}));
    ui.ok(&Lf!(
        "Fase 2 completata. File in {shown} (dati del telefono: non pubblicarli).",
        "Phase 2 done. Files in {shown} (phone data: do not publish them)."
    ));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_dd_becomes_the_one_of_toybox() {
        assert_eq!(
            DD_RE.replace_all("dd if=a of=b && dd if=c | sha256sum; dd x", "${1}toybox dd "),
            "toybox dd if=a of=b && toybox dd if=c | sha256sum; toybox dd x"
        );
        assert_eq!(DD_RE.replace_all("echo add if=1; mkdd x", "${1}toybox dd "), "echo add if=1; mkdd x");
    }

    #[test]
    fn a_disk_of_two_regions_reads_zeros_in_between() {
        let (head, tail) = (vec![1u8; 1024], vec![2u8; 512]);
        let mut disk = TwoRegions { size: 4096, regions: [(0, &head), (3584, &tail)], pos: 0 };
        let mut all = Vec::new();
        disk.read_to_end(&mut all).unwrap();
        assert_eq!(all.len(), 4096);
        assert!(all[..1024].iter().all(|b| *b == 1) && all[1024..3584].iter().all(|b| *b == 0) && all[3584..].iter().all(|b| *b == 2));
        assert_eq!(disk.seek(SeekFrom::End(-512)).unwrap(), 3584);
        let mut one = [0u8; 2];
        disk.read_exact(&mut one).unwrap();
        assert_eq!(one, [2, 2]);
        assert!(has_android_layout(&android_names()) && !has_android_layout(&["MainOS", "Data"]));
    }
}
