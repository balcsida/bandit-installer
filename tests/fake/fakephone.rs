//! A fake Lumia 1520 for the flow tests: what adb and fastboot see.
//!
//! Nothing here talks to a real device. The tests copy this program as `adb` and as
//! `fastboot` (its own file name says which one it plays). State lives in $FAKE_STATE:
//!
//! ```text
//!   state         fastboot | booting | recovery | sideload | device | off
//!   disk.img      the eMMC (sparse image with a real GPT)
//!   kparts.json   the partition table as the kernel sees it (read at boot and on
//!                 blockdev --rereadpt, like Linux)
//!   recovery.log  TWRP's /tmp/recovery.log
//!   calls.log     every adb/fastboot call
//!   remote/       files pushed to /tmp; persist/ files written into the mounted persist
//!   wiped, installed, booted-image, rebooted, formatted, linked, grown   what happened
//!   gapps-on-system, system-free   Google apps on the system partition (1 or 0); KiB free on it
//! ```
//!
//! Switches (environment): FAKE_INSTALLED ("sdk=30 lineage=18.1 device=bandit", "none"),
//! FAKE_SIDELOAD_FAIL, FAKE_SIDELOAD_LOST (first `twrp sideload` lost), FAKE_REREAD_BUSY
//! (blockdev --rereadpt fails), FAKE_BOOT_BAD (boot partition not written), FAKE_MOUNTED,
//! FAKE_NO_HEAD (toybox without head), FAKE_ORS_DOWN (TWRP never takes commands),
//! FAKE_CRLF (exec-out turns LF into CR LF, as older adb builds do on Windows),
//! FAKE_HAND_SIDELOAD (ADB Sideload started on the phone's screen while the installer waits),
//! FAKE_GAPPS_FAIL (the Google apps package stops: no space), FAKE_GAPPS_LOST (the ROM does not carry
//! the Google apps over), FAKE_SYSTEM_FREE (KiB free on system), FAKE_NO_RESIZE (resize2fs gains nothing).
//! FAKE_INSTALLED may end with "gapps=yes": Google apps are on the system partition.
//!
//! TWRP behaviours copied from the real phone: the `twrp` client prints "Segmentation
//! fault" and exits 139 after the command; adb sideload stops at 47% with
//! "Total xfer: 1.00x"; toybox dd without conv=notrunc fails on a block device.

use std::collections::BTreeMap;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use bandit_installer::util::sha256_hex;
use regex_lite::Regex;

const BYNAME: &str = "/dev/block/platform/msm_sdcc.1/by-name";
const DISK: &str = "/dev/block/mmcblk0";
const SECTOR: u64 = 512;

type Out = (i32, Vec<u8>);
type Io<T> = std::io::Result<T>;

fn env(key: &str) -> Option<String> {
    std::env::var(key).ok().filter(|v| !v.is_empty())
}

fn serial() -> String {
    env("FAKE_SERIAL").unwrap_or_else(|| "bandit0001".into())
}

fn p(name: &str) -> PathBuf {
    PathBuf::from(env("FAKE_STATE").unwrap_or_default()).join(name)
}

fn rd(name: &str, default: &str) -> String {
    std::fs::read_to_string(p(name)).map(|t| t.trim().to_string()).unwrap_or_else(|_| default.to_string())
}

fn wr(name: &str, text: &str) {
    std::fs::write(p(name), text).unwrap_or_else(|e| panic!("{name}: {e}"));
}

fn append(name: &str, text: &str) {
    let mut f = std::fs::OpenOptions::new().append(true).create(true).open(p(name)).unwrap_or_else(|e| panic!("{name}: {e}"));
    f.write_all(text.as_bytes()).unwrap_or_else(|e| panic!("{name}: {e}"));
}

fn count(name: &str) -> u32 {
    let n = rd(&format!("n-{name}"), "0").parse::<u32>().unwrap_or(0) + 1;
    wr(&format!("n-{name}"), &n.to_string());
    n
}

