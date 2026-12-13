//! Minimal writer for Windows registry hives (regf).
//!
//! Writes the phone's BCD without any outside tool. It offers the few calls of hivex
//! that bcd.rs needs (node_get_child, node_children, node_name, node_add_child,
//! node_delete_child, node_set_value, commit) and changes the hive the way hivex
//! does: cells already in the file stay where they are, new cells go into a bin
//! appended at the end, removed cells are marked free, and the header gets equal
//! sequence numbers and a new checksum. The result is read back with regf.rs and
//! checked against the plan before it is copied to the phone.
//!
//! Format reference: the regf notes of the libyal project (Joachim Metz) and
//! hivex (Richard W.M. Jones, Red Hat), whose write logic this follows.

use std::path::Path;

use crate::regf::{decode_name, fail, r16, r32, short, HiveError};

/// Hive bins start after the 4 KiB base block.
pub const HBIN: usize = 0x1000;
pub const NONE: u32 = 0xFFFF_FFFF;
/// Key name stored as Latin-1.
const NK_COMP_NAME: u16 = 0x20;
/// Value name stored as Latin-1.
const VK_COMP_NAME: u16 = 0x0001;
/// Larger values would need "db" big data records.
pub const MAX_INLINE: usize = 16344;

/// The time now as Windows counts it: 100 ns steps since 1601.
pub fn filetime_now() -> u64 {
    ((crate::util::unix_time() + 11_644_473_600.0) * 10_000_000.0) as u64
}

fn lh_hash(name: &str) -> u32 {
    name.to_uppercase().chars().fold(0u32, |h, ch| h.wrapping_mul(37).wrapping_add(ch as u32))
}

/// The bytes of a name and whether they are Latin-1 (else UTF-16).
fn name_bytes(name: &str) -> (Vec<u8>, bool) {
    if name.chars().all(|c| (c as u32) < 256) {
        (name.chars().map(|c| c as u8).collect(), true)
    } else {
        (name.encode_utf16().flat_map(u16::to_le_bytes).collect(), false)
    }
}

fn utf16_len(name: &str) -> u32 {
    name.encode_utf16().count() as u32 * 2
}

/// A hive opened for writing. Node handles are cell offsets, as in hivex.
pub struct Hive {
    d: Vec<u8>,
    pub minor: u32,
    root: u32,
    /// (cell offset, size) of the free tail of our new bin.
    free: Option<(u32, usize)>,
    list_sig: [u8; 2],
    /// Stamps every change with this time instead of the clock (for reproducible output).
    pub fixed_time: Option<u64>,
}

impl Hive {
    pub fn open(path: &Path) -> Result<Hive, HiveError> {
        Hive::new(std::fs::read(path).map_err(|e| HiveError(format!("{}: {e}", path.display())))?)
    }

    pub fn new(mut d: Vec<u8>) -> Result<Hive, HiveError> {
        if d.len() < HBIN + 0x20 || &d[..4] != b"regf" {
            return fail("not a registry hive");
        }
        if r32(&d, 4)? != r32(&d, 8)? {
            return fail("the hive is dirty (sequence numbers differ): it needs its log files");
        }
        let size = r32(&d, 0x28)? as usize;
        if !size.is_multiple_of(0x1000) || HBIN + size > d.len() {
            return fail("bad hive bins size");
        }
        d.truncate(HBIN + size);
        let minor = r32(&d, 0x18)?;
        let root = r32(&d, 0x24)?;
        let mut hive = Hive { d, minor, root, free: None, list_sig: *b"lf", fixed_time: None };
        hive.list_sig = hive.pick_list_sig()?;
        Ok(hive)
    }

    /// The hive as it stands (the header is only brought up to date by [`Hive::commit`]).
    pub fn bytes(&self) -> &[u8] {
        &self.d
    }

    fn filetime(&self) -> u64 {
        self.fixed_time.unwrap_or_else(filetime_now)
    }

    // raw access ------------------------------------------------------------
    fn pos(&self, off: u32) -> Result<usize, HiveError> {
        if off == 0 || off == NONE || HBIN + off as usize + 4 > self.d.len() {
            return fail(format!("bad cell offset 0x{off:x}"));
        }
        Ok(HBIN + off as usize)
    }

