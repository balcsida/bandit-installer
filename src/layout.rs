//! Android partition layout for phase 2, the same as the Lumia 950 XL installer.
//!
//! The 950 XL installer (Android4Lumia950, branch cityman-temp, partition.sh) removes
//! Data, MainOS and MMOS with parted and then runs, for each Android partition,
//! `parted unit MiB mkpart <name> <end of last partition> <end + size>`. This module
//! computes the table parted produces from that sequence (checked against parted on a
//! disk image with the Lumia 1520's table, see tests/layout.rs), writes it as raw
//! GPT sectors and checks the result with an independent reader:
//!
//! - the new partitions start at the end of the last remaining partition (EFIESP on
//!   the 1520) and follow each other with exact MiB sizes;
//! - they take the lowest free entry slots, as parted does;
//! - parted's mkpart without a file system type gives the Linux filesystem type GUID
//!   and no attributes;
//! - userdata ("100%") ends at the last whole MiB before the last usable sector.
//!
//! Every other GPT entry is kept byte for byte.

use std::fmt;
use std::io::{Read, Seek, SeekFrom};

use crate::gpt::{self, le32, le64, SECTOR};
use crate::util::{self, crc32};

pub const MIB: u64 = 1024 * 1024;
pub const SECTORS_PER_MIB: u64 = MIB / SECTOR;

/// (name, size in MiB or None for the rest of the disk, file system), as in partition.sh
pub const ANDROID_LAYOUT: [(&str, Option<u64>, &str); 17] = [
    ("aboot", Some(1), "fat16"),
    ("boot", Some(34), "ext4"),
    ("recovery", Some(34), "ext4"),
    ("misc", Some(16), "ext4"),
    ("modem", Some(70), "fat16"),
    ("cache", Some(150), "ext4"),
    ("persist", Some(68), "ext4"),
    ("persistent", Some(68), "ext4"),
    ("fsc", Some(1), "ext4"),
    ("fsg", Some(2), "ext4"),
    ("metadata", Some(2), "ext4"),
    ("ssd", Some(2), "ext4"),
    ("modemst1", Some(2), "ext4"),
    ("modemst2", Some(2), "ext4"),
    ("vendor", Some(260), "ext4"),
    ("system", Some(3072), "ext4"),
    ("userdata", None, "ext4"),
];

/// Windows partitions partition.sh deletes.
pub const REMOVE: [&str; 3] = ["Data", "MainOS", "MMOS"];

/// Partitions that must survive unchanged: boot chain, firmware, calibration, unlock.
pub const KEEP: [&str; 20] = [
    "DPP",
    "MODEM_FSG",
    "MODEM_FS1",
    "MODEM_FS2",
    "MODEM_FSC",
    "DDR",
    "SSD",
    "SBL1",
    "UEFI",
    "RPM",
    "TZ",
    "WINSECAPP",
    "TZAPPS",
    "PLAT",
    "EFIESP",
    "UEFI_BS_NV",
    "UEFI_RT_NV",
    "BACKUP_BS_NV",
    "DBI",
    "IS_UNLOCKED",
];

pub const LINUX_FS_GUID: &str = "0FC63DAF-8483-4772-8E79-3D69D8477DE4";

#[derive(Debug, Clone, PartialEq)]
pub struct LayoutError(pub String);

impl fmt::Display for LayoutError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for LayoutError {}

impl From<gpt::GptError> for LayoutError {
    fn from(e: gpt::GptError) -> LayoutError {
        LayoutError(e.to_string())
    }
}

impl From<std::io::Error> for LayoutError {
    fn from(e: std::io::Error) -> LayoutError {
        LayoutError(e.to_string())
    }
}

impl From<LayoutError> for crate::core::Error {
    fn from(e: LayoutError) -> Self {
        crate::core::Error::Other(e.0)
    }
}

fn fail<T>(text: String) -> Result<T, LayoutError> {
    Err(LayoutError(text))
}

// ---------------------------------------------------------------------------
// raw GPT
// ---------------------------------------------------------------------------

/// The primary GPT as bytes: protective MBR, header fields and the entry array.
#[derive(Clone, Debug, PartialEq)]
pub struct RawGpt {
    pub mbr: Vec<u8>,
    /// The first header_size bytes of LBA 1.
    pub header: Vec<u8>,
    /// One entry_size long byte string per slot.
    pub entries: Vec<Vec<u8>>,
    pub disk_sectors: u64,
    pub revision: u32,
    pub header_size: u32,
    pub current_lba: u64,
    pub backup_lba: u64,
    pub first_usable: u64,
    pub last_usable: u64,
    pub disk_guid: [u8; 16],
    pub entries_lba: u64,
    pub n_entries: usize,
    pub entry_size: usize,
}

