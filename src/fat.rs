//! Small FAT12/16 reader and formatter.
//!
//! Reader: files from the phone's DPP partition (QCOM/WLAN.PROVISION, QCOM/BT.PROVISION:
//! long names). Formatter: the FAT file systems partition.sh makes with mkfs.fat on
//! aboot and modem, built on the PC because the recovery has no mkfs.fat; the aboot one
//! also gets lk1st (emmc_appsboot.mbn), as use_aboot() does on the 950 XL.

use std::fmt;

use crate::util::Local;

pub const SECTOR: usize = 512;

#[derive(Debug, Clone, PartialEq)]
pub struct FatError(pub String);

impl fmt::Display for FatError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for FatError {}

impl From<FatError> for crate::core::Error {
    fn from(e: FatError) -> Self {
        crate::core::Error::Other(e.0)
    }
}

fn fail<T>(text: impl Into<String>) -> Result<T, FatError> {
    Err(FatError(text.into()))
}

fn le16(d: &[u8], at: usize) -> Option<usize> {
    Some(u16::from_le_bytes([*d.get(at)?, *d.get(at + 1)?]) as usize)
}

fn ascii(raw: &[u8]) -> String {
    raw.iter().map(|b| if b.is_ascii() { *b as char } else { '\u{FFFD}' }).collect()
}

// ---------------------------------------------------------------------------
// reader
// ---------------------------------------------------------------------------

/// A name in a folder.
#[derive(Clone, Debug, PartialEq)]
pub struct DirEntry {
    pub name: String,
    pub is_dir: bool,
    pub cluster: usize,
    pub size: usize,
}

pub struct FatImage {
    d: Vec<u8>,
    pub spc: usize,
    pub reserved: usize,
    pub nfats: usize,
    pub root_entries: usize,
    pub fatsz: usize,
    pub total: usize,
    pub root_start: usize,
    pub root_sectors: usize,
    pub data_start: usize,
    pub clusters: i64,
    pub fat12: bool,
}

impl FatImage {
    pub fn new(data: Vec<u8>) -> Result<FatImage, FatError> {
        if data.len() < SECTOR || data[510..512] != [0x55, 0xAA] {
            return fail("no FAT boot sector");
        }
        let bps = le16(&data, 11).unwrap();
        let spc = data[13] as usize;
        let reserved = le16(&data, 14).unwrap();
        let nfats = data[16] as usize;
        let root_entries = le16(&data, 17).unwrap();
        let tot16 = le16(&data, 19).unwrap();
        let fatsz = le16(&data, 22).unwrap();
        let tot32 = u32::from_le_bytes(data[32..36].try_into().unwrap()) as usize;
        if bps != SECTOR || spc == 0 || fatsz == 0 {
            return fail("unsupported FAT geometry (FAT32 or not FAT)");
        }
        let total = if tot16 != 0 { tot16 } else { tot32 };
        let root_start = reserved + nfats * fatsz;
        let root_sectors = (root_entries * 32).div_ceil(SECTOR);
        let data_start = root_start + root_sectors;
        let clusters = (total as i64 - data_start as i64).div_euclid(spc as i64);
        Ok(FatImage {
            d: data,
            spc,
            reserved,
            nfats,
            root_entries,
            fatsz,
            total,
            root_start,
            root_sectors,
            data_start,
            clusters,
            fat12: clusters < 4085,
        })
    }

    /// The bytes between two offsets, as far as the image goes.
    fn span(&self, from: usize, to: usize) -> &[u8] {
        let to = to.min(self.d.len());
        self.d.get(from..to).unwrap_or_default()
    }

    fn fat(&self) -> &[u8] {
        self.span(self.reserved * SECTOR, (self.reserved + self.fatsz) * SECTOR)
    }

    fn next(&self, c: usize) -> Result<Option<usize>, FatError> {
        let broken = || FatError("broken cluster chain".into());
        if self.fat12 {
            let v = le16(self.fat(), c + c / 2).ok_or_else(broken)?;
            let v = if c & 1 != 0 { v >> 4 } else { v & 0xFFF };
            return Ok(if v >= 0xFF8 { None } else { Some(v) });
        }
        let v = le16(self.fat(), c * 2).ok_or_else(broken)?;
        Ok(if v >= 0xFFF8 { None } else { Some(v) })
    }