fn out(data: &[u8]) {
    let mut stdout = std::io::stdout().lock();
    let _ = stdout.write_all(data);
    let _ = stdout.flush();
}

fn err(text: &str) {
    eprint!("{text}");
}

fn other(text: impl Into<String>) -> std::io::Error {
    std::io::Error::other(text.into())
}

// ---------------------------------------------------------------------------
// disk and kernel partition table
// ---------------------------------------------------------------------------

fn disk_size() -> u64 {
    std::fs::metadata(p("disk.img")).map(|m| m.len()).unwrap_or(0)
}

fn le32(d: &[u8], at: usize) -> u64 {
    u32::from_le_bytes([d[at], d[at + 1], d[at + 2], d[at + 3]]) as u64
}

fn le64(d: &[u8], at: usize) -> u64 {
    le32(d, at) | le32(d, at + 4) << 32
}

/// (number, name, first sector, last sector)
type Part = (u64, String, u64, u64);

fn read_gpt_parts() -> Io<Vec<Part>> {
    let mut f = std::fs::File::open(p("disk.img"))?;
    let mut h = vec![0u8; SECTOR as usize];
    f.seek(SeekFrom::Start(SECTOR))?;
    f.read_exact(&mut h)?;
    if &h[..8] != b"EFI PART" {
        return Ok(Vec::new());
    }
    let (lba, n, esize) = (le64(&h, 72), le32(&h, 80) as usize, le32(&h, 84) as usize);
    let mut t = vec![0u8; n * esize];
    f.seek(SeekFrom::Start(lba * SECTOR))?;
    f.read_exact(&mut t)?;
    let mut parts = Vec::new();
    for (i, e) in t.chunks(esize).enumerate() {
        if e[..16].iter().all(|b| *b == 0) {
            continue;
        }
        let units: Vec<u16> = e[56..128].chunks(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|u| *u != 0).collect();
        parts.push((i as u64 + 1, String::from_utf16_lossy(&units), le64(e, 32), le64(e, 40)));
    }
    Ok(parts)
}

fn kernel_reread() {
    let parts = read_gpt_parts().unwrap_or_else(|e| panic!("disk.img: {e}"));
    wr("kparts.json", &serde_json::to_string(&parts).unwrap());
}

