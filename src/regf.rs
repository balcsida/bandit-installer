//! Minimal read-only parser for Windows registry hives (regf).
//!
//! Used to read the phone's BCD (a registry hive) on both Windows and Linux,
//! so the same checks run before and after every change, whatever tool wrote
//! the file (the built-in writer, or bcdedit on Windows).

use std::fmt;
use std::path::Path;

#[derive(Debug, Clone, PartialEq)]
pub struct HiveError(pub String);

impl fmt::Display for HiveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for HiveError {}

impl From<HiveError> for crate::core::Error {
    fn from(e: HiveError) -> Self {
        crate::core::Error::Other(e.0)
    }
}

pub(crate) fn fail<T>(text: impl Into<String>) -> Result<T, HiveError> {
    Err(HiveError(text.into()))
}

pub(crate) fn short() -> HiveError {
    HiveError("a cell is cut short".into())
}

pub(crate) fn r16(d: &[u8], at: usize) -> Result<u32, HiveError> {
    d.get(at..at + 2).map(|b| u16::from_le_bytes([b[0], b[1]]) as u32).ok_or_else(short)
}

pub(crate) fn r32(d: &[u8], at: usize) -> Result<u32, HiveError> {
    d.get(at..at + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]])).ok_or_else(short)
}

/// A key or value name: Latin-1 when `compressed`, UTF-16 otherwise.
pub(crate) fn decode_name(raw: &[u8], compressed: bool) -> String {
    if compressed {
        raw.iter().map(|b| *b as char).collect()
    } else {
        String::from_utf16_lossy(&raw.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect::<Vec<u16>>())
    }
}

/// The values of a key: lower case name, type and data, in the order of the hive.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Values(pub Vec<(String, u32, Vec<u8>)>);

impl Values {
    pub fn get(&self, name: &str) -> Option<(u32, &[u8])> {
        let low = name.to_lowercase();
        self.0.iter().rev().find(|v| v.0 == low).map(|v| (v.1, v.2.as_slice()))
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

#[derive(Clone)]
pub struct Key<'a> {
    hive: &'a Hive,
    pub off: u32,
    pub name: String,
}

impl fmt::Debug for Key<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Key({:?} at 0x{:x})", self.name, self.off)
    }
}

impl<'a> Key<'a> {
    pub fn subkeys(&self) -> Result<Vec<Key<'a>>, HiveError> {
        self.hive.subkeys(self.off)
    }

    pub fn subkey(&self, name: &str) -> Result<Option<Key<'a>>, HiveError> {
        let low = name.to_lowercase();
        Ok(self.subkeys()?.into_iter().find(|k| k.name.to_lowercase() == low))
    }

    /// The key some levels down, or `None` when a name on the way is missing.
    pub fn path(&self, names: &[&str]) -> Result<Option<Key<'a>>, HiveError> {
        let mut key = self.clone();
        for name in names {
            match key.subkey(name)? {
                Some(next) => key = next,
                None => return Ok(None),
            }
        }
        Ok(Some(key))
    }

    pub fn values(&self) -> Result<Values, HiveError> {
        self.hive.values(self.off)
    }

    /// Type and data of a value.
    pub fn value(&self, name: &str) -> Result<Option<(u32, Vec<u8>)>, HiveError> {
        Ok(self.values()?.get(name).map(|(t, d)| (t, d.to_vec())))
    }
}

pub struct Hive {
    data: Vec<u8>,
    pub minor: u32,
    root: u32,
    root_name: String,
}

impl Hive {
    pub fn new(data: Vec<u8>) -> Result<Hive, HiveError> {
        if data.len() < 0x1000 || &data[..4] != b"regf" {
            return fail("not a registry hive");
        }
        let minor = r32(&data, 0x18)?;
        let root = r32(&data, 0x24)?;
        let mut hive = Hive { data, minor, root, root_name: String::new() };
        hive.root_name = hive.nk_name(root)?;
        Ok(hive)
    }

    pub fn open(path: &Path) -> Result<Hive, HiveError> {
        Hive::new(std::fs::read(path).map_err(|e| HiveError(format!("{}: {e}", path.display())))?)
    }

