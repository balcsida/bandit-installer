//! Made-up phones for the tests: the partition tables of the two Lumias and disk images built from them.
//!
//! Nothing here runs in an install. It is part of the library so that the unit tests, the
//! tests that run the real program and the fake phone all build the same disks.

use std::io::{Seek, SeekFrom, Write};
use std::path::Path;

use crate::gpt::{self, SECTOR};
use crate::layout::RawGpt;
use crate::util;

/// The eMMC of both phones (32 GB).
pub const DISK_SECTORS: u64 = 61_071_360;

/// start, size, type, name, attrs (from the GPT of an RM-937, without its GUIDs)
pub const LUMIA1520: &str = "\
4096 16384 EBD0A0A2-B9E5-4433-87C0-68B6B72699C7 DPP 63
20480 3072 638FF8E2-22C9-E33B-8F5D-0E81686A68CB MODEM_FSG 63
24576 3072 EBBEADAF-22C9-E33B-8F5D-0E81686A68CB MODEM_FS1 63
28672 3072 0A288B1F-22C9-E33B-8F5D-0E81686A68CB MODEM_FS2 63
32768 32 57B90A16-22C9-E33B-8F5D-0E81686A68CB MODEM_FSC 63
36864 32 20A0C19C-286A-42FA-9CE7-F64C3226A794 DDR 63
40960 32 2C86E742-745E-4FDD-BFD8-B6A7AC638772 SSD 63
45056 512 ABAA8F43-1E0D-4271-AAEF-7E6955009553 BACKUP_BS_NV 63
49152 512 6BB94537-7D1C-44D0-9DFE-6D77C011DBFC UEFI_RT_NV 63
53248 1024 A3381699-350C-465E-BD5D-FA3AB901A39A BACKUP_SBL1 63
57344 64 D4E0D938-B7FA-48C1-9D21-BC5ED5C4B203 DBI 63
61440 4096 A3381699-350C-465E-BD5D-FA3AB901A39A BACKUP_UEFI 63
65536 1000 A3381699-350C-465E-BD5D-FA3AB901A39A BACKUP_RPM 63
69632 1000 A3381699-350C-465E-BD5D-FA3AB901A39A BACKUP_TZ 63
73728 1024 A3381699-350C-465E-BD5D-FA3AB901A39A BACKUP_WINSECAPP 63
77824 32768 A3381699-350C-465E-BD5D-FA3AB901A39A BACKUP_TZAPPS 63
110592 1024 DEA0BA2C-CBDD-4805-B4F9-F428251C3E98 SBL1 63
114688 64 A3381699-350C-465E-BD5D-FA3AB901A39A BACKUP_DBI 63
118784 4096 400FFDCD-22E0-47E7-9A23-F16ED9382388 UEFI 63
122880 1000 098DF793-D712-413D-9D4E-89D711772228 RPM 63
126976 1000 A053AA7F-40B8-4B1C-BA08-2F68AC71A4F4 TZ 63
131072 1024 69B4201F-A5AD-45EB-9F49-45B38CCDAEF5 WINSECAPP 63
135168 32768 14D11C40-2A3D-4F97-882D-103A1EC09333 TZAPPS 63
167936 16384 543C031A-4CB6-4897-BFFE-4B485768A8AD PLAT 63
184320 65536 EBD0A0A2-B9E5-4433-87C0-68B6B72699C7 EFIESP 63
249856 8512 EBD0A0A2-B9E5-4433-87C0-68B6B72699C7 MMOS 63
262144 5155616 EBD0A0A2-B9E5-4433-87C0-68B6B72699C7 MainOS -
5423104 55648223 EBD0A0A2-B9E5-4433-87C0-68B6B72699C7 Data 63
45568 512 F0B4F48B-AEBA-4ECF-9142-5DC30CDC3E77 UEFI_BS_NV 63
64 1 1F9FEBA9-D568-4516-B6E3-1B29135A12E1 IS_UNLOCKED -
";

