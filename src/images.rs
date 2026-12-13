//! Checks on the files the installer writes or boots.
//!
//! - lk1st ELF: the checks BootShim elf-loader-pre3 makes (src/EFIApp.c).
//! - Android boot image: header v0-v2, so the user sees what is booted.
//! - Qualcomm PIL firmware: .mbn split into .mdt + .bNN, same output as
//!   KorelisLabs' tools/pil-split.py.

use std::io::Read;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::util;

/// The SHA-256 of a file; `progress` hears how many bytes are done.
pub fn sha256_file(path: &Path, mut progress: Option<&mut dyn FnMut(u64)>) -> std::io::Result<String> {
    let mut hasher = Sha256::new();
    let mut done = 0u64;
    let mut file = std::fs::File::open(path)?;
    let mut buffer = vec![0u8; 4 << 20];
    loop {
        let n = file.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        hasher.update(&buffer[..n]);
        done += n as u64;
        if let Some(progress) = progress.as_mut() {
            progress(done);
        }
    }
    Ok(util::hex(&hasher.finalize()))
}

fn u16_at(d: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(d.get(at..at + 2)?.try_into().ok()?))
}

fn u32_at(d: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(d.get(at..at + 4)?.try_into().ok()?))
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ElfInfo {
    pub ok: bool,
    pub errors: Vec<String>,
    pub entry: Option<u32>,
    /// (paddr, filesz, memsz)
    pub load: Option<(u32, u32, u32)>,
}

impl ElfInfo {
    fn fail(&mut self, text: impl Into<String>) {
        self.ok = false;
        self.errors.push(text.into());
    }
}

pub fn check_bootshim_elf(path: &Path) -> std::io::Result<ElfInfo> {
    Ok(check_bootshim_elf_bytes(&std::fs::read(path)?))
}

pub fn check_bootshim_elf_bytes(data: &[u8]) -> ElfInfo {
    let mut info = ElfInfo { ok: true, ..Default::default() };
    if data.get(..4) != Some(b"\x7fELF".as_slice()) {
        info.fail("no ELF magic (flat MBN?)");
        return info;
    }
    if data.len() < 52 {
        info.fail("ELF header cut short");
        return info;
    }
    if data[4] != 1 {
        info.fail("not ELF32");
    }
    let e_type = u16_at(data, 16).unwrap();
    let e_machine = u16_at(data, 18).unwrap();
    let e_entry = u32_at(data, 24).unwrap();
    let e_phoff = u32_at(data, 28).unwrap() as usize;
    let e_phentsize = u16_at(data, 42).unwrap() as usize;
    let e_phnum = u16_at(data, 44).unwrap() as usize;
    info.entry = Some(e_entry);
    if e_machine != 40 {
        info.fail(format!("e_machine {e_machine} is not ARM"));
    }
    if e_type != 2 {
        info.fail(format!("e_type {e_type} is not ET_EXEC"));
    }
    if e_entry == 0 {
        info.fail("entry point 0");
    }
    if e_phnum < 1 {
        info.fail("no program header");
    }
    for i in 0..e_phnum {
        let at = e_phoff + i * e_phentsize;
        let Some(h) = data.get(at..at + 32) else {
            info.fail("program header outside the file");
            break;
        };
        let word = |n: usize| u32_at(h, n * 4).unwrap();
        let (p_type, p_off, p_vaddr, p_paddr, p_filesz, p_memsz) = (word(0), word(1), word(2), word(3), word(4), word(5));
        if p_type == 1 && p_paddr == p_vaddr && p_vaddr == e_entry {
            if p_off as u64 + p_filesz as u64 > data.len() as u64 {
                info.fail("segment runs past the end of the file");
            }
            info.load = Some((p_paddr, p_filesz, p_memsz));
            break;
        }
    }
    if info.load.is_none() {
        info.fail("no PT_LOAD with paddr == vaddr == entry");
    }
    info
}

fn ascii_until_nul(raw: &[u8]) -> String {
    raw.iter().take_while(|b| **b != 0).map(|b| if b.is_ascii() { *b as char } else { '\u{FFFD}' }).collect()
}

#[derive(Clone, Debug, PartialEq)]
pub struct BootImage {
    pub kernel_size: u32,
    pub kernel_addr: u32,
    pub ramdisk_size: u32,
    pub ramdisk_addr: u32,
    pub second_size: u32,
    pub second_addr: u32,
    pub tags_addr: u32,
    pub page_size: u32,
    pub header_version: u32,
    pub os_version: u32,
    pub name: String,
    pub cmdline: String,
    /// The size of the file.
    pub size: u64,
}

impl BootImage {
    pub fn open(path: &Path) -> Result<BootImage, String> {
        let mut head = Vec::new();
        let file = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let size = file.metadata().map_err(|e| e.to_string())?.len();
        file.take(1660).read_to_end(&mut head).map_err(|e| e.to_string())?;
        BootImage::parse(&head, size)
    }

