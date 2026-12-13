//! Small things several modules need: the local time, hashes, CRC-32, random bytes.

use std::io::Read;
use std::path::Path;

use sha2::{Digest, Sha256};

/// A moment in local time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Local {
    pub year: i32,
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub minute: u32,
    pub second: u32,
}

impl Local {
    #[cfg(unix)]
    pub fn now() -> Local {
        // SAFETY: time() accepts a null pointer and localtime_r() fills the struct it is given.
        unsafe {
            let t = libc::time(std::ptr::null_mut());
            Local::from_unix(t as i64)
        }
    }

    /// The local time of a moment counted in seconds since 1970 (UTC).
    #[cfg(unix)]
    pub fn from_unix(seconds: i64) -> Local {
        // SAFETY: localtime_r() fills the struct it is given and keeps no pointer to it.
        unsafe {
            let t = seconds as libc::time_t;
            let mut tm: libc::tm = std::mem::zeroed();
            libc::localtime_r(&t, &mut tm);
            Local {
                year: tm.tm_year + 1900,
                month: (tm.tm_mon + 1) as u32,
                day: tm.tm_mday as u32,
                hour: tm.tm_hour as u32,
                minute: tm.tm_min as u32,
                second: tm.tm_sec as u32,
            }
        }
    }

    #[cfg(windows)]
    pub fn now() -> Local {
        use windows_sys::Win32::System::SystemInformation::GetLocalTime;
        // SAFETY: GetLocalTime() fills the struct it is given.
        let st = unsafe {
            let mut st = std::mem::zeroed();
            GetLocalTime(&mut st);
            st
        };
        Local {
            year: st.wYear as i32,
            month: st.wMonth as u32,
            day: st.wDay as u32,
            hour: st.wHour as u32,
            minute: st.wMinute as u32,
            second: st.wSecond as u32,
        }
    }

    /// The local time of a moment counted in seconds since 1970 (UTC).
    #[cfg(windows)]
    pub fn from_unix(seconds: i64) -> Local {
        use windows_sys::Win32::Foundation::{FILETIME, SYSTEMTIME};
        use windows_sys::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};
        let ticks = (seconds + 11_644_473_600) as u64 * 10_000_000;
        let ft = FILETIME { dwLowDateTime: ticks as u32, dwHighDateTime: (ticks >> 32) as u32 };
        // SAFETY: both calls only read their inputs and fill the structs they are given.
        let st = unsafe {
            let mut utc: SYSTEMTIME = std::mem::zeroed();
            let mut local: SYSTEMTIME = std::mem::zeroed();
            FileTimeToSystemTime(&ft, &mut utc);
            SystemTimeToTzSpecificLocalTime(std::ptr::null(), &utc, &mut local);
            local
        };
        Local {
            year: st.wYear as i32,
            month: st.wMonth as u32,
            day: st.wDay as u32,
            hour: st.wHour as u32,
            minute: st.wMinute as u32,
            second: st.wSecond as u32,
        }
    }

    /// `20261213-101530`, for the names of folders and files.
    pub fn stamp(&self) -> String {
        format!("{:04}{:02}{:02}-{:02}{:02}{:02}", self.year, self.month, self.day, self.hour, self.minute, self.second)
    }

    /// `10:15:30`.
    pub fn clock(&self) -> String {
        format!("{:02}:{:02}:{:02}", self.hour, self.minute, self.second)
    }

    /// `2026-12-13T10:15:30`.
    pub fn iso(&self) -> String {
        format!("{:04}-{:02}-{:02}T{:02}:{:02}:{:02}", self.year, self.month, self.day, self.hour, self.minute, self.second)
    }

    /// `2026-12-13 10:15`.
    pub fn minute_text(&self) -> String {
        format!("{:04}-{:02}-{:02} {:02}:{:02}", self.year, self.month, self.day, self.hour, self.minute)
    }
}

/// `20261213-101530` for now.
pub fn stamp() -> String {
    Local::now().stamp()
}

/// Seconds since 1970, with fractions.
pub fn unix_time() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

pub fn human_size(n: u64) -> String {
    let mut value = n as f64;
    for unit in ["B", "KiB", "MiB", "GiB"] {
        if value < 1024.0 || unit == "GiB" {
            return if unit == "B" { format!("{value:.0} {unit}") } else { format!("{value:.1} {unit}") };
        }
        value /= 1024.0;
    }
    unreachable!()
}

pub fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(out, "{b:02x}");
    }
    out
}

/// Bytes from a string of hex digits; `None` when it is not one.
pub fn unhex(text: &str) -> Option<Vec<u8>> {
    let text = text.as_bytes();
    if !text.len().is_multiple_of(2) {
        return None;
    }
    let digit = |c: u8| (c as char).to_digit(16).map(|d| d as u8);
    text.chunks(2).map(|pair| Some(digit(pair[0])? << 4 | digit(pair[1])?)).collect()
}

pub fn sha256_hex(data: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(data);
    hex(&hasher.finalize())
}

pub fn sha256_file(path: &Path) -> std::io::Result<String> {
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 1 << 20];
    loop {
        let n = file.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        hasher.update(&buffer[..n]);
    }
    Ok(hex(&hasher.finalize()))
}