impl RawGpt {
    pub fn new(mbr: Vec<u8>, header: Vec<u8>, entries: Vec<Vec<u8>>, disk_sectors: u64) -> RawGpt {
        let h = &header;
        RawGpt {
            revision: le32(h, 8),
            header_size: le32(h, 12),
            current_lba: le64(h, 24),
            backup_lba: le64(h, 32),
            first_usable: le64(h, 40),
            last_usable: le64(h, 48),
            disk_guid: h[56..72].try_into().unwrap(),
            entries_lba: le64(h, 72),
            n_entries: le32(h, 80) as usize,
            entry_size: le32(h, 84) as usize,
            mbr,
            header,
            entries,
            disk_sectors,
        }
    }

    pub fn read<R: Read + Seek + ?Sized>(f: &mut R, disk_sectors: u64) -> Result<RawGpt, LayoutError> {
        gpt::read_gpt(f)?; // checks signature and both CRCs
        let sector = SECTOR as usize;
        let mbr = gpt::read_at(f, 0, sector)?;
        let hdr = gpt::read_at(f, SECTOR, sector)?;
        let size = le32(&hdr, 12) as usize;
        let n = le32(&hdr, 80) as usize;
        let esize = le32(&hdr, 84) as usize;
        let lba = le64(&hdr, 72);
        let mut table = gpt::read_at(f, lba * SECTOR, (n * esize).div_ceil(sector) * sector)?;
        table.resize(n * esize, 0);
        let entries = table.chunks(esize).map(<[u8]>::to_vec).collect();
        let raw = RawGpt::new(mbr, hdr[..size].to_vec(), entries, disk_sectors);
        if raw.current_lba != 1 || raw.backup_lba != disk_sectors.wrapping_sub(1) {
            return fail(format!("GPT header does not match a disk of {disk_sectors} sectors (backup header at LBA {})", raw.backup_lba));
        }
        Ok(raw)
    }

    pub fn table_bytes(&self) -> Vec<u8> {
        self.entries.concat()
    }

    pub fn table_sectors(&self) -> u64 {
        ((self.n_entries * self.entry_size) as u64).div_ceil(SECTOR)
    }

    fn padded_table(&self) -> Vec<u8> {
        let mut table = self.table_bytes();
        table.resize((self.table_sectors() * SECTOR) as usize, 0);
        table
    }

    fn header_sector(&self, current: u64, backup: u64, entries_lba: u64) -> Vec<u8> {
        let mut h = self.header.clone();
        h[24..32].copy_from_slice(&current.to_le_bytes());
        h[32..40].copy_from_slice(&backup.to_le_bytes());
        h[72..80].copy_from_slice(&entries_lba.to_le_bytes());
        h[88..92].copy_from_slice(&crc32(&self.table_bytes()).to_le_bytes());
        h[16..20].fill(0);
        let crc = crc32(&h);
        h[16..20].copy_from_slice(&crc.to_le_bytes());
        h.resize(SECTOR as usize, 0);
        h
    }

    /// LBA 0 .. 1 + table sectors: MBR, header, entries.
    pub fn primary(&self) -> Vec<u8> {
        let mut out = self.mbr.clone();
        out.extend(self.header_sector(1, self.disk_sectors - 1, 2));
        out.extend(self.padded_table());
        out
    }

    pub fn backup_lba_start(&self) -> u64 {
        self.disk_sectors - 1 - self.table_sectors()
    }

    /// Entries then header, written from backup_lba_start() to the last sector.
    pub fn backup(&self) -> Vec<u8> {
        let mut out = self.padded_table();
        out.extend(self.header_sector(self.disk_sectors - 1, 1, self.backup_lba_start()));
        out
    }
}

pub fn entry_bytes(
    type_guid: &str,
    part_guid: &str,
    first: u64,
    last: u64,
    attrs: u64,
    name: &str,
    size: usize,
) -> Result<Vec<u8>, LayoutError> {
    let guid = |text: &str| gpt::guid_bytes(text).ok_or_else(|| LayoutError(format!("bad GUID: {text}")));
    let mut e = vec![0u8; size.max(128)];
    e[0..16].copy_from_slice(&guid(type_guid)?);
    e[16..32].copy_from_slice(&guid(part_guid)?);
    e[32..40].copy_from_slice(&first.to_le_bytes());
    e[40..48].copy_from_slice(&last.to_le_bytes());
    e[48..56].copy_from_slice(&attrs.to_le_bytes());
    let n: Vec<u8> = name.encode_utf16().flat_map(u16::to_le_bytes).collect();
    if n.len() > 72 {
        return fail(format!("partition name too long: {name}"));
    }
    e[56..56 + n.len()].copy_from_slice(&n);
    Ok(e)
}