    fn chain(&self, first: usize, size: Option<usize>) -> Result<Vec<u8>, FatError> {
        let mut out = Vec::new();
        let mut seen = std::collections::HashSet::new();
        let mut c = Some(first);
        while let Some(cluster) = c.filter(|c| *c >= 2) {
            if !seen.insert(cluster) || cluster as i64 >= self.clusters + 2 {
                return fail("broken cluster chain");
            }
            let off = (self.data_start + (cluster - 2) * self.spc) * SECTOR;
            out.extend_from_slice(self.span(off, off + self.spc * SECTOR));
            c = self.next(cluster)?;
        }
        if let Some(size) = size {
            out.truncate(size);
        }
        Ok(out)
    }

    fn entries(raw: &[u8]) -> Vec<DirEntry> {
        let mut out = Vec::new();
        let mut lfn: Vec<Vec<u8>> = Vec::new();
        for e in raw.chunks_exact(32) {
            if e[0] == 0 {
                break;
            }
            if e[0] == 0xE5 {
                lfn.clear();
                continue;
            }
            if e[11] == 0x0F {
                lfn.insert(0, [&e[1..11], &e[14..26], &e[28..32]].concat());
                continue;
            }
            if e[11] & 0x08 != 0 {
                // volume label
                lfn.clear();
                continue;
            }
            let short = ascii(&e[0..8]).trim_end().to_string();
            let ext = ascii(&e[8..11]).trim_end().to_string();
            let mut name = if ext.is_empty() { short } else { format!("{short}.{ext}") };
            if !lfn.is_empty() {
                let units: Vec<u16> =
                    lfn.concat().chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|u| *u != 0).collect();
                name = String::from_utf16_lossy(&units);
            }
            lfn.clear();
            out.push(DirEntry {
                name,
                is_dir: e[11] & 0x10 != 0,
                cluster: le16(e, 26).unwrap(),
                size: u32::from_le_bytes(e[28..32].try_into().unwrap()) as usize,
            });
        }
        out
    }

    fn root(&self) -> &[u8] {
        self.span(self.root_start * SECTOR, self.data_start * SECTOR)
    }

    /// Follows the folders of a path; the names in the last one.
    fn folder(&self, parts: &[&str], path: &str) -> Result<Vec<DirEntry>, FatError> {
        let mut entries = FatImage::entries(self.root());
        for part in parts {
            let Some(found) = entries.iter().find(|e| e.name.to_uppercase() == part.to_uppercase()) else {
                return fail(format!("{path} not found"));
            };
            if !found.is_dir {
                return fail(format!("{part} is not a folder"));
            }
            entries = FatImage::entries(&self.chain(found.cluster, None)?);
        }
        Ok(entries)
    }

    /// Contents of a file, path like 'QCOM/WLAN.PROVISION' (case-insensitive).
    pub fn read(&self, path: &str) -> Result<Vec<u8>, FatError> {
        let normal = path.replace('\\', "/");
        let parts: Vec<&str> = normal.split('/').filter(|p| !p.is_empty()).collect();
        let Some((last, folders)) = parts.split_last() else { return fail(format!("{path} not found")) };
        let entries = self.folder(folders, path)?;
        let Some(found) = entries.iter().find(|e| e.name.to_uppercase() == last.to_uppercase()) else {
            return fail(format!("{path} not found"));
        };
        if found.is_dir {
            return fail(format!("{path} is a folder"));
        }
        if found.size == 0 {
            return Ok(Vec::new());
        }
        self.chain(found.cluster, Some(found.size))
    }

    /// The names in a folder ('' or '/' is the root), without `.` and `..`.
    pub fn list(&self, path: &str) -> Result<Vec<DirEntry>, FatError> {
        let normal = path.replace('\\', "/");
        let parts: Vec<&str> = normal.split('/').filter(|p| !p.is_empty()).collect();
        Ok(self.folder(&parts, path)?.into_iter().filter(|e| e.name != "." && e.name != "..").collect())
    }
}

// ---------------------------------------------------------------------------
// formatter
// ---------------------------------------------------------------------------