    fn size(&self, off: u32) -> Result<usize, HiveError> {
        let size = r32(&self.d, self.pos(off)?)? as i32;
        if size >= 0 {
            return fail(format!("cell 0x{off:x} is free"));
        }
        Ok(size.unsigned_abs() as usize)
    }

    fn body(&self, off: u32) -> Result<&[u8], HiveError> {
        let p = self.pos(off)?;
        let end = (p + self.size(off)?).min(self.d.len());
        self.d.get(p + 4..end).ok_or_else(short)
    }

    fn get16(&self, off: u32, at: usize) -> Result<u32, HiveError> {
        r16(&self.d, self.pos(off)? + 4 + at)
    }

    fn get32(&self, off: u32, at: usize) -> Result<u32, HiveError> {
        r32(&self.d, self.pos(off)? + 4 + at)
    }

    fn put(&mut self, off: u32, at: usize, value: &[u8]) -> Result<(), HiveError> {
        let p = self.pos(off)? + 4 + at;
        self.d.get_mut(p..p + value.len()).ok_or_else(short)?.copy_from_slice(value);
        Ok(())
    }

    fn put32(&mut self, off: u32, at: usize, value: u32) -> Result<(), HiveError> {
        self.put(off, at, &value.to_le_bytes())
    }

    fn touch(&mut self, node: u32) -> Result<(), HiveError> {
        let now = self.filetime();
        self.put(node, 4, &now.to_le_bytes())
    }

    // cell allocation -------------------------------------------------------
    fn new_bin(&mut self, need: usize) {
        let size = (need + 0x20 + 0xFFF) & !0xFFF;
        let start = self.d.len();
        let mut hdr = [0u8; 0x20];
        hdr[0..4].copy_from_slice(b"hbin");
        hdr[4..8].copy_from_slice(&((start - HBIN) as u32).to_le_bytes());
        hdr[8..12].copy_from_slice(&(size as u32).to_le_bytes());
        hdr[0x14..0x1C].copy_from_slice(&self.filetime().to_le_bytes());
        self.d.extend_from_slice(&hdr);
        self.d.resize(start + size, 0);
        let off = start + 0x20 - HBIN;
        self.d[HBIN + off..HBIN + off + 4].copy_from_slice(&((size - 0x20) as i32).to_le_bytes());
        self.free = Some((off as u32, size - 0x20));
    }

    fn alloc(&mut self, body: &[u8]) -> u32 {
        let mut need = (body.len() + 4 + 7) & !7;
        if self.free.is_none_or(|(_, avail)| avail < need) {
            self.new_bin(need);
        }
        let (off, avail) = self.free.unwrap();
        if avail - need < 8 {
            need = avail;
        }
        let p = HBIN + off as usize;
        self.d[p..p + 4].copy_from_slice(&(-(need as i32)).to_le_bytes());
        self.d[p + 4..p + 4 + body.len()].copy_from_slice(body);
        self.d[p + 4 + body.len()..p + need].fill(0);
        if avail > need {
            self.d[p + need..p + need + 4].copy_from_slice(&((avail - need) as i32).to_le_bytes());
            self.free = Some((off + need as u32, avail - need));
        } else {
            self.free = None;
        }
        off
    }

    fn release(&mut self, off: u32) -> Result<(), HiveError> {
        if off == 0 || off == NONE {
            return Ok(());
        }
        let p = self.pos(off)?;
        let size = r32(&self.d, p)? as i32;
        if size < 0 {
            self.d[p..p + 4].copy_from_slice(&(-size).to_le_bytes());
        }
        Ok(())
    }

    // keys ------------------------------------------------------------------
    fn check_nk(&self, off: u32) -> Result<(), HiveError> {
        if self.body(off)?.get(..2) != Some(b"nk".as_slice()) {
            return fail(format!("expected nk at 0x{off:x}"));
        }
        Ok(())
    }

    pub fn root(&self) -> u32 {
        self.root
    }

    pub fn node_name(&self, node: u32) -> Result<String, HiveError> {
        self.check_nk(node)?;
        let b = self.body(node)?;
        let (flags, nlen) = (r16(b, 2)?, r16(b, 72)? as usize);
        Ok(decode_name(b.get(76..76 + nlen).ok_or_else(short)?, flags & NK_COMP_NAME as u32 != 0))
    }