/// Lumia 930 (martini): the GPT read from a real RM-1045 unlocked with WPinternals
/// (13/11/2026, without its partition GUIDs). Compared with the official FFU
/// (02540.00019.15236.45005, Windows Phone 8.10.14234) MainOS is larger, Data starts
/// later and BACKUP_BS_NV is there, with UEFI_BS_NV moved after it, as on the 1520.
/// Same eMMC size as the 1520 (61071360 sectors). EFIESP also ends at 122 MiB.
pub const LUMIA930: &str = "\
4096 16384 EBD0A0A2-B9E5-4433-87C0-68B6B72699C7 DPP 63
20480 3072 638FF8E2-22C9-E33B-8F5D-0E81686A68CB MODEM_FSG 63
24576 3072 EBBEADAF-22C9-E33B-8F5D-0E81686A68CB MODEM_FS1 63
28672 3072 0A288B1F-22C9-E33B-8F5D-0E81686A68CB MODEM_FS2 63
32768 32 57B90A16-22C9-E33B-8F5D-0E81686A68CB MODEM_FSC 63
36864 32 20A0C19C-286A-42FA-9CE7-F64C3226A794 DDR 63
40960 32 2C86E742-745E-4FDD-BFD8-B6A7AC638772 SSD 63
45056 512 0225AF4A-CABA-49C6-BDF8-4E6965E033DF BACKUP_BS_NV 63
49152 512 6BB94537-7D1C-44D0-9DFE-6D77C011DBFC UEFI_RT_NV 63
53248 1024 DEA0BA2C-CBDD-4805-B4F9-F428251C3E98 SBL1 63
57344 64 D4E0D938-B7FA-48C1-9D21-BC5ED5C4B203 DBI 63
61440 4096 400FFDCD-22E0-47E7-9A23-F16ED9382388 UEFI 63
65536 1000 098DF793-D712-413D-9D4E-89D711772228 RPM 63
69632 1000 A053AA7F-40B8-4B1C-BA08-2F68AC71A4F4 TZ 63
73728 1024 69B4201F-A5AD-45EB-9F49-45B38CCDAEF5 WINSECAPP 63
77824 32768 14D11C40-2A3D-4F97-882D-103A1EC09333 TZAPPS 63
110592 1024 A3381699-350C-465E-BD5D-FA3AB901A39A BACKUP_SBL1 63
114688 64 A3381699-350C-465E-BD5D-FA3AB901A39A BACKUP_DBI 63
118784 4096 A3381699-350C-465E-BD5D-FA3AB901A39A BACKUP_UEFI 63
122880 1000 A3381699-350C-465E-BD5D-FA3AB901A39A BACKUP_RPM 63
126976 1000 A3381699-350C-465E-BD5D-FA3AB901A39A BACKUP_TZ 63
131072 1024 A3381699-350C-465E-BD5D-FA3AB901A39A BACKUP_WINSECAPP 63
135168 32768 A3381699-350C-465E-BD5D-FA3AB901A39A BACKUP_TZAPPS 63
167936 16384 543C031A-4CB6-4897-BFFE-4B485768A8AD PLAT 63
184320 65536 EBD0A0A2-B9E5-4433-87C0-68B6B72699C7 EFIESP 63
249856 8512 EBD0A0A2-B9E5-4433-87C0-68B6B72699C7 MMOS 63
262144 5384384 EBD0A0A2-B9E5-4433-87C0-68B6B72699C7 MainOS -
5652480 55418847 EBD0A0A2-B9E5-4433-87C0-68B6B72699C7 Data 63
45568 512 F0B4F48B-AEBA-4ECF-9142-5DC30CDC3E77 UEFI_BS_NV 63
64 1 5DD0A8EB-940B-4FE7-BB94-D322F6D1DFDA IS_UNLOCKED -
";

/// The table of a phone by codename.
pub fn table(codename: &str) -> &'static str {
    if codename == "martini" {
        LUMIA930
    } else {
        LUMIA1520
    }
}

/// One row of a table.
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub start: u64,
    pub size: u64,
    pub type_guid: String,
    pub name: String,
    pub no_drive_letter: bool,
}

pub fn rows(table: &str) -> Vec<Row> {
    table
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|line| {
            let f: Vec<&str> = line.split_whitespace().collect();
            Row {
                start: f[0].parse().unwrap(),
                size: f[1].parse().unwrap(),
                type_guid: f[2].to_string(),
                name: f[3].to_string(),
                no_drive_letter: f[4] == "63",
            }
        })
        .collect()
}

/// A GUID that only depends on `seed`, so a test disk is the same every time.
pub fn guid_for(seed: &str) -> String {
    let hash = util::unhex(&util::sha256_hex(seed.as_bytes())).unwrap();
    let mut g: [u8; 16] = hash[..16].try_into().unwrap();
    g[7] = (g[7] & 0x0F) | 0x40;
    g[8] = (g[8] & 0x3F) | 0x80;
    gpt::guid_text(&g)
}