    /// From the first 1660 bytes of the file and its size.
    pub fn parse(head: &[u8], size: u64) -> Result<BootImage, String> {
        if head.get(..8) != Some(b"ANDROID!".as_slice()) {
            return Err("not an Android boot image (no ANDROID! magic)".into());
        }
        let mut h = head.to_vec();
        h.resize(1660, 0);
        let word = |n: usize| u32_at(&h, 8 + n * 4).unwrap();
        let mut cmd = h[64..64 + 512].to_vec();
        cmd.extend_from_slice(&h[608..608 + 1024]);
        let image = BootImage {
            kernel_size: word(0),
            kernel_addr: word(1),
            ramdisk_size: word(2),
            ramdisk_addr: word(3),
            second_size: word(4),
            second_addr: word(5),
            tags_addr: word(6),
            page_size: word(7),
            header_version: word(8),
            os_version: word(9),
            name: ascii_until_nul(&h[48..64]),
            cmdline: ascii_until_nul(&cmd),
            size,
        };
        if ![2048, 4096, 8192, 16384].contains(&image.page_size) {
            return Err(format!("unusual page size {}", image.page_size));
        }
        if image.kernel_size == 0 {
            return Err("boot image with an empty kernel".into());
        }
        Ok(image)
    }

    pub fn lines(&self) -> Vec<String> {
        let version = if self.header_version <= 4 {
            format!("header v{}", self.header_version)
        } else {
            format!("qcom dt {} B", self.header_version)
        };
        vec![
            format!("kernel   {:>10} B  @0x{:08x}", self.kernel_size, self.kernel_addr),
            format!("ramdisk  {:>10} B  @0x{:08x}", self.ramdisk_size, self.ramdisk_addr),
            format!("tags     @0x{:08x}   page {}   {version}", self.tags_addr, self.page_size),
            format!("cmdline  {}", self.cmdline),
        ]
    }
}

/// The parts a PIL image splits into: `(file name, bytes)`, `.mdt` first when there is one.
pub fn pil_parts(d: &[u8], name: &str, base: &str) -> Result<Vec<(String, Vec<u8>)>, String> {
    if d.get(..4) != Some(b"\x7fELF".as_slice()) {
        return Err(format!("{name}: not an ELF"));
    }
    let short = || format!("{name}: ELF cut short");
    let e_phoff = u32_at(d, 0x1C).ok_or_else(short)? as usize;
    let e_phentsize = u16_at(d, 0x2A).ok_or_else(short)? as usize;
    let e_phnum = u16_at(d, 0x2C).ok_or_else(short)? as usize;
    if e_phnum == 0 {
        return Err("no program headers".into());
    }
    let segment = |at: usize| -> Result<Vec<u8>, String> {
        let off = u32_at(d, at + 4).ok_or_else(short)? as usize;
        let filesz = u32_at(d, at + 16).ok_or_else(short)? as usize;
        // As a Python slice: what lies past the end of the file is left out.
        let end = off.saturating_add(filesz).min(d.len());
        Ok(d.get(off..end).unwrap_or_default().to_vec())
    };
    if e_phnum == 1 {
        return Ok(vec![(format!("{base}.b00"), segment(e_phoff)?)]);
    }
    let mut parts = Vec::new();
    for i in 0..e_phnum {
        parts.push(segment(e_phoff + i * e_phentsize)?);
    }
    let mut mdt = parts[0].clone();
    mdt.extend_from_slice(&parts[1]);
    let mut out = vec![(format!("{base}.mdt"), mdt)];
    out.extend(parts.into_iter().enumerate().map(|(i, blob)| (format!("{base}.b{i:02}"), blob)));
    Ok(out)
}

/// Writes base.mdt (b00 + b01) and base.bNN; returns the list of files.
///
/// An image with a single segment and no hash segment (the modem's MBA,
/// qcdsp1v28974.mbn) gives only base.b00, that segment: the vendor's
/// extract-local.sh rebuilds base.mdt from the ELF headers, as the kernel
/// loads it.
pub fn pil_split(path: &Path, outdir: &Path, base: &str) -> Result<Vec<PathBuf>, String> {
    let data = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let parts = pil_parts(&data, &util::base_name(path), base)?;
    std::fs::create_dir_all(outdir).map_err(|e| format!("{}: {e}", outdir.display()))?;
    let mut files = Vec::new();
    for (name, blob) in parts {
        let file = outdir.join(name);
        std::fs::write(&file, blob).map_err(|e| format!("{}: {e}", file.display()))?;
        files.push(file);
    }
    Ok(files)
}