#[derive(Clone, Debug, PartialEq)]
struct EntryInfo {
    name: String,
    first: u64,
    last: u64,
}

fn entry_info(e: &[u8]) -> Option<EntryInfo> {
    if e.len() < 128 || e[..16].iter().all(|b| *b == 0) {
        return None;
    }
    Some(EntryInfo { name: gpt::entry_name(&e[56..128]), first: le64(e, 32), last: le64(e, 40) })
}

// ---------------------------------------------------------------------------
// plan
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
pub struct Removed {
    pub slot: usize,
    pub name: String,
    pub size: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Created {
    pub slot: usize,
    pub name: &'static str,
    pub first: u64,
    pub last: u64,
    pub fs: &'static str,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Plan {
    /// RawGpt as read from the phone.
    pub before: RawGpt,
    /// RawGpt with the Android layout.
    pub after: RawGpt,
    pub removed: Vec<Removed>,
    pub created: Vec<Created>,
}

impl Plan {
    pub fn summary(&self) -> Vec<String> {
        let mut out = Vec::new();
        for r in &self.removed {
            out.push(format!("- p{:<3} {:<11} {:>6} MiB", r.slot, r.name, r.size / MIB));
        }
        for c in &self.created {
            let size = (c.last - c.first + 1) * SECTOR;
            out.push(format!("+ p{:<3} {:<11} {:>6} MiB  {:<5} @ {} MiB", c.slot, c.name, size / MIB, c.fs, c.first * SECTOR / MIB));
        }
        out
    }
}

/// The table partition.sh leaves on this disk. Fails when it does not apply.
///
/// `guid_factory` gives the GUID of each new partition; random ones when `None`.
pub fn make_plan(raw: &RawGpt, mut guid_factory: Option<&mut dyn FnMut() -> String>) -> Result<Plan, LayoutError> {
    let mut entries = raw.entries.clone();
    let mut infos: Vec<Option<EntryInfo>> = entries.iter().map(|e| entry_info(e)).collect();
    let names: Vec<String> = infos.iter().flatten().map(|i| i.name.clone()).collect();
    let has = |name: &str| names.iter().any(|n| n == name);
    for (name, _, _) in ANDROID_LAYOUT {
        if has(name) {
            return fail(format!("partition {name} already exists: the phone already has Android partitions"));
        }
    }
    for name in KEEP {
        if names.iter().filter(|n| *n == name).count() > 1 {
            return fail(format!("partition {name} appears twice"));
        }
    }
    let missing: Vec<&str> =
        ["EFIESP", "DPP", "MODEM_FS1", "MODEM_FS2", "MODEM_FSC", "MODEM_FSG", "SSD"].into_iter().filter(|n| !has(n)).collect();
    if !missing.is_empty() {
        return fail(format!("partitions missing: {}", missing.join(", ")));
    }

    let mut removed = Vec::new();
    for slot in 1..=infos.len() {
        let Some(info) = &infos[slot - 1] else { continue };
        if REMOVE.contains(&info.name.as_str()) {
            removed.push(Removed { slot, name: info.name.clone(), size: (info.last - info.first + 1) * SECTOR });
            entries[slot - 1] = vec![0u8; raw.entry_size];
            infos[slot - 1] = None;
        }
    }
    if removed.is_empty() {
        return fail("none of Data, MainOS, MMOS found".into());
    }

    // parted prints by start; partition.sh takes the last line
    let mut last: Option<&EntryInfo> = None;
    for info in infos.iter().flatten() {
        if last.is_none_or(|best| info.first > best.first) {
            last = Some(info);
        }
    }
    let last = last.ok_or_else(|| LayoutError("partitions missing: EFIESP".into()))?;
    if last.name != "EFIESP" {
        return fail(format!("the last partition on the disk is {}, not EFIESP: unexpected layout", last.name));
    }
    let end_mib = (last.last + 1) / SECTORS_PER_MIB;
    if (last.last + 1) % SECTORS_PER_MIB != 0 {
        return fail(format!("{} does not end on a MiB boundary", last.name));
    }

    let mut free_slots: Vec<usize> = (1..=infos.len()).filter(|s| infos[s - 1].is_none()).collect();
    let disk_end_mib = (raw.last_usable + 1) / SECTORS_PER_MIB;
    let mut created = Vec::new();
    let mut pos = end_mib;
    for (name, size, fs) in ANDROID_LAYOUT {
        if free_slots.is_empty() {
            return fail("no free GPT entry left".into());
        }
        let end = match size {
            None => disk_end_mib,
            Some(size) => pos + size,
        };
        if end > disk_end_mib || end <= pos {
            return fail(format!("{name} does not fit on the disk"));
        }
        let (first, last_s) = (pos * SECTORS_PER_MIB, end * SECTORS_PER_MIB - 1);
        let slot = free_slots.remove(0);
        let guid = match guid_factory.as_mut() {
            Some(factory) => factory(),
            None => gpt::guid_text(&util::random_guid()),
        };
        entries[slot - 1] = entry_bytes(LINUX_FS_GUID, &guid, first, last_s, 0, name, raw.entry_size)?;
        created.push(Created { slot, name, first, last: last_s, fs });
        pos = end;
    }
    let after = RawGpt::new(raw.mbr.clone(), raw.header.clone(), entries, raw.disk_sectors);
    Ok(Plan { before: raw.clone(), after, removed, created })
}

// ---------------------------------------------------------------------------
// independent check
// ---------------------------------------------------------------------------

/// Read-only disk made of a few byte regions; zeros elsewhere.
struct Regions<'a> {
    size: u64,
    regions: Vec<(u64, &'a [u8])>,
    pos: u64,
}

impl Regions<'_> {
    fn at(&mut self, offset: u64, size: usize) -> Vec<u8> {
        gpt::read_at(self, offset, size).unwrap_or_default()
    }
}