/// The GPT sfdisk would write for a table: rows take the slots in their order,
/// the usable area is LBA 34 to `disk_sectors - 34`, GUIDs come from `seed`.
pub fn raw_gpt(table: &str, disk_sectors: u64, seed: &str) -> RawGpt {
    let mut mbr = vec![0u8; SECTOR as usize];
    mbr[446 + 1..446 + 4].copy_from_slice(&[0x00, 0x02, 0x00]);
    mbr[446 + 4] = 0xEE;
    mbr[446 + 5..446 + 8].copy_from_slice(&[0xFF, 0xFF, 0xFF]);
    mbr[446 + 8..446 + 12].copy_from_slice(&1u32.to_le_bytes());
    mbr[446 + 12..446 + 16].copy_from_slice(&((disk_sectors - 1).min(0xFFFF_FFFF) as u32).to_le_bytes());
    mbr[510..512].copy_from_slice(&[0x55, 0xAA]);

    let mut header = vec![0u8; 92];
    header[0..8].copy_from_slice(b"EFI PART");
    header[8..12].copy_from_slice(&0x0001_0000u32.to_le_bytes());
    header[12..16].copy_from_slice(&92u32.to_le_bytes());
    header[24..32].copy_from_slice(&1u64.to_le_bytes());
    header[32..40].copy_from_slice(&(disk_sectors - 1).to_le_bytes());
    header[40..48].copy_from_slice(&34u64.to_le_bytes());
    header[48..56].copy_from_slice(&(disk_sectors - 34).to_le_bytes());
    header[56..72].copy_from_slice(&gpt::guid_bytes(&guid_for(&format!("{seed}/disk"))).unwrap());
    header[72..80].copy_from_slice(&2u64.to_le_bytes());
    header[80..84].copy_from_slice(&128u32.to_le_bytes());
    header[84..88].copy_from_slice(&128u32.to_le_bytes());

    let mut entries = vec![vec![0u8; 128]; 128];
    for (slot, row) in rows(table).iter().enumerate() {
        let attrs = if row.no_drive_letter { gpt::ATTR_NO_DRIVE_LETTER } else { 0 };
        let guid = guid_for(&format!("{seed}/{}", row.name));
        entries[slot] =
            crate::layout::entry_bytes(&row.type_guid, &guid, row.start, row.start + row.size - 1, attrs, &row.name, 128).unwrap();
    }
    // With the checksums in the header, as a table read from a disk has them.
    let sector = RawGpt::new(mbr.clone(), header, entries.clone(), disk_sectors).primary();
    RawGpt::new(mbr, sector[SECTOR as usize..SECTOR as usize + 92].to_vec(), entries, disk_sectors)
}

/// Marks a file as sparse, so that a 31 GB image takes only what is written to it.
#[cfg(windows)]
pub fn make_sparse(file: &std::fs::File) -> std::io::Result<()> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::System::Ioctl::FSCTL_SET_SPARSE;
    use windows_sys::Win32::System::IO::DeviceIoControl;
    let mut returned = 0u32;
    // SAFETY: the handle is open for the whole call; the request takes no buffers.
    let ok = unsafe {
        DeviceIoControl(
            file.as_raw_handle() as _,
            FSCTL_SET_SPARSE,
            std::ptr::null(),
            0,
            std::ptr::null_mut(),
            0,
            &mut returned,
            std::ptr::null_mut(),
        )
    };
    if ok == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

/// Marks a file as sparse: files with holes are sparse on their own on Unix.
#[cfg(not(windows))]
pub fn make_sparse(_file: &std::fs::File) -> std::io::Result<()> {
    Ok(())
}

/// Writes bytes at an offset of a disk image.
pub fn write_at(path: &Path, offset: u64, data: &[u8]) -> std::io::Result<()> {
    let mut f = std::fs::OpenOptions::new().write(true).open(path)?;
    f.seek(SeekFrom::Start(offset))?;
    f.write_all(data)
}

/// A sparse disk image of `disk_sectors` sectors with the table of a phone, and nothing in the partitions.
pub fn make_disk(path: &Path, table: &str, disk_sectors: u64, seed: &str) -> std::io::Result<RawGpt> {
    let raw = raw_gpt(table, disk_sectors, seed);
    let mut f = std::fs::File::create(path)?;
    make_sparse(&f)?;
    f.set_len(disk_sectors * SECTOR)?;
    f.write_all(&raw.primary())?;
    f.seek(SeekFrom::Start(raw.backup_lba_start() * SECTOR))?;
    f.write_all(&raw.backup())?;
    Ok(raw)
}

/// Bytes that look random and only depend on `seed`.
pub fn noise(seed: &str, len: usize) -> Vec<u8> {
    let hash = util::unhex(&util::sha256_hex(seed.as_bytes())).unwrap();
    let mut state = u64::from_le_bytes(hash[..8].try_into().unwrap()) | 1;
    let mut out = Vec::with_capacity(len + 8);
    while out.len() < len {
        state ^= state >> 12;
        state ^= state << 25;
        state ^= state >> 27;
        out.extend(state.wrapping_mul(0x2545_F491_4F6C_DD1D).to_le_bytes());
    }
    out.truncate(len);
    out
}