/// CRC-32 as zlib computes it (the GPT checksum).
pub fn crc32(data: &[u8]) -> u32 {
    static TABLE: std::sync::OnceLock<[u32; 256]> = std::sync::OnceLock::new();
    let table = TABLE.get_or_init(|| {
        let mut table = [0u32; 256];
        for (i, slot) in table.iter_mut().enumerate() {
            let mut c = i as u32;
            for _ in 0..8 {
                c = if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
            }
            *slot = c;
        }
        table
    });
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        crc = table[((crc ^ b as u32) & 0xFF) as usize] ^ (crc >> 8);
    }
    !crc
}

/// Random bytes from the operating system.
pub fn random_bytes(out: &mut [u8]) {
    #[cfg(unix)]
    {
        let filled = std::fs::File::open("/dev/urandom").and_then(|mut f| f.read_exact(out));
        assert!(filled.is_ok(), "/dev/urandom cannot be read");
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::Security::Cryptography::{BCryptGenRandom, BCRYPT_USE_SYSTEM_PREFERRED_RNG};
        // SAFETY: the buffer is valid for its length and the call keeps no pointer to it.
        let status = unsafe { BCryptGenRandom(std::ptr::null_mut(), out.as_mut_ptr(), out.len() as u32, BCRYPT_USE_SYSTEM_PREFERRED_RNG) };
        assert!(status >= 0, "the system random number generator failed");
    }
}

/// A random (version 4) GUID as 16 bytes in the order they are written on disk.
pub fn random_guid() -> [u8; 16] {
    let mut g = [0u8; 16];
    random_bytes(&mut g);
    // As uuid.uuid4().bytes_le: the version sits in the high nibble of time_hi (byte 7 on disk).
    g[7] = (g[7] & 0x0F) | 0x40;
    g[8] = (g[8] & 0x3F) | 0x80;
    g
}

/// The name of a file or folder, or an empty string.
pub fn base_name(path: &Path) -> String {
    path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

/// A path as text.
pub fn show(path: &Path) -> String {
    path.display().to_string()
}

/// The first `n` characters of a text.
pub fn head(text: &str, n: usize) -> &str {
    match text.char_indices().nth(n) {
        Some((i, _)) => &text[..i],
        None => text,
    }
}

/// A new, empty folder of this user in the temporary folder, named `<prefix><random>`.
pub fn temp_dir(prefix: &str) -> std::io::Result<std::path::PathBuf> {
    for _ in 0..16 {
        let path = std::env::temp_dir().join(format!("{prefix}{}", hex(&random_guid()[..6])));
        #[cfg_attr(not(unix), allow(unused_mut))]
        let mut builder = std::fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        match builder.create(&path) {
            Ok(()) => return Ok(path),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
    }
    Err(std::io::Error::other("no free name for a temporary folder"))
}

/// A new, empty file in the temporary folder, named `<prefix><random>`.
pub fn temp_file(prefix: &str) -> std::io::Result<std::path::PathBuf> {
    for _ in 0..16 {
        let path = std::env::temp_dir().join(format!("{prefix}{}", hex(&random_guid()[..6])));
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(_) => return Ok(path),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
    }
    Err(std::io::Error::other("no free name for a temporary file"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc32_matches_zlib() {
        assert_eq!(crc32(b""), 0);
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
    }

    #[test]
    fn sizes_read_as_the_python_installer_wrote_them() {
        assert_eq!(human_size(0), "0 B");
        assert_eq!(human_size(1023), "1023 B");
        assert_eq!(human_size(1024), "1.0 KiB");
        assert_eq!(human_size(3 * 1024 * 1024 + 512 * 1024), "3.5 MiB");
        assert_eq!(human_size(31 * 1024 * 1024 * 1024), "31.0 GiB");
        assert_eq!(human_size(5000 * 1024 * 1024 * 1024), "5000.0 GiB");
    }

    #[test]
    fn hex_round_trip() {
        assert_eq!(hex(&[0, 0xAB, 0xFF]), "00abff");
        assert_eq!(unhex("00abFF"), Some(vec![0, 0xAB, 0xFF]));
        assert_eq!(unhex("0"), None);
        assert_eq!(unhex("zz"), None);
        assert_eq!(sha256_hex(b"abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    }

    #[test]
    fn local_time_formats() {
        let t = Local { year: 2026, month: 12, day: 3, hour: 9, minute: 5, second: 7 };
        assert_eq!(t.stamp(), "20261203-090507");
        assert_eq!(t.clock(), "09:05:07");
        assert_eq!(t.iso(), "2026-12-03T09:05:07");
        let now = Local::now();
        assert!(now.year >= 2024 && (1..=12).contains(&now.month));
        assert_eq!(Local::from_unix(unix_time() as i64).year, now.year);
    }

    #[test]
    fn random_guids_are_version_4() {
        let a = random_guid();
        let b = random_guid();
        assert_ne!(a, b);
        assert_eq!(a[7] >> 4, 4);
        assert_eq!(a[8] >> 6, 2);
    }
}