fn kparts() -> Vec<Part> {
    std::fs::read_to_string(p("kparts.json")).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

/// (offset, size) of a block device path, or None.
fn device(path: &str) -> Option<(u64, u64)> {
    if path == DISK {
        return Some((0, disk_size()));
    }
    let number = path
        .strip_prefix(DISK)
        .and_then(|rest| rest.strip_prefix('p'))
        .filter(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
        .and_then(|n| n.parse::<u64>().ok());
    kparts()
        .into_iter()
        .find(|(num, name, _, _)| number == Some(*num) || path == format!("{BYNAME}/{name}"))
        .map(|(_, _, first, last)| (first * SECTOR, (last - first + 1) * SECTOR))
}

fn dev_read(path: &str, off: u64, n: Option<u64>) -> Io<Vec<u8>> {
    let (base, size) = device(path).ok_or_else(|| other(format!("{path}: No such file or directory")))?;
    let left = size.saturating_sub(off);
    let n = n.map_or(left, |n| n.min(left));
    let mut f = std::fs::File::open(p("disk.img"))?;
    f.seek(SeekFrom::Start(base + off))?;
    let mut data = vec![0u8; n as usize];
    f.read_exact(&mut data)?;
    Ok(data)
}

fn dev_write(path: &str, off: u64, data: &[u8]) -> Io<()> {
    let (base, size) = device(path).ok_or_else(|| other(format!("{path}: No such file or directory")))?;
    if off + data.len() as u64 > size {
        return Err(other("No space left on device"));
    }
    let mut f = std::fs::OpenOptions::new().write(true).open(p("disk.img"))?;
    f.seek(SeekFrom::Start(base + off))?;
    f.write_all(data)
}

/// Local file for a phone path under /tmp.
fn remote(path: &str) -> PathBuf {
    match path.strip_prefix("/tmp/persist/") {
        Some(rest) => p("persist").join(rest),
        None => p("remote").join(path.trim_start_matches('/').replace('/', "_")),
    }
}

fn file_read(path: &str) -> Io<Vec<u8>> {
    if path == "/tmp/recovery.log" {
        return Ok(std::fs::read(p("recovery.log")).unwrap_or_default());
    }
    if device(path).is_some() {
        return dev_read(path, 0, None);
    }
    std::fs::read(remote(path))
}

fn file_write(path: &str, data: &[u8]) -> Io<()> {
    std::fs::create_dir_all(p("remote"))?;
    std::fs::write(remote(path), data)
}

fn log_line(text: &str) {
    append("recovery.log", &format!("{text}\n"));
}

// ---------------------------------------------------------------------------
// shell
// ---------------------------------------------------------------------------

/// Bytes for stdout (a read to stdout) or nothing; an error like dd's own.
fn dd(args: &[String]) -> Io<Vec<u8>> {
    let opts: BTreeMap<&str, &str> = args.iter().filter_map(|a| a.split_once('=')).collect();
    let number = |key: &str| opts.get(key).map(|v| v.parse::<u64>().map_err(|_| other(format!("dd: bad {key}")))).transpose();
    let bs = number("bs")?.unwrap_or(512);
    let (skip, seek) = (number("skip")?.unwrap_or(0), number("seek")?.unwrap_or(0));
    let cnt = number("count")?;
    let src = *opts.get("if").ok_or_else(|| other("dd: no if="))?;
    let data = if src == "/dev/zero" {
        vec![0u8; (bs * cnt.ok_or_else(|| other("dd: no count="))?) as usize]
    } else if device(src).is_some() {
        dev_read(src, skip * bs, cnt.map(|c| c * bs))?
    } else {
        let whole = file_read(src)?;
        let start = ((skip * bs) as usize).min(whole.len());
        let end = cnt.map_or(whole.len(), |c| (((skip + c) * bs) as usize).min(whole.len()));
        whole[start..end.max(start)].to_vec()
    };
    let Some(dst) = opts.get("of").copied().filter(|d| !d.is_empty()) else { return Ok(data) };
    if dst == "/dev/null" {
        return Ok(Vec::new());
    }
    if device(dst).is_some() {
        if !opts.get("conv").is_some_and(|c| c.contains("notrunc")) {
            return Err(other(format!("dd: {dst}: ftruncate: Invalid argument")));
        }
        dev_write(dst, seek * bs, &data)?;
        return Ok(Vec::new());
    }
    file_write(dst, &data)?;
    Ok(Vec::new())
}

fn ext4_marked(path: &str) -> bool {
    dev_read(path, 0x438, Some(2)).is_ok_and(|d| d == [0x53, 0xEF])
}

/// The words of a simple command: quotes group, a backslash takes the next character as it is.
fn words(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut word: Option<String> = None;
    let mut quote: Option<char> = None;
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), c) => word.get_or_insert_with(String::new).push(c),
            (None, '\'' | '"') => {
                quote = Some(c);
                word.get_or_insert_with(String::new);
            }
            (None, '\\') => word.get_or_insert_with(String::new).extend(chars.next()),
            (None, c) if c.is_whitespace() => out.extend(word.take()),
            (None, c) => word.get_or_insert_with(String::new).push(c),
        }
    }
    out.extend(word);
    out
}

static REDIRECT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s*2>(/dev/null|&1)").unwrap());
static PART_SIZE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^/sys/block/mmcblk0/mmcblk0p(\d+)/size$").unwrap());

fn text(rc: i32, text: impl Into<String>) -> Out {
    (rc, text.into().into_bytes())
}