/// A small valid Android boot image (header v0, page 2048, 1-byte kernel), `size` bytes long.
pub fn boot_image(tag: &str, size: usize) -> Vec<u8> {
    let mut h = vec![0u8; 2048];
    h[..8].copy_from_slice(b"ANDROID!");
    for (i, v) in [1u32, 0x8000, 0, 0, 0, 0, 0x100, 2048, 0, 0].into_iter().enumerate() {
        h[8 + 4 * i..12 + 4 * i].copy_from_slice(&v.to_le_bytes());
    }
    h[48..48 + tag.len()].copy_from_slice(tag.as_bytes());
    h.extend(noise(&format!("boot image {tag}"), size - 2048));
    h
}

#[derive(Default)]
struct Folder {
    folders: Vec<(String, Folder)>,
    files: Vec<(String, Vec<u8>)>,
}

impl Folder {
    fn add(&mut self, path: &[&str], data: &[u8], is_folder: bool) {
        match path {
            [] => {}
            [name] if !is_folder => self.files.push((name.to_string(), data.to_vec())),
            [first, rest @ ..] => {
                let at = self.folders.iter().position(|(name, _)| name == first).unwrap_or_else(|| {
                    self.folders.push((first.to_string(), Folder::default()));
                    self.folders.len() - 1
                });
                self.folders[at].1.add(rest, data, is_folder);
            }
        }
    }

    /// Bytes its entries take ("." and ".." included when it is not the root).
    fn size(&self, root: bool) -> usize {
        let names = self.folders.iter().map(|f| &f.0).chain(self.files.iter().map(|f| &f.0));
        32 * (names.map(|n| n.encode_utf16().count().div_ceil(13) + 1).sum::<usize>() + if root { 0 } else { 2 })
    }
}

struct FatTree {
    img: Vec<u8>,
    fat: Vec<u16>,
    next: usize,
    cluster_bytes: usize,
    data_start: usize,
}

impl FatTree {
    const TIME: u16 = 12 << 11;
    const DATE: u16 = ((2026 - 1980) << 9) | (11 << 5) | 1;

    /// The first of the clusters taken for `bytes` bytes (0 for nothing): they follow each other.
    fn alloc(&mut self, bytes: usize) -> u16 {
        let count = bytes.div_ceil(self.cluster_bytes);
        if count == 0 {
            return 0;
        }
        let first = self.next;
        assert!(first + count <= self.fat.len(), "the files do not fit in the FAT image");
        for i in 0..count {
            self.fat[first + i] = if i + 1 < count { (first + i + 1) as u16 } else { 0xFFFF };
        }
        self.next += count;
        first as u16
    }

    fn put(&mut self, cluster: u16, data: &[u8]) {
        let at = self.data_start + (cluster as usize - 2) * self.cluster_bytes;
        self.img[at..at + data.len()].copy_from_slice(data);
    }

    fn short_entry(short: &[u8], attr: u8, cluster: u16, size: u32) -> [u8; 32] {
        let mut e = [0u8; 32];
        e[..11].copy_from_slice(short);
        e[11] = attr;
        for (at, v) in [(14, Self::TIME), (16, Self::DATE), (18, Self::DATE), (22, Self::TIME), (24, Self::DATE), (26, cluster)] {
            e[at..at + 2].copy_from_slice(&v.to_le_bytes());
        }
        e[28..32].copy_from_slice(&size.to_le_bytes());
        e
    }

    fn entry(name: &str, n: usize, attr: u8, cluster: u16, size: u32) -> Vec<u8> {
        let short = crate::fat::short_name(name, n);
        let mut out: Vec<u8> = crate::fat::lfn_entries(name, &short).concat();
        out.extend(Self::short_entry(&short, attr, cluster, size));
        out
    }

    /// The entries of a folder, after writing what is in it.
    fn folder(&mut self, folder: &Folder, own: u16, parent: u16) -> Vec<u8> {
        let mut out = Vec::new();
        if own != 0 {
            out.extend(Self::short_entry(b".          ", 0x10, own, 0));
            out.extend(Self::short_entry(b"..         ", 0x10, parent, 0));
        }
        let mut n = 0;
        for (name, sub) in &folder.folders {
            n += 1;
            let first = self.alloc(sub.size(false));
            let entries = self.folder(sub, first, own);
            self.put(first, &entries);
            out.extend(Self::entry(name, n, 0x10, first, 0));
        }
        for (name, data) in &folder.files {
            n += 1;
            let first = self.alloc(data.len());
            if first != 0 {
                self.put(first, data);
            }
            out.extend(Self::entry(name, n, 0x20, first, data.len() as u32));
        }
        out
    }
}