    /// The keys a subkey list names and the cells the list itself is made of.
    fn list(&self, off: u32, depth: u32) -> Result<(Vec<u32>, Vec<u32>), HiveError> {
        if depth > 4 {
            return fail("subkey index too deep");
        }
        let b = self.body(off)?;
        let sig = b.get(..2).ok_or_else(short)?;
        let n = r16(b, 2)? as usize;
        match sig {
            b"lf" | b"lh" => Ok(((0..n).map(|i| r32(b, 4 + 8 * i)).collect::<Result<_, _>>()?, vec![off])),
            b"li" => Ok(((0..n).map(|i| r32(b, 4 + 4 * i)).collect::<Result<_, _>>()?, vec![off])),
            b"ri" => {
                let (mut items, mut cells) = (Vec::new(), vec![off]);
                for i in 0..n {
                    let (sub_items, sub_cells) = self.list(r32(b, 4 + 4 * i)?, depth + 1)?;
                    items.extend(sub_items);
                    cells.extend(sub_cells);
                }
                Ok((items, cells))
            }
            _ => fail(format!("unknown subkey list {:?}", String::from_utf8_lossy(sig))),
        }
    }

    pub fn node_children(&self, node: u32) -> Result<Vec<u32>, HiveError> {
        self.check_nk(node)?;
        let (n, lst) = (self.get32(node, 20)?, self.get32(node, 28)?);
        if n == 0 || lst == 0 || lst == NONE {
            return Ok(Vec::new());
        }
        Ok(self.list(lst, 0)?.0)
    }

    pub fn node_get_child(&self, node: u32, name: &str) -> Result<Option<u32>, HiveError> {
        let low = name.to_lowercase();
        for c in self.node_children(node)? {
            if self.node_name(c)?.to_lowercase() == low {
                return Ok(Some(c));
            }
        }
        Ok(None)
    }

    fn pick_list_sig(&self) -> Result<[u8; 2], HiveError> {
        let lst = self.get32(self.root, 28)?;
        if self.get32(self.root, 20)? != 0 && lst != 0 && lst != NONE {
            match self.body(lst)?.get(..2) {
                Some(b"lf") => return Ok(*b"lf"),
                Some(b"lh") => return Ok(*b"lh"),
                _ => {}
            }
        }
        Ok(if self.minor >= 5 { *b"lh" } else { *b"lf" })
    }

    fn release_list(&mut self, node: u32) -> Result<(), HiveError> {
        let old = self.get32(node, 28)?;
        if self.get32(node, 20)? != 0 && old != 0 && old != NONE {
            for cell in self.list(old, 0)?.1 {
                self.release(cell)?;
            }
        }
        Ok(())
    }

    /// New subkey list for node, sorted as Windows expects; frees the old one.
    fn write_list(&mut self, node: u32, children: &[u32]) -> Result<(), HiveError> {
        self.release_list(node)?;
        let mut named = Vec::new();
        for c in children {
            named.push((self.node_name(*c)?, *c));
        }
        named.sort_by_cached_key(|(name, _)| name.to_uppercase());
        if named.is_empty() {
            self.put32(node, 20, 0)?;
            return self.put32(node, 28, NONE);
        }
        let mut body = self.list_sig.to_vec();
        body.extend((named.len() as u16).to_le_bytes());
        for (name, c) in &named {
            body.extend(c.to_le_bytes());
            if &self.list_sig == b"lh" {
                body.extend(lh_hash(name).to_le_bytes());
            } else {
                let mut hint: Vec<u8> = name.chars().map(|ch| if (ch as u32) < 256 { ch as u8 } else { b'?' }).collect();
                hint.resize(hint.len().max(4), 0);
                body.extend(&hint[..4]);
            }
        }
        self.put32(node, 20, named.len() as u32)?;
        let list = self.alloc(&body);
        self.put32(node, 28, list)
    }

    pub fn node_add_child(&mut self, parent: u32, name: &str) -> Result<u32, HiveError> {
        self.check_nk(parent)?;
        if self.node_get_child(parent, name)?.is_some() {
            return fail(format!("key {name} already exists"));
        }
        let (raw, comp) = name_bytes(name);
        let sk = self.get32(parent, 44)?;
        let mut body = b"nk".to_vec();
        body.extend((if comp { NK_COMP_NAME } else { 0 }).to_le_bytes());
        body.extend(self.filetime().to_le_bytes());
        for word in [0, parent, 0, 0, NONE, NONE, 0, NONE, sk, NONE, 0, 0, 0, 0, 0] {
            body.extend(word.to_le_bytes());
        }
        body.extend((raw.len() as u16).to_le_bytes());
        body.extend(0u16.to_le_bytes());
        body.extend(&raw);
        let child = self.alloc(&body);
        if sk != 0 && sk != NONE {
            let refs = self.get32(sk, 12)?;
            self.put32(sk, 12, refs.wrapping_add(1))?;
        }
        let mut children = self.node_children(parent)?;
        children.push(child);
        self.write_list(parent, &children)?;
        let nlen = utf16_len(name);
        if self.get32(parent, 52)? < nlen {
            self.put32(parent, 52, nlen)?;
        }
        self.touch(parent)?;
        Ok(child)
    }