/// One simple command (no ; or &&).
fn run_segment(seg: &str) -> Out {
    let seg = REDIRECT.replace_all(seg.trim(), "").into_owned();
    if seg.is_empty() {
        return (0, Vec::new());
    }
    if let Some((left, right)) = seg.split_once('|') {
        let (rc, mut data) = run_segment(left.trim());
        if rc != 0 {
            // the error went to stderr: the next command reads nothing
            err(&String::from_utf8_lossy(&data));
            data.clear();
        }
        let right = right.trim();
        if right == "sha256sum" {
            // a pipeline's status is the last command's
            return text(0, format!("{}  -\n", sha256_hex(&data)));
        }
        if right.starts_with("tail") {
            let lines: Vec<&[u8]> = data.split(|b| *b == b'\n').filter(|l| !l.is_empty()).collect();
            let mut last = lines[lines.len().saturating_sub(2)..].join(&b'\n');
            last.push(b'\n');
            return (0, last);
        }
        return text(1, format!("fake shell: pipe {right}\n"));
    }
    let mut a = words(&seg);
    if a.len() > 1 && a[0] == "toybox" && a[1] == "dd" {
        a.remove(0); // phase 2 runs toybox's dd when the recovery has it
    }
    let arg = |i: usize| a.get(i).map(String::as_str).unwrap_or("");
    let last = a.last().map(String::as_str).unwrap_or("");
    match arg(0) {
        "sync" | "true" | "sleep" | "mkdir" | "pkill" => (0, Vec::new()),
        "echo" => text(0, format!("{}\n", a[1..].join(" "))),
        "id" if a[1..] == ["-u"] => text(0, "0\n"),
        "rm" => {
            for x in a[1..].iter().filter(|x| !x.starts_with('-')) {
                let _ = std::fs::remove_file(remote(x));
            }
            (0, Vec::new())
        }
        "dd" => match dd(&a[1..]) {
            Ok(data) => (0, data),
            Err(e) => text(1, format!("{e}\n")),
        },
        "head" if env("FAKE_NO_HEAD").is_some() => text(127, "head: not found\n"),
        "head" if arg(1) == "-c" => {
            let n: u64 = arg(2).parse().unwrap_or(0);
            let data = if device(arg(3)).is_some() {
                dev_read(arg(3), 0, Some(n))
            } else {
                file_read(arg(3)).map(|d| d[..d.len().min(n as usize)].to_vec())
            };
            data.map_or_else(|e| text(1, format!("head: {e}\n")), |d| (0, d))
        }
        "cat" => {
            let path = arg(1);
            if path == "/sys/block/mmcblk0/size" {
                return text(0, format!("{}\n", disk_size() / SECTOR));
            }
            if let Some(m) = PART_SIZE.captures(path) {
                return match device(&format!("{DISK}p{}", &m[1])) {
                    Some((_, size)) => text(0, format!("{}\n", size / SECTOR)),
                    None => text(1, "No such file\n"),
                };
            }
            match path {
                "/proc/filesystems" => text(0, "nodev\tsysfs\n\text4\n\tvfat\n"),
                "/sys/class/power_supply/battery/capacity" => text(0, "80\n"),
                _ => file_read(path).map_or_else(|_| text(1, format!("cat: {path}: No such file\n")), |d| (0, d)),
            }
        }
        "sha256sum" => {
            let mut lines = String::new();
            for x in &a[1..] {
                match file_read(x) {
                    Ok(data) => lines.push_str(&format!("{}  {x}\n", sha256_hex(&data))),
                    Err(e) => return text(1, format!("sha256sum: {x}: {e}\n")),
                }
            }
            text(0, lines)
        }
        "ls" if last == BYNAME => {
            let mut names: Vec<String> = kparts().into_iter().map(|part| part.1).collect();
            names.sort();
            text(0, format!("{}\n", names.join("\n")))
        }
        "ls" | "grep" => (1, Vec::new()),
        "mke2fs" | "make_ext4fs" => match dev_write(last, 0x438, &[0x53, 0xEF]) {
            Ok(()) => {
                append("formatted", &format!("{last}\n"));
                text(0, "Creating journal (8192 blocks): done\nWriting superblocks and filesystem accounting information: done\n")
            }
            Err(e) => text(1, format!("mke2fs: {e}\n")),
        },
        "mount" => {
            let dev = if a.len() >= 2 { a[a.len() - 2].as_str() } else { "" };
            match last {
                "/tmp/persist" if !ext4_marked(dev) => text(1, "mount: Invalid argument\n"),
                "/tmp/persist" => {
                    std::fs::create_dir_all(p("persist")).unwrap_or_else(|e| panic!("persist: {e}"));
                    wr("persist-mounted", "1");
                    (0, Vec::new())
                }
                "/tmp/bandit-system" if env("FAKE_INSTALLED").as_deref() == Some("none") => text(1, "mount: Invalid argument\n"),
                "/tmp/bandit-system" => (0, Vec::new()),
                _ => text(1, "mount: unsupported\n"),
            }
        }
        "umount" => {
            if last == "/tmp/persist" {
                let _ = std::fs::remove_file(p("persist-mounted"));
            }
            (0, Vec::new())
        }
        "blockdev" if arg(1) == "--rereadpt" => {
            if env("FAKE_REREAD_BUSY").is_some() {
                return text(1, "blockdev: ioctl BLKRRPART: Device or resource busy\n");
            }
            kernel_reread();
            (0, Vec::new())
        }
        _ => text(127, format!("fake shell: unsupported: {seg}\n")),
    }
}