/// A FAT16 image of `size` bytes with files in folders, such as "QCOM/BT.PROVISION"; a path
/// that ends with "/" makes an empty folder. For the DPP, PLAT and EFIESP of a made-up phone:
/// [`crate::fat::make_fat`], which the installer formats with, only writes into the root folder.
pub fn fat_tree(size: u64, files: &[(&str, &[u8])]) -> Vec<u8> {
    let sector = SECTOR as usize;
    let total = (size / SECTOR) as usize;
    let (reserved, nfats, root_entries) = (1usize, 2usize, 512usize);
    let root_sectors = root_entries * 32 / sector;
    let (mut spc, mut fatsz) = (1usize, 1usize);
    let clusters = loop {
        let clusters = (total - reserved - nfats * fatsz - root_sectors) / spc;
        let need = ((clusters + 2) * 2).div_ceil(sector);
        if need > fatsz {
            fatsz = need;
        } else if clusters >= 65525 {
            (spc, fatsz) = (spc * 2, 1);
        } else {
            break clusters;
        }
    };
    assert!(clusters >= 4085, "too small for FAT16");
    let mut tree = Folder::default();
    for (path, data) in files {
        let parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
        tree.add(&parts, data, path.ends_with('/'));
    }
    let data_start = (reserved + nfats * fatsz + root_sectors) * sector;
    let mut t = FatTree { img: vec![0u8; total * sector], fat: vec![0u16; clusters + 2], next: 2, cluster_bytes: spc * sector, data_start };
    (t.fat[0], t.fat[1]) = (0xFFF8, 0xFFFF);
    let root = t.folder(&tree, 0, 0);
    assert!(root.len() <= root_entries * 32, "too many files in the root folder");

    let FatTree { mut img, fat, .. } = t;
    let bs = &mut img[..sector];
    bs[0..3].copy_from_slice(&[0xEB, 0x3C, 0x90]);
    bs[3..11].copy_from_slice(b"mkfs.fat");
    bs[11..13].copy_from_slice(&(sector as u16).to_le_bytes());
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
    bs[39..43].copy_from_slice(&0x1520_0930u32.to_le_bytes());
    bs[43..54].copy_from_slice(b"NO NAME    ");
    bs[54..62].copy_from_slice(b"FAT16   ");
    bs[510..512].copy_from_slice(&[0x55, 0xAA]);
    let fat_bytes: Vec<u8> = fat.iter().flat_map(|v| v.to_le_bytes()).collect();
    for i in 0..nfats {
        let at = (reserved + i * fatsz) * sector;
        img[at..at + fat_bytes.len()].copy_from_slice(&fat_bytes);
    }
    let at = (reserved + nfats * fatsz) * sector;
    img[at..at + root.len()].copy_from_slice(&root);
    img
}

/// The Wi-Fi addresses in the DPP of a made-up phone.
pub const WLAN_MACS: [&str; 4] = ["A0B1C2D3E4F0", "A0B1C2D3E4F1", "A0B1C2D3E4F2", "A0B1C2D3E4F3"];
/// Its Bluetooth address.
pub const BT_MAC: &str = "0C1D2E3F4A5B";
/// The partitions with the modem's data.
pub const MODEM_PARTS: [&str; 5] = ["MODEM_FS1", "MODEM_FS2", "MODEM_FSC", "MODEM_FSG", "SSD"];

/// What is written on a made-up phone. Kept in memory: an image is 29 GB of holes, slow to
/// copy, so each test writes a fresh one from here.
#[derive(Clone)]
pub struct PhoneDisk {
    pub table: String,
    pub raw: RawGpt,
    /// (name, content from the start of the partition)
    parts: Vec<(String, Vec<u8>)>,
}

/// What to put on a made-up phone that still runs Windows.
pub struct PhoneSpec<'a> {
    pub table: &'a str,
    pub seed: &'a str,
    /// TYPE of Nokia/product.dat in the DPP ("RM-937"); None for a DPP without that file.
    pub model: Option<&'a str>,
    /// lk1st already on EFIESP (the boot chain was installed).
    pub lk: Option<&'a [u8]>,
    /// EFI/Microsoft/Boot/BCD on EFIESP.
    pub bcd: &'a [u8],
}

impl PhoneDisk {
    /// A disk with the table of a phone and nothing in the partitions.
    pub fn empty(table: &str, seed: &str) -> PhoneDisk {
        PhoneDisk { table: table.to_string(), raw: raw_gpt(table, DISK_SECTORS, seed), parts: Vec::new() }
    }