pub(crate) fn short_name(name: &str, n: usize) -> Vec<u8> {
    let upper = name.to_uppercase();
    let mut base: String = upper.chars().filter(|c| c.is_ascii_alphanumeric()).take(6).collect();
    if base.is_empty() {
        base = "FILE".into();
    }
    let suffix = format!("~{n}");
    base.truncate(8usize.saturating_sub(suffix.len()));
    let ext: String = match name.rsplit_once('.') {
        Some((_, ext)) => ext.to_uppercase().chars().filter(char::is_ascii).take(3).collect(),
        None => String::new(),
    };
    format!("{:<8}{:<3}", format!("{base}{suffix}"), ext).into_bytes()
}

pub(crate) fn lfn_entries(name: &str, short: &[u8]) -> Vec<[u8; 32]> {
    let mut csum = 0u8;
    for b in short {
        csum = ((csum & 1) << 7).wrapping_add(csum >> 1).wrapping_add(*b);
    }
    let units: Vec<u16> = name.encode_utf16().collect();
    let mut u: Vec<u8> = units.iter().flat_map(|c| c.to_le_bytes()).collect();
    if !units.len().is_multiple_of(13) {
        u.extend([0, 0]);
        while !u.len().is_multiple_of(26) {
            u.push(0xFF);
        }
    }
    let count = u.len() / 26;
    let mut out = Vec::new();
    for (i, c) in u.chunks(26).enumerate() {
        let i = i + 1;
        let mut e = [0u8; 32];
        e[0] = i as u8 | if i == count { 0x40 } else { 0 };
        e[1..11].copy_from_slice(&c[0..10]);
        e[11] = 0x0F;
        e[13] = csum;
        e[14..26].copy_from_slice(&c[10..22]);
        e[28..32].copy_from_slice(&c[22..26]);
        out.push(e);
    }
    out.reverse();
    out
}

fn label_bytes(label: &str) -> [u8; 11] {
    let mut out = [b' '; 11];
    for (slot, b) in out.iter_mut().zip(label.to_uppercase().bytes().filter(u8::is_ascii)) {
        *slot = b;
    }
    out
}