    fn free_values(&mut self, node: u32) -> Result<(), HiveError> {
        let (n, lst) = (self.get32(node, 36)? as usize, self.get32(node, 40)?);
        if n != 0 && lst != 0 && lst != NONE {
            for i in 0..n {
                let vk = self.get32(lst, 4 * i)?;
                self.free_vk(vk)?;
            }
            self.release(lst)?;
        }
        Ok(())
    }

    fn free_vk(&mut self, vk: u32) -> Result<(), HiveError> {
        let (size, doff) = (self.get32(vk, 4)?, self.get32(vk, 8)?);
        if size & 0x8000_0000 == 0 && size != 0 {
            if size as usize > MAX_INLINE && self.body(doff)?.get(..2) == Some(b"db".as_slice()) {
                let (nseg, segs) = (self.get16(doff, 2)? as usize, self.get32(doff, 4)?);
                for i in 0..nseg {
                    let seg = self.get32(segs, 4 * i)?;
                    self.release(seg)?;
                }
                self.release(segs)?;
            }
            self.release(doff)?;
        }
        self.release(vk)
    }

    fn unref_sk(&mut self, sk: u32) -> Result<(), HiveError> {
        if sk == 0 || sk == NONE {
            return Ok(());
        }
        let refs = self.get32(sk, 12)? as i64 - 1;
        self.put32(sk, 12, refs.max(0) as u32)?;
        if refs <= 0 {
            let (flink, blink) = (self.get32(sk, 4)?, self.get32(sk, 8)?);
            if flink != sk {
                self.put32(blink, 4, flink)?;
                self.put32(flink, 8, blink)?;
                self.release(sk)?;
            }
        }
        Ok(())
    }

    fn delete_tree(&mut self, node: u32, depth: u32) -> Result<(), HiveError> {
        if depth > 512 {
            return fail("keys nested too deep");
        }
        for c in self.node_children(node)? {
            self.delete_tree(c, depth + 1)?;
        }
        self.release_list(node)?;
        self.free_values(node)?;
        let sk = self.get32(node, 44)?;
        self.unref_sk(sk)?;
        if self.get16(node, 74)? != 0 {
            let class = self.get32(node, 48)?;
            self.release(class)?;
        }
        self.release(node)
    }

    /// Deletes node and everything under it (hivex semantics).
    pub fn node_delete_child(&mut self, node: u32) -> Result<(), HiveError> {
        self.check_nk(node)?;
        if node == self.root {
            return fail("cannot delete the root key");
        }
        let parent = self.get32(node, 16)?;
        let siblings: Vec<u32> = self.node_children(parent)?.into_iter().filter(|c| *c != node).collect();
        self.delete_tree(node, 0)?;
        self.write_list(parent, &siblings)?;
        self.touch(parent)
    }

    // values ----------------------------------------------------------------
    fn vk_name(&self, vk: u32) -> Result<String, HiveError> {
        let b = self.body(vk)?;
        if b.get(..2) != Some(b"vk".as_slice()) {
            return fail(format!("expected vk at 0x{vk:x}"));
        }
        let (nlen, flags) = (r16(b, 2)? as usize, r16(b, 16)?);
        Ok(decode_name(b.get(20..20 + nlen).ok_or_else(short)?, flags & VK_COMP_NAME as u32 != 0))
    }