    /// A phone with Windows: DPP with the provisioning files, PLAT, EFIESP and the modem partitions.
    pub fn windows(spec: &PhoneSpec) -> PhoneDisk {
        let mut disk = PhoneDisk::empty(spec.table, spec.seed);
        let seed = spec.seed;
        let wlan = [&[1u8, 2, 3][..], &util::unhex(&WLAN_MACS.concat()).unwrap()].concat();
        let bt = [&[1u8, 6][..], &util::unhex(BT_MAC).unwrap()].concat();
        let clpc = noise(&format!("{seed}/clpc"), 29816);
        let product = spec.model.map(|model| format!("TYPE:{model}\r\nLPSN:TEST0001\r\nHWID:5301\r\n"));
        let mut dpp: Vec<(&str, &[u8])> =
            vec![("QCOM/WLAN.PROVISION", &wlan), ("QCOM/BT.PROVISION", &bt), ("QCOM/WLAN_CLPC.PROVISION", &clpc)];
        if let Some(product) = &product {
            dpp.push(("Nokia/product.dat", product.as_bytes()));
        }
        disk.put("DPP", fat_tree(disk.size("DPP"), &dpp));
        let dsdt = format!("DSDT{seed}");
        disk.put("PLAT", fat_tree(disk.size("PLAT"), &[("ACPI/dsdt.aml", dsdt.as_bytes())]));
        let mut efiesp: Vec<(&str, &[u8])> =
            vec![("EFI/Microsoft/Boot/BCD", spec.bcd), ("EFI/Boot/bootarm.efi", b"MZ bootarm"), ("Windows/System32/Boot/", b"")];
        if let Some(lk) = spec.lk {
            efiesp.push(("emmc_appsboot.mbn", lk));
        }
        disk.put("EFIESP", fat_tree(disk.size("EFIESP"), &efiesp));
        for name in MODEM_PARTS {
            disk.put(name, noise(&format!("{seed}/{name}"), disk.size(name) as usize));
        }
        disk
    }

    fn row(&self, name: &str) -> Row {
        rows(&self.table).into_iter().find(|r| r.name == name).unwrap_or_else(|| panic!("no partition {name} in the table"))
    }

    /// Bytes of a partition of the table the disk was made with.
    pub fn size(&self, name: &str) -> u64 {
        self.row(name).size * SECTOR
    }

    /// Byte offset of a partition of the table the disk was made with.
    pub fn offset(&self, name: &str) -> u64 {
        self.row(name).start * SECTOR
    }

    /// Sets what a partition holds, from its start.
    pub fn put(&mut self, name: &str, data: Vec<u8>) {
        assert!(data.len() as u64 <= self.size(name), "{name}: too much data");
        self.parts.retain(|(n, _)| n != name);
        self.parts.push((name.to_string(), data));
    }

    /// What was put in a partition.
    pub fn part(&self, name: &str) -> &[u8] {
        self.parts.iter().find(|(n, _)| n == name).map(|(_, data)| &data[..]).unwrap_or_else(|| panic!("nothing was put in {name}"))
    }

    /// The same phone after phase 2: the Android partition table, the old partitions as they were.
    pub fn with_android_table(&self) -> PhoneDisk {
        let plan = crate::layout::make_plan(&self.raw, None).unwrap_or_else(|e| panic!("{}", e.0));
        PhoneDisk { raw: plan.after, ..self.clone() }
    }