/// How the installer reads binary data on Windows: into a file on the phone, for adb pull.
const TO_FILE: &str = "d=/tmp; [ -d $d ] || d=/data/local/tmp; ";

/// A tiny shell: ; and && between simple commands, plus the installer's compound checks.
fn run_shell(cmd: &str) -> Out {
    if let Some((inner, rest)) = cmd.strip_prefix(TO_FILE).and_then(|c| c.split_once(" > $d/")) {
        let name = rest.split(';').next().unwrap_or("").trim();
        let (rc, data) = run_shell(inner);
        file_write(&format!("/tmp/{name}"), &data).unwrap_or_else(|e| panic!("{name}: {e}"));
        return text(0, format!("lumia-read-rc={rc} lumia-read-path=/tmp/{name}\n"));
    }
    if cmd.starts_with("for d in /sys/block/mmcblk0/mmcblk0p*") {
        return text(0, kparts().iter().map(|(n, name, _, _)| format!("{n} PARTNAME={name}\n")).collect::<String>());
    }
    if cmd.contains("getprop sys.usb.config") {
        // android::settle_usb: uptime, USB config and state
        if env("FAKE_HAND_SIDELOAD").is_some() && count("hand-sideload") == 1 {
            // somebody starts ADB Sideload on the phone's screen: no shell until it is cancelled,
            // which happens after a few looks at `adb devices`
            wr("state", "sideload");
            wr("hand", "3");
            return (1, b"error: closed\n".to_vec());
        }
        // as TWRP 3.7.0_9-2 answers on an RM-1045: it never sets sys.usb.state
        return text(0, "up=30.00 config=mtp,adb state= kernel=CONFIGURED\n");
    }
    if cmd.contains("bandit-tools-checked") {
        return text(0, "bandit-tools-checked\n");
    }
    if cmd.contains("bandit-mounts-checked") {
        let mounted = if env("FAKE_MOUNTED").is_some() { "/dev/block/mmcblk0p27 /efiesp vfat rw 0 0\n" } else { "" };
        return text(0, format!("{mounted}bandit-mounts-checked\n"));
    }
    if cmd.contains("bandit-props-done") {
        let inst = env("FAKE_INSTALLED").unwrap_or_else(|| "sdk=30 lineage=18.1 device=bandit".into());
        if inst == "none" {
            return text(0, "bandit-props-done\n");
        }
        let kv: BTreeMap<&str, &str> = inst.split_whitespace().filter_map(|x| x.split_once('=')).collect();
        let get = |key: &str| kv.get(key).copied().unwrap_or("");
        let gapps = rd("gapps-on-system", if get("gapps") == "yes" { "1" } else { "0" }) == "1";
        return text(
            0,
            format!(
                "ro.build.version.sdk={}\nro.lineage.build.version={}\nro.lineage.device={}\n{}bandit-props-done\n",
                get("sdk"),
                get("lineage"),
                get("device"),
                if gapps { "bandit-gapps-found\n" } else { "" }
            ),
        );
    }
    if cmd.contains("bandit-space-done") {
        // busybox df: a long device name takes a line of its own
        let free: u64 = rd("system-free", &env("FAKE_SYSTEM_FREE").unwrap_or_else(|| "1500000".into())).parse().unwrap_or(0);
        let total = 3023760u64.max(free);
        let (used, pct) = (total - free, (total - free) * 100 / total);
        return text(
            0,
            format!(
                "Filesystem           1K-blocks      Used Available Use% Mounted on\n{BYNAME}/system\n\
                 {total:>30} {used:>9} {free:>9} {pct:>3}% /tmp/bandit-system\nbandit-space-done\n"
            ),
        );
    }
    if cmd.contains("bandit-grow-done") {
        append("grown", "1\n");
        if env("FAKE_NO_RESIZE").is_none() {
            wr("system-free", "2000000");
        }
        return text(0, "The filesystem on the device is now 786432 (4k) blocks long.\nbandit-grow-done\n");
    }
    if cmd.contains("bandit-link-done") {
        append("linked", "1\n");
        return text(0, "/dev/block/bootdevice/by-name/system\nbandit-link-done\n");
    }
    if cmd.contains("bandit-data-checked") {
        return text(0, "bandit-data-checked\n");
    }
    if cmd.contains("bandit-reread-done") {
        let (_rc, mut o) = run_segment(cmd.split(';').next().unwrap_or(""));
        o.extend(b"bandit-reread-done\n");
        return (0, o);
    }
    if let Some(command) = cmd.strip_prefix("twrp ") {
        return twrp(command.trim());
    }
    let (mut output, mut rc) = (Vec::new(), 0);
    for part in cmd.split(';') {
        for seg in part.split("&&") {
            let (code, o) = run_segment(seg);
            rc = code;
            output.extend(o);
            if rc != 0 {
                break;
            }
        }
    }
    (rc, output)
}