    /// Sets a value of the key, replacing one of that name.
    pub fn node_set_value(&mut self, node: u32, name: &str, vtype: u32, data: &[u8]) -> Result<(), HiveError> {
        self.check_nk(node)?;
        if data.len() > MAX_INLINE {
            return fail("value too large for this writer");
        }
        let (raw, comp) = name_bytes(name);
        let (size, doff) = if data.len() <= 4 {
            let mut inline = [0u8; 4];
            inline[..data.len()].copy_from_slice(data);
            (data.len() as u32 | 0x8000_0000, u32::from_le_bytes(inline))
        } else {
            (data.len() as u32, self.alloc(data))
        };
        let mut body = b"vk".to_vec();
        body.extend((raw.len() as u16).to_le_bytes());
        body.extend(size.to_le_bytes());
        body.extend(doff.to_le_bytes());
        body.extend(vtype.to_le_bytes());
        body.extend((if comp { VK_COMP_NAME } else { 0 }).to_le_bytes());
        body.extend(0u16.to_le_bytes());
        body.extend(&raw);
        let vk = self.alloc(&body);

        let (n, lst) = (self.get32(node, 36)? as usize, self.get32(node, 40)?);
        let mut items = Vec::new();
        if n != 0 && lst != 0 && lst != NONE {
            for i in 0..n {
                items.push(self.get32(lst, 4 * i)?);
            }
        }
        let (mut out, mut replaced) = (Vec::new(), false);
        for v in &items {
            if !replaced && self.vk_name(*v)?.to_lowercase() == name.to_lowercase() {
                self.free_vk(*v)?;
                out.push(vk);
                replaced = true;
            } else {
                out.push(*v);
            }
        }
        if !replaced {
            out.push(vk);
        }
        if !items.is_empty() {
            self.release(lst)?;
        }
        self.put32(node, 36, out.len() as u32)?;
        let list = self.alloc(&out.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>());
        self.put32(node, 40, list)?;
        if self.get32(node, 60)? < utf16_len(name) {
            self.put32(node, 60, utf16_len(name))?;
        }
        if (self.get32(node, 64)? as usize) < data.len() {
            self.put32(node, 64, data.len() as u32)?;
        }
        self.touch(node)
    }

    // save ------------------------------------------------------------------
    /// Brings the header up to date and gives the bytes of the hive.
    pub fn finish(&mut self) -> &[u8] {
        let seq = u32::from_le_bytes(self.d[4..8].try_into().unwrap()).wrapping_add(1);
        let now = self.filetime();
        self.d[4..8].copy_from_slice(&seq.to_le_bytes());
        self.d[8..12].copy_from_slice(&seq.to_le_bytes());
        self.d[12..20].copy_from_slice(&now.to_le_bytes());
        let bins = (self.d.len() - HBIN) as u32;
        self.d[0x28..0x2C].copy_from_slice(&bins.to_le_bytes());
        let csum = match header_checksum(&self.d) {
            0 => 1,
            0xFFFF_FFFF => 0xFFFF_FFFE,
            other => other,
        };
        self.d[0x1FC..0x200].copy_from_slice(&csum.to_le_bytes());
        &self.d
    }

    pub fn commit(&mut self, path: &Path) -> Result<(), HiveError> {
        std::fs::write(path, self.finish()).map_err(|e| HiveError(format!("{}: {e}", path.display())))
    }
}

fn header_checksum(d: &[u8]) -> u32 {
    d[..0x1FC].chunks_exact(4).fold(0u32, |x, w| x ^ u32::from_le_bytes([w[0], w[1], w[2], w[3]]))
}

/// Structural check of a hive: header, bins, cell chain. Returns a list of problems.
pub fn check(path: &Path) -> Vec<String> {
    match std::fs::read(path) {
        Ok(d) => check_bytes(&d),
        Err(e) => vec![format!("{}: {e}", path.display())],
    }
}