    pub fn root(&self) -> Key<'_> {
        Key { hive: self, off: self.root, name: self.root_name.clone() }
    }

    // cells ---------------------------------------------------------------
    fn cell(&self, off: u32) -> Result<&[u8], HiveError> {
        let pos = 0x1000 + off as usize;
        if off == 0xFFFF_FFFF || off == 0 || pos + 4 > self.data.len() {
            return fail(format!("bad cell offset 0x{off:x}"));
        }
        let size = r32(&self.data, pos)? as i32;
        if size >= 0 {
            return fail(format!("cell 0x{off:x} is free"));
        }
        let size = size.unsigned_abs() as usize;
        if pos + size > self.data.len() || size < 4 {
            return fail(format!("cell 0x{off:x} runs past the end of the hive"));
        }
        Ok(&self.data[pos + 4..pos + size])
    }

    fn nk(&self, off: u32) -> Result<&[u8], HiveError> {
        let c = self.cell(off)?;
        if c.get(..2) != Some(b"nk".as_slice()) {
            return fail(format!("expected nk at 0x{off:x}"));
        }
        Ok(c)
    }

    fn nk_name(&self, off: u32) -> Result<String, HiveError> {
        let c = self.nk(off)?;
        let flags = r16(c, 2)?;
        let nlen = r16(c, 72)? as usize;
        let raw = c.get(76..76 + nlen).ok_or_else(short)?;
        Ok(decode_name(raw, flags & 0x20 != 0))
    }

    fn list_offsets(&self, off: u32, depth: u32) -> Result<Vec<u32>, HiveError> {
        if depth > 4 {
            return fail("subkey index too deep");
        }
        let c = self.cell(off)?;
        let sig = c.get(..2).ok_or_else(short)?;
        let n = r16(c, 2)? as usize;
        match sig {
            b"lf" | b"lh" => (0..n).map(|i| r32(c, 4 + 8 * i)).collect(),
            b"li" => (0..n).map(|i| r32(c, 4 + 4 * i)).collect(),
            b"ri" => {
                let mut out = Vec::new();
                for i in 0..n {
                    out.extend(self.list_offsets(r32(c, 4 + 4 * i)?, depth + 1)?);
                }
                Ok(out)
            }
            _ => fail(format!("unknown subkey list {:?}", String::from_utf8_lossy(sig))),
        }
    }

    fn subkeys(&self, off: u32) -> Result<Vec<Key<'_>>, HiveError> {
        let c = self.nk(off)?;
        let (n, lst) = (r32(c, 20)?, r32(c, 28)?);
        if n == 0 || lst == 0xFFFF_FFFF {
            return Ok(Vec::new());
        }
        self.list_offsets(lst, 0)?.into_iter().map(|o| Ok(Key { hive: self, off: o, name: self.nk_name(o)? })).collect()
    }

    fn value_data(&self, size: u32, doff: u32) -> Result<Vec<u8>, HiveError> {
        if size & 0x8000_0000 != 0 {
            let size = (size & 0x7FFF_FFFF) as usize;
            return Ok(doff.to_le_bytes()[..size.min(4)].to_vec());
        }
        if size == 0 {
            return Ok(Vec::new());
        }
        let size = size as usize;
        let c = self.cell(doff)?;
        if size > 16344 && self.minor >= 4 && c.get(..2) == Some(b"db".as_slice()) {
            let nseg = r16(c, 2)? as usize;
            let segc = self.cell(r32(c, 4)?)?;
            let mut out = Vec::new();
            for i in 0..nseg {
                let seg = self.cell(r32(segc, 4 * i)?)?;
                out.extend_from_slice(&seg[..seg.len().min(16344)]);
            }
            out.truncate(size);
            return Ok(out);
        }
        Ok(c[..size.min(c.len())].to_vec())
    }

    fn values(&self, off: u32) -> Result<Values, HiveError> {
        let c = self.nk(off)?;
        let (n, lst) = (r32(c, 36)? as usize, r32(c, 40)?);
        let mut out = Values::default();
        if n == 0 || lst == 0xFFFF_FFFF {
            return Ok(out);
        }
        let vl = self.cell(lst)?;
        for i in 0..n {
            let vo = r32(vl, 4 * i)?;
            let v = self.cell(vo)?;
            if v.get(..2) != Some(b"vk".as_slice()) {
                return fail(format!("expected vk at 0x{vo:x}"));
            }
            let nlen = r16(v, 2)? as usize;
            let (dsize, doff, vtype, flags) = (r32(v, 4)?, r32(v, 8)?, r32(v, 12)?, r16(v, 16)?);
            let raw = v.get(20..20 + nlen).ok_or_else(short)?;
            let name = decode_name(raw, flags & 1 != 0).to_lowercase();
            let data = self.value_data(dsize, doff)?;
            match out.0.iter_mut().find(|known| known.0 == name) {
                Some(known) => (known.1, known.2) = (vtype, data),
                None => out.0.push((name, vtype, data)),
            }
        }
        Ok(out)
    }
}