fn twrp(command: &str) -> Out {
    if command.starts_with("print") {
        if env("FAKE_ORS_DOWN").is_some() || count("ors") == 1 {
            return text(0, "TWRP does not appear to be running. Waiting for TWRP to start . . .\n");
        }
        return text(139, "Segmentation fault\n");
    }
    if command == "sideload" {
        if !(env("FAKE_SIDELOAD_LOST").is_some() && count("twrp-sideload") == 1) {
            wr("state", "sideload");
            log_line("Starting ADB sideload feature...");
        }
        // the installer kills this process once it sees the sideload state
        std::thread::sleep(std::time::Duration::from_secs(60));
        return (0, Vec::new());
    }
    let said = match command {
        "format data" => "Formatting Data using mke2fs...",
        "wipe cache" => "Formatting Cache using mke2fs...",
        "wipe dalvik" => "-- Dalvik Cache Directories Wipe Complete!",
        _ => return text(1, format!("fake twrp: {command}\n")),
    };
    append("wiped", &format!("{command}\n"));
    log_line(said);
    log_line("Done.");
    text(139, "Segmentation fault\n")
}

// ---------------------------------------------------------------------------
// adb and fastboot
// ---------------------------------------------------------------------------

/// What `adb sideload` writes to the boot partition: boot.img of the zip.
fn boot_of(zip_path: &str) -> Io<Vec<u8>> {
    let mut z = zip::ZipArchive::new(std::fs::File::open(zip_path)?).map_err(|e| other(e.to_string()))?;
    let mut data = Vec::new();
    z.by_name("boot.img").map_err(|e| other(e.to_string()))?.read_to_end(&mut data)?;
    Ok(data)
}