impl Read for Regions<'_> {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        let n = (out.len() as u64).min(self.size.saturating_sub(self.pos));
        let out = &mut out[..n as usize];
        out.fill(0);
        for (off, data) in &self.regions {
            let a = (*off).max(self.pos);
            let b = (off + data.len() as u64).min(self.pos + n);
            if a < b {
                out[(a - self.pos) as usize..(b - self.pos) as usize].copy_from_slice(&data[(a - off) as usize..(b - off) as usize]);
            }
        }
        self.pos += n;
        Ok(n as usize)
    }
}

impl Seek for Regions<'_> {
    fn seek(&mut self, to: SeekFrom) -> std::io::Result<u64> {
        self.pos = match to {
            SeekFrom::Start(p) => p,
            SeekFrom::Current(d) => self.pos.saturating_add_signed(d),
            SeekFrom::End(d) => self.size.saturating_add_signed(d),
        };
        Ok(self.pos)
    }
}

/// Checks the bytes about to be written (or read back) against the plan.
///
/// Returns a list of problems; empty means the table is what partition.sh would leave.
pub fn verify(plan: &Plan, primary: Option<&[u8]>, backup: Option<&[u8]>) -> Vec<String> {
    let own_primary;
    let primary = match primary {
        Some(p) => p,
        None => {
            own_primary = plan.after.primary();
            &own_primary
        }
    };
    let own_backup;
    let backup = match backup {
        Some(b) => b,
        None => {
            own_backup = plan.after.backup();
            &own_backup
        }
    };
    let raw = &plan.before;
    let sector = SECTOR as usize;
    let table_len = raw.n_entries * raw.entry_size;
    let mut errors: Vec<String> = Vec::new();
    let mut disk =
        Regions { size: raw.disk_sectors * SECTOR, regions: vec![(0, primary), (plan.after.backup_lba_start() * SECTOR, backup)], pos: 0 };
    let new = match gpt::read_gpt(&mut disk) {
        Ok(new) => new,
        Err(e) => return vec![format!("new primary GPT unreadable: {e}")],
    };
    if primary.get(..sector) != Some(raw.mbr.as_slice()) {
        errors.push("protective MBR changed".into());
    }

    // backup header and table
    let bh = disk.at((raw.disk_sectors - 1) * SECTOR, sector);
    if bh.get(..8) != Some(b"EFI PART".as_slice()) || bh.len() < sector {
        errors.push("no backup GPT header".into());
    } else {
        let size = (le32(&bh, 12) as usize).min(sector);
        let mut h = bh[..size].to_vec();
        let crc = le32(&bh, 16);
        if h.len() >= 20 {
            h[16..20].fill(0);
        }
        if crc32(&h) != crc {
            errors.push("backup GPT header CRC mismatch".into());
        }
        let (cur, alt) = (le64(&bh, 24), le64(&bh, 32));
        if cur != raw.disk_sectors - 1 || alt != 1 {
            errors.push("backup GPT header points to the wrong sectors".into());
        }
        let lba = le64(&bh, 72);
        let table = disk.at(lba.saturating_mul(SECTOR), table_len);
        if crc32(&table) != le32(&bh, 88) {
            errors.push("backup GPT table CRC mismatch".into());
        }
        if table != disk.at(2 * SECTOR, table_len) {
            errors.push("primary and backup tables differ".into());
        }
        if Some(&bh[40..72]) != primary.get(sector + 40..sector + 72) {
            errors.push("backup header geometry or disk GUID differs from the primary".into());
        }
    }

    // same header geometry as before
    if new.disk_guid != gpt::guid_text(&raw.disk_guid) {
        errors.push("disk GUID changed".into());
    }
    if new.last_lba != raw.last_usable {
        errors.push("last usable LBA changed".into());
    }

    // every entry not removed or created is unchanged, byte for byte
    let table = disk.at(2 * SECTOR, table_len);
    let touched: Vec<usize> = plan.removed.iter().map(|r| r.slot).chain(plan.created.iter().map(|c| c.slot)).collect();
    for slot in 1..=raw.n_entries {
        let now = table.get((slot - 1) * raw.entry_size..slot * raw.entry_size);
        if !touched.contains(&slot) && now != raw.entries.get(slot - 1).map(Vec::as_slice) {
            errors.push(format!("entry {slot} changed"));
        }
    }
    for name in KEEP {
        let a: Vec<EntryInfo> = raw.entries.iter().filter_map(|e| entry_info(e)).filter(|i| i.name == name).collect();
        let b: Vec<&gpt::Partition> = new.partitions.iter().filter(|p| p.name == name).collect();
        if a.len() != b.len() || (!a.is_empty() && (a[0].first, a[0].last) != (b[0].first, b[0].last)) {
            errors.push(format!("{name} moved or disappeared"));
        }
    }

    // removed and created partitions
    for name in REMOVE {
        if new.has(name) {
            errors.push(format!("{name} still present"));
        }
    }
    let order: Vec<&str> = ANDROID_LAYOUT.iter().map(|l| l.0).collect();
    let mut created: Vec<&gpt::Partition> = new.partitions.iter().filter(|p| order.contains(&p.name.as_str())).collect();
    created.sort_by_key(|p| p.first);
    let created_names: Vec<&str> = created.iter().map(|p| p.name.as_str()).collect();
    if created_names != order {
        errors.push(format!("Android partitions missing, repeated or out of order: {}", created_names.join(", ")));
    } else if let Some(efiesp) = new.by_name("EFIESP") {
        let mut pos = efiesp.last + 1;
        for (p, (name, size, _fs)) in created.iter().zip(ANDROID_LAYOUT) {
            if p.first != pos {
                errors.push(format!("{name} does not start right after the previous partition"));
            }
            if p.first % SECTORS_PER_MIB != 0 {
                errors.push(format!("{name} is not MiB aligned"));
            }
            if let Some(size) = size {
                if p.last < p.first || p.size() != size * MIB {
                    errors.push(format!(
                        "{name}: {} bytes instead of {size} MiB",
                        p.last.wrapping_sub(p.first).wrapping_add(1).wrapping_mul(SECTOR)
                    ));
                }
            }
            if p.type_guid != LINUX_FS_GUID || p.attrs != 0 {
                errors.push(format!("{name}: unexpected type or attributes"));
            }
            pos = p.last + 1;
        }
        let last = created[created.len() - 1];
        if last.last > raw.last_usable || (raw.last_usable + 1) - (last.last + 1) >= SECTORS_PER_MIB {
            errors.push("userdata does not end at the last whole MiB of the disk".into());
        }
    }

    // no overlaps, everything inside the usable area
    let mut spans: Vec<(u64, u64, &str)> = new.partitions.iter().map(|p| (p.first, p.last, p.name.as_str())).collect();
    spans.sort();
    for pair in spans.windows(2) {
        if pair[1].0 <= pair[0].1 {
            errors.push(format!("{} and {} overlap", pair[0].2, pair[1].2));
        }
    }
    for p in &new.partitions {
        if p.first < raw.first_usable || p.last > raw.last_usable {
            errors.push(format!("{} outside the usable area", p.name));
        }
    }
    errors
}
