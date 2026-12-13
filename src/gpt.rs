//! Read-only GPT parser.
//!
//! Works on anything that reads and seeks (a Linux block device, a Windows
//! `\\.\PhysicalDriveN` handle or a disk image), so both platforms find the
//! phone's partitions the same way.

use std::fmt;
use std::io::{Read, Seek, SeekFrom};

use crate::util::crc32;

pub const SECTOR: u64 = 512;

/// Partitions that must exist on a Lumia in mass storage mode.
pub const LUMIA_REQUIRED: [&str; 4] = ["EFIESP", "MainOS", "PLAT", "DPP"];

/// GPT attribute bit 63: Windows assigns no drive letter.
pub const ATTR_NO_DRIVE_LETTER: u64 = 1 << 63;

#[derive(Debug)]
pub enum GptError {
    /// The disk could not be read.
    Io(std::io::Error),
    /// What was read is not a sound GPT.
    Bad(String),
}

impl fmt::Display for GptError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            GptError::Io(e) => write!(f, "{e}"),
            GptError::Bad(text) => f.write_str(text),
        }
    }
}

impl std::error::Error for GptError {}

impl From<std::io::Error> for GptError {
    fn from(e: std::io::Error) -> GptError {
        GptError::Io(e)
    }
}

impl From<GptError> for crate::core::Error {
    fn from(e: GptError) -> Self {
        crate::core::Error::Other(e.to_string())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Partition {
    /// 1-based slot number (Linux `/dev/sdX<index>`).
    pub index: u32,
    pub name: String,
    pub type_guid: String,
    pub part_guid: String,
    pub first: u64,
    pub last: u64,
    pub attrs: u64,
}

impl Partition {
    pub fn offset(&self) -> u64 {
        self.first * SECTOR
    }

    pub fn size(&self) -> u64 {
        (self.last - self.first + 1) * SECTOR
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Gpt {
    pub disk_guid: String,
    pub partitions: Vec<Partition>,
    /// The last sector partitions may use.
    pub last_lba: u64,
    pub entries_crc_ok: bool,
}

impl Gpt {
    pub fn by_name(&self, name: &str) -> Option<&Partition> {
        self.partitions.iter().find(|p| p.name == name)
    }

    pub fn names(&self) -> Vec<&str> {
        self.partitions.iter().map(|p| p.name.as_str()).collect()
    }

    pub fn has(&self, name: &str) -> bool {
        self.by_name(name).is_some()
    }

    pub fn looks_like_lumia(&self) -> bool {
        LUMIA_REQUIRED.iter().all(|n| self.has(n))
    }

    pub fn has_android(&self) -> bool {
        self.has("boot") && self.has("system")
    }
}

/// Up to `size` bytes at `offset`: fewer only when the file ends first.
pub fn read_at<R: Read + Seek + ?Sized>(f: &mut R, offset: u64, size: usize) -> std::io::Result<Vec<u8>> {
    f.seek(SeekFrom::Start(offset))?;
    let mut data = vec![0u8; size];
    let mut have = 0;
    while have < size {
        match f.read(&mut data[have..]) {
            Ok(0) => break,
            Ok(n) => have += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    data.truncate(have);
    Ok(data)
}

/// A GUID as text (upper case) from its 16 bytes on disk.
pub fn guid_text(raw: &[u8]) -> String {
    format!(
        "{:08X}-{:04X}-{:04X}-{:02X}{:02X}-{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}",
        u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]),
        u16::from_le_bytes([raw[4], raw[5]]),
        u16::from_le_bytes([raw[6], raw[7]]),
        raw[8],
        raw[9],
        raw[10],
        raw[11],
        raw[12],
        raw[13],
        raw[14],
        raw[15]
    )
}

/// The 16 bytes on disk of a GUID written as text, with or without braces.
pub fn guid_bytes(text: &str) -> Option<[u8; 16]> {
    let digits: String = text.trim().trim_start_matches('{').trim_end_matches('}').chars().filter(|c| *c != '-').collect();
    if digits.len() != 32 {
        return None;
    }
    let b = crate::util::unhex(&digits)?;
    Some([b[3], b[2], b[1], b[0], b[5], b[4], b[7], b[6], b[8], b[9], b[10], b[11], b[12], b[13], b[14], b[15]])
}

#[allow(dead_code)]
pub(crate) fn le16(d: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([d[at], d[at + 1]])
}

pub(crate) fn le32(d: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([d[at], d[at + 1], d[at + 2], d[at + 3]])
}

pub(crate) fn le64(d: &[u8], at: usize) -> u64 {
    u64::from_le_bytes([d[at], d[at + 1], d[at + 2], d[at + 3], d[at + 4], d[at + 5], d[at + 6], d[at + 7]])
}

/// The name of a partition from its 72 bytes of UTF-16.
pub(crate) fn entry_name(raw: &[u8]) -> String {
    let units: Vec<u16> = raw.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|u| *u != 0).collect();
    String::from_utf16_lossy(&units)
}

/// Parses the primary GPT.
///
/// Reads are sector aligned, as Windows raw disk handles require.
pub fn read_gpt<R: Read + Seek + ?Sized>(f: &mut R) -> Result<Gpt, GptError> {
    let bad = |text: String| Err(GptError::Bad(text));
    let hdr = read_at(f, SECTOR, SECTOR as usize)?;
    if hdr.len() < 92 || &hdr[..8] != b"EFI PART" {
        return bad("no GPT header at LBA 1".into());
    }
    let hsize = le32(&hdr, 12) as usize;
    let hcrc = le32(&hdr, 16);
    let last_usable = le64(&hdr, 48);
    let disk_guid = &hdr[56..72];
    let entries_lba = le64(&hdr, 72);
    let n_entries = le32(&hdr, 80) as usize;
    let entry_size = le32(&hdr, 84) as usize;
    let entries_crc = le32(&hdr, 88);
    if hsize < 92 || hsize > SECTOR as usize || hsize > hdr.len() {
        return bad(format!("bad GPT header size {hsize}"));
    }
    let mut check = hdr[..hsize].to_vec();
    check[16..20].fill(0);
    if crc32(&check) != hcrc {
        return bad("GPT header CRC mismatch".into());
    }
    if !(128..=4096).contains(&entry_size) || n_entries > 1024 {
        return bad("unexpected GPT entry table".into());
    }
    let table_len = n_entries * entry_size;
    let aligned = table_len.div_ceil(SECTOR as usize) * SECTOR as usize;
    let offset = entries_lba.checked_mul(SECTOR).ok_or_else(|| GptError::Bad("unexpected GPT entry table".into()))?;
    let mut table = read_at(f, offset, aligned)?;
    table.truncate(table_len);
    let crc_ok = crc32(&table) == entries_crc;
    let mut partitions = Vec::new();
    for i in 0..n_entries {
        let Some(e) = table.get(i * entry_size..(i + 1) * entry_size) else { break };
        if e[..16].iter().all(|b| *b == 0) {
            continue;
        }
        partitions.push(Partition {
            index: i as u32 + 1,
            name: entry_name(&e[56..128]),
            type_guid: guid_text(&e[..16]),
            part_guid: guid_text(&e[16..32]),
            first: le64(e, 32),
            last: le64(e, 40),
            attrs: le64(e, 48),
        });
    }
    if !crc_ok {
        return bad("GPT partition table CRC mismatch".into());
    }
    Ok(Gpt { disk_guid: guid_text(disk_guid), partitions, last_lba: last_usable, entries_crc_ok: crc_ok })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guids_round_trip_in_disk_order() {
        let raw = [0x28, 0x73, 0x2A, 0xC1, 0x1F, 0xF8, 0xD2, 0x11, 0xBA, 0x4B, 0x00, 0xA0, 0xC9, 0x3E, 0xC9, 0x3B];
        assert_eq!(guid_text(&raw), "C12A7328-F81F-11D2-BA4B-00A0C93EC93B");
        assert_eq!(guid_bytes("c12a7328-f81f-11d2-ba4b-00a0c93ec93b"), Some(raw));
        assert_eq!(guid_bytes("{C12A7328-F81F-11D2-BA4B-00A0C93EC93B}"), Some(raw));
        assert_eq!(guid_bytes("C12A7328"), None);
        assert_eq!(guid_bytes("G12A7328-F81F-11D2-BA4B-00A0C93EC93B"), None);
    }

    #[test]
    fn a_disk_without_gpt_is_refused() {
        let mut empty = std::io::Cursor::new(vec![0u8; 4096]);
        assert!(matches!(read_gpt(&mut empty), Err(GptError::Bad(m)) if m == "no GPT header at LBA 1"));
        let mut short = std::io::Cursor::new(vec![0u8; 100]);
        assert!(read_gpt(&mut short).is_err());
    }

    #[test]
    fn names_stop_at_the_first_nul() {
        let mut raw = [0u8; 72];
        for (i, c) in "EFIESP".encode_utf16().enumerate() {
            raw[i * 2..i * 2 + 2].copy_from_slice(&c.to_le_bytes());
        }
        raw[20] = b'x';
        assert_eq!(entry_name(&raw), "EFIESP");
    }
}