fn adb(all: &[String]) -> i32 {
    append("calls.log", &format!("adb {}\n", all.join(" ")));
    let mut args = all;
    if args.first().is_some_and(|a| a == "-s") {
        if args.get(1) != Some(&serial()) {
            err(&format!("adb: device '{}' not found\n", args.get(1).map(String::as_str).unwrap_or("")));
            return 1;
        }
        args = &args[2..];
    }
    let mut state = rd("state", "");
    let Some(c) = args.first().map(String::as_str) else { return 1 };
    match c {
        "version" => {
            out(format!("Android Debug Bridge version {}\n", rd("adb_version", "1.0.41")).as_bytes());
            return 0;
        }
        "start-server" => return 0,
        "devices" => {
            if state == "booting" {
                let n = rd("countdown", "0").parse::<i32>().unwrap_or(0) - 1;
                wr("countdown", &n.to_string());
                if n <= 0 {
                    wr("state", "recovery");
                    state = "recovery".into();
                }
            }
            let hand = rd("hand", "0").parse::<i32>().unwrap_or(0);
            if state == "sideload" && hand > 0 {
                // FAKE_HAND_SIDELOAD: the person presses Cancel on the phone after a moment
                wr("hand", &(hand - 1).to_string());
                if hand == 1 {
                    wr("state", "recovery");
                    state = "recovery".into();
                }
            }
            let mut listed = "List of devices attached\n".to_string();
            if ["recovery", "sideload", "device"].contains(&state.as_str()) {
                listed.push_str(&format!("{}\t{state}\n", serial()));
            }
            out(format!("{listed}\n").as_bytes());
            return 0;
        }
        "reboot" => {
            let to = args.get(1).map(String::as_str);
            wr("state", if to == Some("bootloader") && args.len() == 2 { "fastboot" } else { "off" });
            append("rebooted", &format!("{}\n", to.unwrap_or("system")));
            return 0;
        }
        "sideload" => {
            if state != "sideload" {
                err("adb: sideload connection failed: no devices/emulators found\n");
                return 1;
            }
            let zpath = &args[1];
            let digest = sha256_hex(&std::fs::read(zpath).unwrap_or_else(|e| panic!("{zpath}: {e}")));
            append("installed", &format!("sideload {digest}\n"));
            for pct in [0, 12, 31, 47] {
                out(format!("serving: '{zpath}'  (~{pct}%)    \r").as_bytes());
            }
            out(b"\nTotal xfer: 1.00x\n");
            if boot_of(zpath).is_err() {
                // no boot.img: a Google apps package, whose own installer writes to the TWRP screen
                log_line("MindTheGapps installer");
                if env("FAKE_GAPPS_FAIL").is_some() {
                    log_line("Not enough space for GApps! Aborting");
                    log_line("Updater process ended with ERROR: 1");
                    log_line("Error installing zip file '/sideload/package.zip'");
                } else {
                    wr("gapps-on-system", "1");
                    log_line("Copying files");
                    log_line("Done!");
                    log_line("Updater process ended with RC=0");
                }
                wr("state", "recovery");
                return 0;
            }
            if env("FAKE_SIDELOAD_FAIL").is_some() {
                log_line("E1001: Failed to update system image.");
                log_line("Updater process ended with ERROR: 1");
                log_line("Error installing zip file '/sideload/package.zip'");
            } else {
                if env("FAKE_BOOT_BAD").is_none() {
                    let boot = boot_of(zpath).unwrap_or_else(|e| panic!("{zpath}: {e}"));
                    dev_write(&format!("{BYNAME}/boot"), 0, &boot).unwrap_or_else(|e| panic!("boot: {e}"));
                }
                log_line("Patching system image unconditionally...");
                if env("FAKE_GAPPS_LOST").is_some() {
                    wr("gapps-on-system", "0");
                }
                log_line("script succeeded: result was [1.000000]");
                log_line("Updater process ended with RC=0");
                log_line("Install took 212 second(s).");
            }
            wr("state", "recovery");
            return 0;
        }
        _ => {}
    }
    if state == "sideload" && (c == "shell" || c == "exec-out") {
        // what adb says when the recovery is in sideload mode
        out(b"error: closed\n");
        return 1;
    }
    if state != "recovery" && state != "device" {
        err(&format!("adb: no devices/emulators found ({state})\n"));
        return 1;
    }
    match c {
        "push" | "pull" if state != "recovery" || args.len() < 3 => 1,
        "push" => {
            if args[2].starts_with("/tmp/persist/") && !p("persist-mounted").exists() {
                err("adb: error: failed to copy: remote No such file or directory\n");
                return 1;
            }
            let data = std::fs::read(&args[1]).unwrap_or_else(|e| panic!("{}: {e}", args[1]));
            let to = remote(&args[2]);
            std::fs::create_dir_all(p("remote"))
                .and_then(|()| std::fs::write(&to, data))
                .unwrap_or_else(|e| panic!("{}: {e}", to.display()));
            out(format!("{}: 1 file pushed, 0 skipped.\n", args[1]).as_bytes());
            0
        }
        "pull" => match file_read(&args[1]).and_then(|data| std::fs::write(&args[2], data)) {
            Ok(()) => {
                out(format!("{}: 1 file pulled, 0 skipped.\n", args[1]).as_bytes());
                0
            }
            Err(e) => {
                err(&format!("adb: error: failed to stat remote object '{}': {e}\n", args[1]));
                1
            }
        },
        "shell" | "exec-out" => {
            if state != "recovery" {
                err("fake: only TWRP has a shell here\n");
                return 1;
            }
            let (rc, mut data) = run_shell(&args[1..].join(" "));
            if c == "exec-out" && env("FAKE_CRLF").is_some() {
                data = data.iter().flat_map(|b| if *b == b'\n' { vec![b'\r', b'\n'] } else { vec![*b] }).collect();
            }
            out(&data);
            rc
        }
        _ => {
            err(&format!("fake adb: unsupported {}\n", args.join(" ")));
            1
        }
    }
}