/// Windows firmware name -> Android PIL name on msm8974 (to be confirmed with the kernel).
pub const PIL_NAMES: [(&str, &str); 5] =
    [("qcadsp8974", "adsp"), ("qcwcnss8974", "wcnss"), ("qcvss8974", "venus"), ("qcdsp1v28974", "mba"), ("qcdsp28974", "modem")];

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A small ARM ELF32 with one PT_LOAD at its entry point.
    pub(crate) fn elf(entry: u32, segments: &[&[u8]]) -> Vec<u8> {
        let phoff = 52usize;
        let mut d = vec![0u8; phoff + 32 * segments.len()];
        d[..4].copy_from_slice(b"\x7fELF");
        d[4] = 1;
        d[16..18].copy_from_slice(&2u16.to_le_bytes());
        d[18..20].copy_from_slice(&40u16.to_le_bytes());
        d[24..28].copy_from_slice(&entry.to_le_bytes());
        d[28..32].copy_from_slice(&(phoff as u32).to_le_bytes());
        d[42..44].copy_from_slice(&32u16.to_le_bytes());
        d[44..46].copy_from_slice(&(segments.len() as u16).to_le_bytes());
        for (i, seg) in segments.iter().enumerate() {
            let off = d.len() as u32;
            let at = phoff + i * 32;
            let words = [1u32, off, entry, entry, seg.len() as u32, seg.len() as u32, 7, 4096];
            for (n, w) in words.iter().enumerate() {
                d[at + n * 4..at + n * 4 + 4].copy_from_slice(&w.to_le_bytes());
            }
            d.extend_from_slice(seg);
        }
        d
    }

    #[test]
    fn lk1st_elf_checks() {
        let good = check_bootshim_elf_bytes(&elf(0x0FF0_0000, &[b"code"]));
        assert!(good.ok, "{:?}", good.errors);
        assert_eq!(good.entry, Some(0x0FF0_0000));
        assert_eq!(good.load, Some((0x0FF0_0000, 4, 4)));

        let flat = check_bootshim_elf_bytes(b"\xd1\xdc\x4b\x84flat mbn");
        assert!(!flat.ok);
        assert_eq!(flat.errors, ["no ELF magic (flat MBN?)"]);

        let mut wrong = elf(0x0FF0_0000, &[b"code"]);
        wrong[18] = 3;
        wrong[16] = 3;
        let info = check_bootshim_elf_bytes(&wrong);
        assert_eq!(info.errors, ["e_machine 3 is not ARM", "e_type 3 is not ET_EXEC"]);

        let mut cut = elf(0x0FF0_0000, &[b"code"]);
        cut.truncate(cut.len() - 2);
        assert_eq!(check_bootshim_elf_bytes(&cut).errors, ["segment runs past the end of the file"]);

        let mut elsewhere = elf(0x0FF0_0000, &[b"code"]);
        elsewhere[24] = 4;
        assert_eq!(check_bootshim_elf_bytes(&elsewhere).errors, ["no PT_LOAD with paddr == vaddr == entry"]);
    }

    #[test]
    fn boot_image_header() {
        let mut h = vec![0u8; 1660];
        h[..8].copy_from_slice(b"ANDROID!");
        let words = [5000u32, 0x8000, 700, 0x0200_0000, 0, 0, 0x1E0_0000, 2048, 0, 0];
        for (n, w) in words.iter().enumerate() {
            h[8 + n * 4..12 + n * 4].copy_from_slice(&w.to_le_bytes());
        }
        h[48..52].copy_from_slice(b"test");
        h[64..76].copy_from_slice(b"console=tty0");
        let img = BootImage::parse(&h, 9000).unwrap();
        assert_eq!(img.name, "test");
        assert_eq!(img.cmdline, "console=tty0");
        assert_eq!(
            img.lines(),
            [
                "kernel         5000 B  @0x00008000",
                "ramdisk         700 B  @0x02000000",
                "tags     @0x01e00000   page 2048   header v0",
                "cmdline  console=tty0",
            ]
        );
        h[40..44].copy_from_slice(&123_456u32.to_le_bytes());
        assert!(BootImage::parse(&h, 9000).unwrap().lines()[2].ends_with("qcom dt 123456 B"));
        h[36..40].copy_from_slice(&1000u32.to_le_bytes());
        assert_eq!(BootImage::parse(&h, 9000).unwrap_err(), "unusual page size 1000");
        assert_eq!(BootImage::parse(b"not a boot image", 16).unwrap_err(), "not an Android boot image (no ANDROID! magic)");
    }

    #[test]
    fn pil_images_are_split_like_pil_split_py() {
        let three = elf(0x1000, &[b"hdr0", b"hash", b"payload"]);
        let parts = pil_parts(&three, "x.mbn", "adsp").unwrap();
        let names: Vec<&str> = parts.iter().map(|p| p.0.as_str()).collect();
        assert_eq!(names, ["adsp.mdt", "adsp.b00", "adsp.b01", "adsp.b02"]);
        assert_eq!(parts[0].1, b"hdr0hash");
        assert_eq!(parts[3].1, b"payload");

        let one = elf(0x1000, &[b"mba"]);
        let parts = pil_parts(&one, "mba.mbn", "mba").unwrap();
        assert_eq!(parts, vec![("mba.b00".to_string(), b"mba".to_vec())]);
        assert_eq!(pil_parts(b"MZ", "a.mbn", "a").unwrap_err(), "a.mbn: not an ELF");
    }
}