pub fn check_bytes(d: &[u8]) -> Vec<String> {
    let mut errs = Vec::new();
    if d.get(..4) != Some(b"regf".as_slice()) {
        return vec!["no regf signature".into()];
    }
    if d.len() < HBIN {
        return vec!["the base block is cut short".into()];
    }
    let word = |at: usize| u32::from_le_bytes(d[at..at + 4].try_into().unwrap());
    if word(4) != word(8) {
        errs.push("sequence numbers differ".to_string());
    }
    let csum = header_checksum(d);
    let want = word(0x1FC);
    if !(csum == want || (want == 1 && csum == 0) || (want == 0xFFFF_FFFE && csum == 0xFFFF_FFFF)) {
        errs.push("bad header checksum".into());
    }
    let size = word(0x28) as usize;
    if HBIN + size != d.len() {
        errs.push(format!("bins size {size} does not match the file ({})", d.len() - HBIN));
    }
    let mut pos = HBIN;
    while pos < HBIN + size && errs.is_empty() {
        if d.get(pos..pos + 4) != Some(b"hbin".as_slice()) {
            errs.push(format!("no hbin at 0x{pos:x}"));
            break;
        }
        let (rel, bsize) = (word(pos + 4) as usize, word(pos + 8) as usize);
        if rel != pos - HBIN || bsize % 0x1000 != 0 || bsize == 0 || pos + bsize > d.len() {
            errs.push(format!("bad hbin header at 0x{pos:x}"));
            break;
        }
        let mut c = pos + 0x20;
        while c < pos + bsize {
            let cs = (word(c) as i32).unsigned_abs() as usize;
            if cs < 8 || !cs.is_multiple_of(8) || c + cs > pos + bsize {
                errs.push(format!("bad cell at 0x{:x} in hbin 0x{pos:x}", c - HBIN));
                break;
            }
            c += cs;
        }
        pos += bsize;
    }
    errs
}