fn fastboot(all: &[String]) -> i32 {
    append("calls.log", &format!("fastboot {}\n", all.join(" ")));
    let mut args = all;
    if args.len() >= 2 && args[0] == "-s" && args[1] == serial() {
        args = &args[2..];
    }
    let state = rd("state", "");
    let c = args.first().map(String::as_str).unwrap_or("");
    if c == "--version" {
        if rd("adb_version", "1.0.41").as_str() < "1.0.39" {
            // old fastboot has no --version
            err("fastboot: unknown option -- -version\n");
            return 1;
        }
        out(b"fastboot version 35.0.2-12147458\n");
        return 0;
    }
    if c == "devices" {
        if state == "fastboot" {
            out(format!("{}\tfastboot\n", serial()).as_bytes());
        }
        return 0;
    }
    if state != "fastboot" {
        err("< waiting for any device >\n");
        return 1;
    }
    match c {
        "getvar" if args.len() > 1 => {
            let name = &args[1];
            let line = if name == "product" { "product: lk1st-msm8974\n".to_string() } else { format!("{name}: \n") };
            err(&format!("{line}Finished. Total time: 0.001s\n"));
            0
        }
        "boot" if args.len() > 1 => {
            let image = std::fs::read(&args[1]).unwrap_or_else(|e| panic!("{}: {e}", args[1]));
            wr("booted-image", &sha256_hex(&image));
            kernel_reread();
            let _ = std::fs::remove_file(p("persist-mounted"));
            wr("state", "booting");
            wr("countdown", "2");
            err("Sending 'boot.img' (20016 KB)  OKAY\nBooting  OKAY\n");
            0
        }
        _ => {
            err(&format!("fake fastboot: unsupported {}\n", args.join(" ")));
            1
        }
    }
}

fn main() {
    if env("FAKE_STATE").is_none() {
        eprintln!("FAKE_STATE not set: this is the test fake, not the real tool");
        std::process::exit(1);
    }
    let me = std::env::current_exe()
        .ok()
        .and_then(|exe| Path::new(&exe).file_stem().map(|s| s.to_string_lossy().to_lowercase()))
        .unwrap_or_default();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = match me.as_str() {
        "adb" => adb(&args),
        "fastboot" => fastboot(&args),
        _ => {
            eprintln!("fakephone: copy this program as adb or as fastboot (it is {me})");
            2
        }
    };
    std::process::exit(code);
}