/// A FAT12 or FAT16 image of exactly `size` bytes with files in the root folder.
///
/// `volume_id` and `when` (seconds since 1970) default to the current time.
pub fn make_fat(
    size: u64,
    files: &[(String, Vec<u8>)],
    label: &str,
    volume_id: Option<u32>,
    when: Option<i64>,
) -> Result<Vec<u8>, FatError> {
    let total = (size / SECTOR as u64) as i64;
    if total < 64 {
        return fail("too small for FAT");
    }
    let (reserved, nfats, root_entries) = (1i64, 2i64, 512i64);
    let root_sectors = root_entries * 32 / SECTOR as i64;
    let mut geometry = None;
    for spc in [1i64, 2, 4, 8, 16, 32, 64] {
        // FAT size: iterate, because it depends on the cluster count
        let mut fatsz = 1i64;
        let (clusters, fat12) = loop {
            let clusters = (total - reserved - nfats * fatsz - root_sectors).div_euclid(spc);
            let fat12 = clusters < 4085;
            let need = if fat12 { ((clusters + 2) * 3 + 1) / 2 } else { (clusters + 2) * 2 };
            let need = (need + SECTOR as i64 - 1) / SECTOR as i64;
            if need <= fatsz {
                break (clusters, fat12);
            }
            fatsz = need;
        };
        if clusters < 65525 {
            geometry = Some((spc, fatsz, clusters, fat12));
            break;
        }
    }
    let Some((spc, fatsz, clusters, fat12)) = geometry else { return fail("too large for FAT16") };
    let (spc, fatsz, total) = (spc as usize, fatsz as usize, total as usize);
    let (reserved, nfats, root_entries, root_sectors) = (reserved as usize, nfats as usize, root_entries as usize, root_sectors as usize);
    let mut img = vec![0u8; total * SECTOR];
    let vid = volume_id.unwrap_or_else(|| crate::util::unix_time() as u64 as u32);

    let bs = &mut img[..SECTOR];
    bs[0..3].copy_from_slice(&[0xEB, 0x3C, 0x90]);
    bs[3..11].copy_from_slice(b"mkfs.fat");
    bs[11..13].copy_from_slice(&(SECTOR as u16).to_le_bytes());
    bs[13] = spc as u8;
    bs[14..16].copy_from_slice(&(reserved as u16).to_le_bytes());
    bs[16] = nfats as u8;
    bs[17..19].copy_from_slice(&(root_entries as u16).to_le_bytes());
    bs[19..21].copy_from_slice(&(if total < 65536 { total as u16 } else { 0 }).to_le_bytes());
    bs[21] = 0xF8;
    bs[22..24].copy_from_slice(&(fatsz as u16).to_le_bytes());
    bs[24..26].copy_from_slice(&32u16.to_le_bytes());
    bs[26..28].copy_from_slice(&64u16.to_le_bytes());
    bs[32..36].copy_from_slice(&(if total >= 65536 { total as u32 } else { 0 }).to_le_bytes());
    bs[36] = 0x80;
    bs[38] = 0x29;
    bs[39..43].copy_from_slice(&vid.to_le_bytes());
    bs[43..54].copy_from_slice(&label_bytes(label));
    bs[54..62].copy_from_slice(if fat12 { b"FAT12   " } else { b"FAT16   " });
    bs[510..512].copy_from_slice(&[0x55, 0xAA]);

    let mut fat = vec![0u8; fatsz * SECTOR];
    let mut set_fat = |c: usize, v: u16| {
        if fat12 {
            let o = c + c / 2;
            let cur = u16::from_le_bytes([fat[o], fat[o + 1]]);
            let cur = if c & 1 != 0 { (cur & 0x000F) | (v << 4) } else { (cur & 0xF000) | v };
            fat[o..o + 2].copy_from_slice(&cur.to_le_bytes());
        } else {
            fat[c * 2..c * 2 + 2].copy_from_slice(&v.to_le_bytes());
        }
    };
    let eoc: u16 = if fat12 { 0xFFF } else { 0xFFFF };
    set_fat(0, if fat12 { 0xF00 } else { 0xFF00 } | 0xF8);
    set_fat(1, eoc);

    let mut root: Vec<u8> = Vec::new();
    let mut lab = [0u8; 32];
    lab[0..11].copy_from_slice(&label_bytes(label));
    lab[11] = 0x08;
    root.extend(lab);
    let t = match when {
        Some(when) => Local::from_unix(when),
        None => Local::now(),
    };
    let ftime = ((t.hour << 11) | (t.minute << 5) | (t.second / 2)) as u16;
    let fdate = (((t.year - 1980).max(0) as u32) << 9 | (t.month << 5) | t.day) as u16;
    let data_start = reserved + nfats * fatsz + root_sectors;
    let cluster_bytes = spc * SECTOR;
    let mut nxt = 2usize;
    let mut sorted: Vec<&(String, Vec<u8>)> = files.iter().collect();
    sorted.sort_by(|a, b| a.0.cmp(&b.0));
    for (n, (name, data)) in sorted.into_iter().enumerate() {
        let short = short_name(name, n + 1);
        for e in lfn_entries(name, &short) {
            root.extend(e);
        }
        let count = data.len().div_ceil(cluster_bytes);
        if (nxt + count) as i64 > clusters + 2 {
            return fail(format!("{name} does not fit"));
        }
        let first = if count != 0 { nxt } else { 0 };
        for i in 0..count {
            set_fat(nxt + i, if i < count - 1 { (nxt + i + 1) as u16 } else { eoc });
            let off = (data_start + (nxt + i - 2) * spc) * SECTOR;
            let chunk = &data[i * cluster_bytes..data.len().min((i + 1) * cluster_bytes)];
            img[off..off + chunk.len()].copy_from_slice(chunk);
        }
        nxt += count;
        let mut e = [0u8; 32];
        e[0..11].copy_from_slice(&short);
        e[11] = 0x20;
        for (at, v) in [(14, ftime), (16, fdate), (18, fdate), (20, 0), (22, ftime), (24, fdate), (26, first as u16)] {
            e[at..at + 2].copy_from_slice(&v.to_le_bytes());
        }
        e[28..32].copy_from_slice(&(data.len() as u32).to_le_bytes());
        root.extend(e);
    }
    if root.len() > root_entries * 32 {
        return fail("too many files");
    }
    for i in 0..nfats {
        let off = (reserved + i * fatsz) * SECTOR;
        img[off..off + fat.len()].copy_from_slice(&fat);
    }
    let off = (reserved + nfats * fatsz) * SECTOR;
    img[off..off + root.len()].copy_from_slice(&root);
    Ok(img)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn files(list: &[(&str, &[u8])]) -> Vec<(String, Vec<u8>)> {
        list.iter().map(|(n, d)| (n.to_string(), d.to_vec())).collect()
    }

    #[test]
    fn short_names_and_long_name_entries() {
        assert_eq!(short_name("emmc_appsboot.mbn", 1), b"EMMCAP~1MBN");
        assert_eq!(short_name("a", 2), b"A~2        ");
        assert_eq!(short_name("...", 3), b"FILE~3     ");
        assert_eq!(short_name("emmc_appsboot.mbn", 12).len(), 11);
        let e = lfn_entries("emmc_appsboot.mbn", b"EMMCAP~1MBN");
        assert_eq!(e.len(), 2);
        assert_eq!(e[0][0], 0x42);
        assert_eq!(e[1][0], 0x01);
        assert_eq!(e[1][1], b'e');
        assert_eq!(e[0][11], 0x0F);
        // 13 characters fill one entry exactly: no terminator, no padding.
        assert_eq!(lfn_entries("abcdefghijklm", b"ABCDEF~1   ").len(), 1);
    }

    #[test]
    fn a_fat12_image_reads_back() {
        let lk = vec![0xA5u8; 300_000];
        let img = make_fat(
            1024 * 1024,
            &files(&[("emmc_appsboot.mbn", &lk), ("empty.txt", b"")]),
            "aboot",
            Some(0x1234_5678),
            Some(1_700_000_000),
        )
        .unwrap();
        assert_eq!(img.len(), 1024 * 1024);
        assert_eq!(&img[3..11], b"mkfs.fat");
        assert_eq!(&img[54..62], b"FAT12   ");
        assert_eq!(&img[43..54], b"ABOOT      ");
        assert_eq!(img[39..43], 0x1234_5678u32.to_le_bytes());
        let fat = FatImage::new(img).unwrap();
        assert!(fat.fat12);
        assert_eq!(fat.read("emmc_appsboot.mbn").unwrap(), lk);
        assert_eq!(fat.read("EMMC_APPSBOOT.MBN").unwrap(), lk);
        assert_eq!(fat.read("empty.txt").unwrap(), b"");
        assert_eq!(fat.read("missing.bin").unwrap_err().0, "missing.bin not found");
        assert_eq!(fat.read("empty.txt/x").unwrap_err().0, "empty.txt is not a folder");
        let names: Vec<String> = fat.list("").unwrap().into_iter().map(|e| e.name).collect();
        assert_eq!(names, ["emmc_appsboot.mbn", "empty.txt"]);
    }

    #[test]
    fn a_fat16_image_reads_back() {
        let big: Vec<u8> = (0..2_000_000u32).map(|i| (i * 7 % 251) as u8).collect();
        let img = make_fat(70 * 1024 * 1024, &files(&[("image/modem.b00", &big)]), "modem", Some(1), Some(0)).unwrap();
        assert_eq!(&img[54..62], b"FAT16   ");
        let fat = FatImage::new(img).unwrap();
        assert!(!fat.fat12);
        assert_eq!(fat.read("image/modem.b00").unwrap_err().0, "image/modem.b00 not found");
        // A name with a slash is one long name in the root folder, as the formatter only writes there.
        assert_eq!(fat.list("").unwrap()[0].name, "image/modem.b00");
    }

    #[test]
    fn sizes_that_cannot_be_fat() {
        assert_eq!(make_fat(63 * 512, &[], "X", None, None).unwrap_err().0, "too small for FAT");
        assert_eq!(make_fat(4u64 << 30, &[], "X", None, None).unwrap_err().0, "too large for FAT16");
        let err = make_fat(64 * 512, &files(&[("big.bin", &[0u8; 64 * 512])]), "X", None, None).unwrap_err();
        assert_eq!(err.0, "big.bin does not fit");
        assert_eq!(FatImage::new(vec![0u8; 512]).err().unwrap().0, "no FAT boot sector");
    }
}