/// A small empty hive (a root key and its security record), for tests of the writers.
#[doc(hidden)]
pub fn empty_hive(root_name: &str) -> Vec<u8> {
    let mut d = vec![0u8; HBIN + 0x1000];
    d[0..4].copy_from_slice(b"regf");
    d[4..8].copy_from_slice(&1u32.to_le_bytes());
    d[8..12].copy_from_slice(&1u32.to_le_bytes());
    d[0x14..0x18].copy_from_slice(&1u32.to_le_bytes()); // major
    d[0x18..0x1C].copy_from_slice(&3u32.to_le_bytes()); // minor
    d[0x20..0x24].copy_from_slice(&1u32.to_le_bytes()); // format: memory
    d[0x24..0x28].copy_from_slice(&0x20u32.to_le_bytes()); // root cell
    d[0x28..0x2C].copy_from_slice(&0x1000u32.to_le_bytes());
    d[0x2C..0x30].copy_from_slice(&1u32.to_le_bytes());
    let bin = HBIN;
    d[bin..bin + 4].copy_from_slice(b"hbin");
    d[bin + 8..bin + 12].copy_from_slice(&0x1000u32.to_le_bytes());
    // root key at 0x20
    let (raw, comp) = name_bytes(root_name);
    let nk_size = (4 + 76 + raw.len() + 7) & !7;
    let sk_off = 0x20 + nk_size;
    let mut nk = b"nk".to_vec();
    nk.extend((if comp { NK_COMP_NAME } else { 0 } | 0x04 | 0x08).to_le_bytes());
    nk.extend(0u64.to_le_bytes());
    for word in [0, NONE, 0, 0, NONE, NONE, 0, NONE, sk_off as u32, NONE, 0, 0, 0, 0, 0] {
        nk.extend(word.to_le_bytes());
    }
    nk.extend((raw.len() as u16).to_le_bytes());
    nk.extend(0u16.to_le_bytes());
    nk.extend(&raw);
    let p = HBIN + 0x20;
    d[p..p + 4].copy_from_slice(&(-(nk_size as i32)).to_le_bytes());
    d[p + 4..p + 4 + nk.len()].copy_from_slice(&nk);
    // security record: its own neighbour in both directions, one reference, a minimal descriptor
    let descriptor = [1u8, 0, 4, 0x80, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    let mut sk = b"sk".to_vec();
    sk.extend(0u16.to_le_bytes());
    sk.extend((sk_off as u32).to_le_bytes());
    sk.extend((sk_off as u32).to_le_bytes());
    sk.extend(1u32.to_le_bytes());
    sk.extend((descriptor.len() as u32).to_le_bytes());
    sk.extend(descriptor);
    let sk_size = (4 + sk.len() + 7) & !7;
    let p = HBIN + sk_off;
    d[p..p + 4].copy_from_slice(&(-(sk_size as i32)).to_le_bytes());
    d[p + 4..p + 4 + sk.len()].copy_from_slice(&sk);
    let rest = sk_off + sk_size;
    let p = HBIN + rest;
    d[p..p + 4].copy_from_slice(&((0x1000 - rest) as i32).to_le_bytes());
    let csum = header_checksum(&d);
    d[0x1FC..0x200].copy_from_slice(&csum.to_le_bytes());
    d
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::regf;

    #[test]
    fn the_hash_of_lh_lists() {
        assert_eq!(lh_hash(""), 0);
        assert_eq!(lh_hash("a"), 65);
        assert_eq!(lh_hash("Ab"), 65 * 37 + 66);
        assert_eq!(name_bytes("Objects"), (b"Objects".to_vec(), true));
        assert_eq!(name_bytes("\u{20ac}"), (vec![0xAC, 0x20], false));
    }

    #[test]
    fn keys_and_values_written_are_read_back() {
        let base = empty_hive("NewStoreRoot");
        assert_eq!(check_bytes(&base), Vec::<String>::new());
        let mut hive = Hive::new(base.clone()).unwrap();
        hive.fixed_time = Some(0x01DA_0000_0000_0000);
        let root = hive.root();
        assert_eq!(hive.node_name(root).unwrap(), "NewStoreRoot");
        let objects = hive.node_add_child(root, "Objects").unwrap();
        let desc = hive.node_add_child(root, "Description").unwrap();
        let mut made = Vec::new();
        for i in 0..40 {
            let k = hive.node_add_child(objects, &format!("{{0000{i:04x}-0000-0000-0000-000000000000}}")).unwrap();
            hive.node_set_value(k, "Element", 3, &vec![i as u8; 100 + i * 50]).unwrap();
            hive.node_set_value(k, "Type", 4, &(i as u32).to_le_bytes()).unwrap();
            made.push(k);
        }
        hive.node_set_value(desc, "KeyName", 1, b"B\0C\0D\0\0\0").unwrap();
        hive.node_set_value(desc, "keyname", 1, b"X\0\0\0").unwrap();
        assert_eq!(hive.node_add_child(root, "objects").unwrap_err().0, "key objects already exists");
        hive.node_delete_child(made[7]).unwrap();
        assert_eq!(hive.node_delete_child(root).unwrap_err().0, "cannot delete the root key");
        assert!(hive.node_set_value(desc, "Big", 3, &vec![0; MAX_INLINE + 1]).is_err());

        let bytes = hive.finish().to_vec();
        assert_eq!(check_bytes(&bytes), Vec::<String>::new());
        assert_eq!(&bytes[..HBIN + 0x20][0x30..0x1FC], &base[0x30..0x1FC], "the rest of the header is untouched");
        let read = regf::Hive::new(bytes.clone()).unwrap();
        let root = read.root();
        let names: Vec<String> = root.subkeys().unwrap().into_iter().map(|k| k.name).collect();
        assert_eq!(names, ["Description", "Objects"]);
        let objects = root.subkey("OBJECTS").unwrap().unwrap();
        let keys = objects.subkeys().unwrap();
        assert_eq!(keys.len(), 39);
        let mut sorted: Vec<String> = keys.iter().map(|k| k.name.to_uppercase()).collect();
        sorted.sort();
        assert_eq!(sorted, keys.iter().map(|k| k.name.to_uppercase()).collect::<Vec<_>>(), "lists are sorted by upper case name");
        assert!(objects.subkey("{00000007-0000-0000-0000-000000000000}").unwrap().is_none());
        let k = objects.subkey("{00000027-0000-0000-0000-000000000000}").unwrap().unwrap();
        assert_eq!(k.value("element").unwrap().unwrap(), (3, vec![39u8; 100 + 39 * 50]));
        assert_eq!(k.value("Type").unwrap().unwrap(), (4, 39u32.to_le_bytes().to_vec()));
        let desc = root.path(&["Description"]).unwrap().unwrap();
        assert_eq!(desc.values().unwrap().0.len(), 1, "a value of the same name is replaced whatever its case");
        assert_eq!(desc.value("KeyName").unwrap().unwrap(), (1, b"X\0\0\0".to_vec()));
        assert!(root.path(&["Objects", "missing", "deeper"]).unwrap().is_none());

        // The hive can be opened and changed again, and a dirty one is refused.
        let mut again = Hive::new(bytes.clone()).unwrap();
        let objects = again.node_get_child(again.root(), "Objects").unwrap().unwrap();
        again.node_add_child(objects, "{ffffffff-0000-0000-0000-000000000000}").unwrap();
        assert_eq!(check_bytes(again.finish()), Vec::<String>::new());
        let mut dirty = bytes;
        dirty[4] ^= 1;
        assert!(Hive::new(dirty).err().unwrap().0.starts_with("the hive is dirty"));
    }
}