    /// Writes the disk as a new sparse image.
    pub fn write(&self, path: &Path) -> std::io::Result<()> {
        let mut f = std::fs::File::create(path)?;
        make_sparse(&f)?;
        f.set_len(self.raw.disk_sectors * SECTOR)?;
        f.write_all(&self.raw.primary())?;
        f.seek(SeekFrom::Start(self.raw.backup_lba_start() * SECTOR))?;
        f.write_all(&self.raw.backup())?;
        for (name, data) in &self.parts {
            let start = self.offset(name);
            // the holes stay holes: only what is not zero is written
            for (i, chunk) in data.chunks(64 * 1024).enumerate().filter(|(_, c)| c.iter().any(|b| *b != 0)) {
                f.seek(SeekFrom::Start(start + (i * 64 * 1024) as u64))?;
                f.write_all(chunk)?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::{self, ANDROID_LAYOUT, MIB, SECTORS_PER_MIB};

    fn disk(table: &str) -> (RawGpt, std::io::Cursor<Vec<u8>>) {
        // The first sectors are enough for the reader: the primary table is all it needs.
        let raw = raw_gpt(table, DISK_SECTORS, "unit");
        let image = std::io::Cursor::new(raw.primary());
        (raw, image)
    }

    #[test]
    fn the_tables_read_back_as_lumias() {
        for (name, table) in [("bandit", LUMIA1520), ("martini", LUMIA930)] {
            let (raw, mut image) = disk(table);
            let g = gpt::read_gpt(&mut image).unwrap();
            assert!(g.looks_like_lumia() && !g.has_android(), "{name}");
            assert_eq!(g.partitions.len(), 30);
            assert_eq!(g.last_lba, DISK_SECTORS - 34);
            let efiesp = g.by_name("EFIESP").unwrap();
            assert_eq!((efiesp.index, efiesp.first, efiesp.size()), (25, 184_320, 32 * MIB));
            assert_eq!(efiesp.attrs, gpt::ATTR_NO_DRIVE_LETTER);
            assert_eq!(g.by_name("MainOS").unwrap().attrs, 0);
            assert_eq!(g.by_name("IS_UNLOCKED").unwrap().index, 30);
            assert_eq!(g.disk_guid, gpt::guid_text(&raw.disk_guid));
            let again = RawGpt::read(&mut image, DISK_SECTORS).unwrap();
            assert!(again == raw, "{name}: the table read back differs");
            assert!(RawGpt::read(&mut image, DISK_SECTORS + 8).unwrap_err().0.starts_with("GPT header does not match a disk of"));
        }
    }

    #[test]
    fn the_plan_is_the_table_partition_sh_leaves() {
        for table in [LUMIA1520, LUMIA930] {
            let (raw, _) = disk(table);
            let mut n = 0;
            let mut guids = || {
                n += 1;
                format!("00000000-0000-4000-8000-{n:012X}")
            };
            let plan = layout::make_plan(&raw, Some(&mut guids)).unwrap();
            assert_eq!(layout::verify(&plan, None, None), Vec::<String>::new());
            let removed: Vec<(usize, &str)> = plan.removed.iter().map(|r| (r.slot, r.name.as_str())).collect();
            assert_eq!(removed, [(26, "MMOS"), (27, "MainOS"), (28, "Data")]);
            // parted takes the lowest free slots: the three freed ones, then 31 and up.
            let slots: Vec<usize> = plan.created.iter().map(|c| c.slot).collect();
            assert_eq!(slots, [26, 27, 28, 31, 32, 33, 34, 35, 36, 37, 38, 39, 40, 41, 42, 43, 44]);
            let aboot = &plan.created[0];
            assert_eq!((aboot.name, aboot.first, aboot.last), ("aboot", 122 * SECTORS_PER_MIB, 123 * SECTORS_PER_MIB - 1));
            let userdata = plan.created.last().unwrap();
            assert_eq!(userdata.name, "userdata");
            assert_eq!(userdata.last + 1, (DISK_SECTORS - 34 + 1) / SECTORS_PER_MIB * SECTORS_PER_MIB);
            let fixed: u64 = ANDROID_LAYOUT.iter().filter_map(|l| l.1).sum();
            assert_eq!(userdata.first, (122 + fixed) * SECTORS_PER_MIB);
            assert_eq!(plan.summary()[0], "- p26  MMOS             4 MiB");
            assert_eq!(plan.summary()[3], "+ p26  aboot            1 MiB  fat16 @ 122 MiB");

            // The new table is a sound GPT with the old entries byte for byte.
            let mut image = std::io::Cursor::new(plan.after.primary());
            let after = gpt::read_gpt(&mut image).unwrap();
            assert!(after.has_android() && !after.looks_like_lumia());
            assert_eq!(after.by_name("system").unwrap().size(), 3072 * MIB);
            assert_eq!(after.by_name("boot").unwrap().type_guid, layout::LINUX_FS_GUID);
            assert_eq!(after.by_name("boot").unwrap().part_guid, "00000000-0000-4000-8000-000000000002");
            for slot in (0..128).filter(|s| !(25..28).contains(s) && !(30..44).contains(s)) {
                assert_eq!(plan.after.entries[slot], raw.entries[slot], "slot {}", slot + 1);
            }
        }
    }

    #[test]
    fn a_plan_is_refused_when_the_disk_is_not_a_fresh_lumia() {
        let (raw, _) = disk(LUMIA1520);
        let plan = layout::make_plan(&raw, None).unwrap();
        assert_eq!(
            layout::make_plan(&plan.after, None).unwrap_err().0,
            "partition aboot already exists: the phone already has Android partitions"
        );

        let without = |name: &str| LUMIA1520.lines().filter(|l| l.split_whitespace().nth(3) != Some(name)).collect::<Vec<_>>().join("\n");
        let raw = raw_gpt(&without("SSD"), DISK_SECTORS, "unit");
        assert_eq!(layout::make_plan(&raw, None).unwrap_err().0, "partitions missing: SSD");
        let raw = raw_gpt(
            &[without("Data"), "5423104 8192 EBD0A0A2-B9E5-4433-87C0-68B6B72699C7 EXTRA 63".into()].join("\n"),
            DISK_SECTORS,
            "unit",
        );
        assert_eq!(layout::make_plan(&raw, None).unwrap_err().0, "the last partition on the disk is EXTRA, not EFIESP: unexpected layout");
        let small = raw_gpt(&without("Data"), 4_000_000, "unit");
        assert_eq!(layout::make_plan(&small, None).unwrap_err().0, "system does not fit on the disk");
    }

    #[test]
    fn verify_reports_a_table_that_is_not_the_plan() {
        let (raw, _) = disk(LUMIA1520);
        let plan = layout::make_plan(&raw, None).unwrap();
        // The untouched table instead of the new one.
        let errors = layout::verify(&plan, Some(&raw.primary()), Some(&raw.backup()));
        assert!(errors.contains(&"Data still present".to_string()), "{errors:?}");
        assert!(errors.iter().any(|e| e.starts_with("Android partitions missing")), "{errors:?}");
        // A primary table that does not match the backup.
        let errors = layout::verify(&plan, None, Some(&raw.backup()));
        assert!(errors.contains(&"primary and backup tables differ".to_string()), "{errors:?}");
        // A damaged header.
        let mut primary = plan.after.primary();
        primary[512 + 60] ^= 0xFF;
        assert_eq!(layout::verify(&plan, Some(&primary), None), ["new primary GPT unreadable: GPT header CRC mismatch"]);
        // One entry moved by a sector, with sound checksums.
        let mut moved = plan.after.clone();
        let dpp = &mut moved.entries[0];
        dpp[32..40].copy_from_slice(&4097u64.to_le_bytes());
        let errors = layout::verify(&plan, Some(&moved.primary()), Some(&moved.backup()));
        assert_eq!(errors, ["entry 1 changed", "DPP moved or disappeared"]);
    }

    #[test]
    fn a_sparse_disk_image_is_made() {
        let dir = std::env::temp_dir().join(format!("bandit-kit-{}-{}", std::process::id(), util::hex(&util::random_guid()[..4])));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("disk.img");
        make_disk(&path, LUMIA1520, DISK_SECTORS, "unit").unwrap();
        assert_eq!(std::fs::metadata(&path).unwrap().len(), DISK_SECTORS * SECTOR);
        let mut f = std::fs::File::open(&path).unwrap();
        let raw = RawGpt::read(&mut f, DISK_SECTORS).unwrap();
        let plan = layout::make_plan(&raw, None).unwrap();
        // What is on the disk now is still the Windows table: the backup header must be there and sound.
        let on_disk = gpt::read_at(&mut f, raw.backup_lba_start() * SECTOR, 33 * 512).unwrap();
        assert_eq!(on_disk, raw.backup());
        drop(f);
        write_at(&path, 0, &plan.after.primary()).unwrap();
        write_at(&path, plan.after.backup_lba_start() * SECTOR, &plan.after.backup()).unwrap();
        let mut f = std::fs::File::open(&path).unwrap();
        assert!(gpt::read_gpt(&mut f).unwrap().has_android());
        drop(f);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_made_up_phone_reads_like_a_real_one() {
        use crate::fat::FatImage;
        let lk = noise("lk", 300_000);
        let disk = PhoneDisk::windows(&PhoneSpec {
            table: LUMIA1520,
            seed: "unit",
            model: Some("RM-937"),
            lk: Some(&lk),
            bcd: b"not a real hive",
        });
        let dpp = FatImage::new(disk.part("DPP").to_vec()).unwrap();
        let wlan = dpp.read("QCOM/WLAN.PROVISION").unwrap();
        assert_eq!(util::hex(&wlan[3..9]).to_uppercase(), WLAN_MACS[0]);
        assert_eq!(dpp.read("qcom/wlan_clpc.provision").unwrap(), noise("unit/clpc", 29816));
        assert_eq!(crate::android::model_from_dpp(disk.part("DPP").to_vec()).as_deref(), Some("RM-937"));
        let names = |img: &FatImage, path: &str| img.list(path).unwrap().into_iter().map(|e| e.name).collect::<Vec<_>>();
        assert_eq!(names(&dpp, ""), ["QCOM", "Nokia"]);
        assert_eq!(names(&dpp, "QCOM"), ["WLAN.PROVISION", "BT.PROVISION", "WLAN_CLPC.PROVISION"]);
        let efiesp = FatImage::new(disk.part("EFIESP").to_vec()).unwrap();
        assert_eq!(efiesp.read("emmc_appsboot.mbn").unwrap(), lk);
        assert_eq!(efiesp.read("EFI/Microsoft/Boot/BCD").unwrap(), b"not a real hive");
        assert_eq!(names(&efiesp, "Windows/System32/Boot"), Vec::<String>::new());
        assert_eq!(names(&efiesp, "EFI"), ["Microsoft", "Boot"]);

        let dir = util::temp_dir("bandit-kit-").unwrap();
        let path = dir.join("disk.img");
        disk.with_android_table().write(&path).unwrap();
        let mut f = std::fs::File::open(&path).unwrap();
        let g = gpt::read_gpt(&mut f).unwrap();
        assert!(g.has_android() && !g.has("MainOS"));
        let part = g.by_name("MODEM_FS1").unwrap();
        assert_eq!(gpt::read_at(&mut f, part.offset(), part.size() as usize).unwrap(), disk.part("MODEM_FS1"));
        assert_eq!(gpt::read_at(&mut f, disk.offset("EFIESP"), 4096).unwrap(), disk.part("EFIESP")[..4096]);
        drop(f);
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(boot_image("twrp", 12288).len(), 12288);
        assert_ne!(noise("a", 64), noise("b", 64));
    }
}
