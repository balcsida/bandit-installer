//! Windows: `\\.\PhysicalDriveN`, PowerShell storage cmdlets, volume paths, UAC elevation, bcdedit.

use std::path::{Path, PathBuf};

use serde_json::Value;

use super::{fail, run, which, Disk, Folder, Mounted, SysError, System, UsbDevice};
use crate::gpt::Partition;

pub fn powershell(script: &str, timeout: f64) -> (i32, String) {
    let pre = "[Console]::OutputEncoding=[Text.Encoding]::UTF8;$ErrorActionPreference='Stop';";
    run(
        &["powershell.exe", "-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", &format!("{pre}{script}")],
        Some(timeout),
    )
}

/// The objects a PowerShell command gives, as JSON.
pub fn ps_json(script: &str, timeout: f64) -> Result<Vec<Value>, SysError> {
    let (rc, out) = powershell(&format!("{script} | ConvertTo-Json -Depth 4 -Compress"), timeout);
    if rc != 0 {
        return fail(format!("PowerShell: {}", out.trim()));
    }
    rows(&out)
}

fn rows(out: &str) -> Result<Vec<Value>, SysError> {
    let out = out.trim().trim_start_matches('\u{feff}');
    if out.is_empty() {
        return Ok(Vec::new());
    }
    match serde_json::from_str(out).map_err(|e| SysError(format!("PowerShell: {e}")))? {
        Value::Array(list) => Ok(list),
        one => Ok(vec![one]),
    }
}

fn text(v: &Value, key: &str) -> String {
    match v.get(key) {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

fn number(v: &Value, key: &str) -> Option<u64> {
    match v.get(key) {
        Some(Value::Number(n)) => n.as_u64(),
        Some(Value::String(s)) => s.parse().ok(),
        _ => None,
    }
}

/// The USB disks in what `Get-Disk` listed.
pub fn usb_disks(rows: &[Value]) -> Vec<Disk> {
    let mut disks = Vec::new();
    for r in rows {
        let bus = text(r, "BusType");
        if bus != "USB" && bus != "7" {
            continue;
        }
        let Some(n) = number(r, "Number") else { continue };
        let note = if r.get("IsOffline").and_then(Value::as_bool).unwrap_or(false) { "offline" } else { "" };
        disks.push(Disk::new(
            n.to_string(),
            format!("\\\\.\\PhysicalDrive{n}"),
            number(r, "Size").unwrap_or(0),
            text(r, "FriendlyName"),
            "USB",
            note,
        ));
    }
    disks
}

/// Where Windows shows the partition at `offset`: (drive or folder or volume path, its row). `(None, None)` when it lists no such partition.
pub fn access_path(rows: &[Value], offset: u64) -> (Option<String>, Option<Value>) {
    for r in rows {
        if number(r, "Offset") != Some(offset) {
            continue;
        }
        let letter = text(r, "DriveLetter").trim_matches(['\0', ' ']).to_string();
        if !letter.is_empty() {
            return (Some(format!("{letter}:\\")), Some(r.clone()));
        }
        let paths: Vec<String> = match r.get("AccessPaths") {
            Some(Value::String(one)) => vec![one.clone()],
            Some(Value::Array(list)) => list.iter().filter_map(Value::as_str).map(str::to_string).collect(),
            _ => Vec::new(),
        };
        let folder = paths.iter().find(|p| !p.starts_with("\\\\?\\"));
        let volume = paths.iter().find(|p| p.starts_with("\\\\?\\Volume"));
        return (folder.or(volume).cloned(), Some(r.clone()));
    }
    (None, None)
}

/// The USB devices in what `Get-PnpDevice` listed: one per VID:PID, the one with a problem when an interface has one.
pub fn usb_from_pnp(rows: &[Value]) -> Vec<UsbDevice> {
    let mut seen: Vec<UsbDevice> = Vec::new();
    for r in rows {
        let id = text(r, "InstanceId").to_uppercase();
        let hex4 = |mark: &str| {
            let at = id.find(mark)? + mark.len();
            id.get(at..at + 4).filter(|h| h.bytes().all(|b| b.is_ascii_hexdigit())).map(str::to_string)
        };
        let (Some(vid), Some(pid)) = (hex4("VID_"), hex4("&PID_")) else { continue };
        let dev = UsbDevice::new(&vid, &pid, &text(r, "FriendlyName"), &text(r, "Status"));
        match seen.iter_mut().find(|d| d.id() == dev.id()) {
            Some(known) => {
                if dev.status != "OK" {
                    *known = dev;
                }
            }
            None => seen.push(dev),
        }
    }
    seen
}

/// One argument as the Microsoft C runtime reads a command line.
pub fn quote_arg(arg: &str) -> String {
    if !arg.is_empty() && !arg.contains([' ', '\t', '"']) {
        return arg.to_string();
    }
    let mut out = String::from("\"");
    let mut slashes = 0;
    for c in arg.chars() {
        match c {
            '\\' => slashes += 1,
            '"' => {
                out.push_str(&"\\".repeat(slashes * 2 + 1));
                out.push('"');
                slashes = 0;
            }
            other => {
                out.push_str(&"\\".repeat(slashes));
                out.push(other);
                slashes = 0;
            }
        }
    }
    out.push_str(&"\\".repeat(slashes * 2));
    out.push('"');
    out
}

/// Keeps this program's own input and output out of the programs it starts.
///
/// A child gets the handles it is given, and every other handle of ours that can be inherited:
/// when the output goes to a pipe (`installer --text | more`), the adb server, which stays
/// running, would hold that pipe open after the installer has ended.
pub fn keep_std_handles_private() {
    use windows_sys::Win32::Foundation::{SetHandleInformation, HANDLE_FLAG_INHERIT, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Console::{GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE};
    for id in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
        // SAFETY: the calls only read and change the flags of this process's own handles.
        unsafe {
            let handle = GetStdHandle(id);
            if !handle.is_null() && handle != INVALID_HANDLE_VALUE {
                SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0);
            }
        }
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

pub struct WindowsSystem {
    root: PathBuf,
    test_mode: bool,
}

impl WindowsSystem {
    pub fn new(root: &Path, test_mode: bool) -> WindowsSystem {
        WindowsSystem { root: root.to_path_buf(), test_mode }
    }

    fn partitions(&self, disk: &Disk) -> Result<Vec<Value>, SysError> {
        let n: u32 = disk.ident.parse().map_err(|_| SysError(format!("not a disk number: {}", disk.ident)))?;
        ps_json(
            &format!("Get-Partition -DiskNumber {n} | Select-Object PartitionNumber,Offset,Size,@{{n='DriveLetter';e={{[string]$_.DriveLetter}}}},AccessPaths"),
            60.0,
        )
    }
}

impl System for WindowsSystem {
    fn name(&self) -> &'static str {
        "windows"
    }

    fn root_dir(&self) -> &Path {
        &self.root
    }

    fn test_mode(&self) -> bool {
        self.test_mode
    }

    fn is_admin(&self) -> bool {
        // SAFETY: the call takes no arguments.
        unsafe { windows_sys::Win32::UI::Shell::IsUserAnAdmin() != 0 }
    }

    /// Starts an elevated copy (UAC prompt) and ends this one. The copy gets a new console
    /// window, hidden when it shows a window of its own.
    fn elevate(&self, args: &[String], window: bool) -> SysError {
        use windows_sys::Win32::UI::Shell::ShellExecuteW;
        let exe = match std::env::current_exe() {
            Ok(exe) => exe,
            Err(e) => return SysError(e.to_string()),
        };
        let params = args.iter().map(|a| quote_arg(a)).collect::<Vec<_>>().join(" ");
        let show = if window { 0 } else { 1 }; // SW_HIDE or SW_SHOWNORMAL
                                               // SAFETY: every string is NUL-terminated and lives until the call returns.
        let rc = unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                wide("runas").as_ptr(),
                wide(&exe.to_string_lossy()).as_ptr(),
                wide(&params).as_ptr(),
                std::ptr::null(),
                show,
            )
        };
        if rc as isize <= 32 {
            return SysError("administrator rights refused".into());
        }
        std::process::exit(0);
    }

    fn list_disks(&self) -> Result<Vec<Disk>, SysError> {
        Ok(usb_disks(&ps_json("Get-Disk | Select-Object Number,FriendlyName,Size,BusType,PartitionStyle,IsOffline", 60.0)?))
    }

    fn partition_node(&self, disk: &Disk, part: &Partition) -> Result<String, SysError> {
        Ok(format!("{}@{}", disk.raw.display(), part.offset()))
    }

    fn partition_mounted(&self, disk: &Disk, part: &Partition) -> Result<bool, SysError> {
        Ok(access_path(&self.partitions(disk)?, part.offset()).0.is_some())
    }

    fn mount(&self, disk: &Disk, part: &Partition, _fstype: &str, _write: bool) -> Result<Box<dyn Mounted>, SysError> {
        let (mut path, row) = access_path(&self.partitions(disk)?, part.offset());
        let Some(row) = row else { return fail(format!("Windows does not list the partition {} at offset {}", part.name, part.offset())) };
        if path.is_none() {
            let number = number(&row, "PartitionNumber").unwrap_or(0);
            let (rc, out) = powershell(
                &format!("Add-PartitionAccessPath -DiskNumber {} -PartitionNumber {number} -AssignDriveLetter", disk.ident),
                60.0,
            );
            if rc != 0 {
                return fail(format!("cannot give {} a drive letter: {}", part.name, out.trim()));
            }
            path = access_path(&self.partitions(disk)?, part.offset()).0;
        }
        let Some(path) = path else { return fail(format!("{} has no drive letter or volume path", part.name)) };
        if !Path::new(&path).is_dir() {
            return fail(format!("{path} ({}) is not readable: is the file system recognised?", part.name));
        }
        Ok(Box::new(Folder(PathBuf::from(path))))
    }

    fn unmount_all(&self, _disk: &Disk) -> Vec<String> {
        Vec::new() // raw reads work with the volumes mounted
    }

    fn usb_devices(&self) -> Vec<UsbDevice> {
        let rows = ps_json(
            "Get-PnpDevice -PresentOnly | Where-Object { $_.InstanceId -like 'USB\\VID_*' } | Select-Object InstanceId,FriendlyName,Status",
            30.0,
        );
        usb_from_pnp(&rows.unwrap_or_default())
    }

    /// The built-in writer, as on Linux. Microsoft's bcdedit only when asked for
    /// (LUMIA_BCD_WRITER=bcdedit): it refuses a BCD whose boot list names a missing entry.
    fn bcd_backend(&self) -> &'static str {
        let asked = std::env::var("LUMIA_BCD_WRITER").unwrap_or_default().to_lowercase() == "bcdedit";
        if asked && bcdedit_exe().is_file() {
            "bcdedit"
        } else {
            "builtin"
        }
    }

    fn missing_requirements(&self) -> Vec<(String, String)> {
        if which("powershell.exe").is_none() {
            return vec![("powershell".into(), "Windows PowerShell 5.1".into())];
        }
        Vec::new()
    }
}

pub fn bcdedit_exe() -> PathBuf {
    PathBuf::from(std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".into())).join("System32").join("bcdedit.exe")
}

/// Runs bcdedit with these arguments: exit code and output.
pub fn run_bcdedit(args: &[String]) -> (i32, String) {
    let mut cmd = vec![bcdedit_exe().to_string_lossy().into_owned()];
    cmd.extend_from_slice(args);
    run(&cmd, Some(120.0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn arguments_are_quoted_for_the_elevated_copy() {
        assert_eq!(quote_arg("--text"), "--text");
        assert_eq!(quote_arg(""), "\"\"");
        assert_eq!(quote_arg("C:\\My Files\\rom.zip"), "\"C:\\My Files\\rom.zip\"");
        assert_eq!(quote_arg("C:\\My Files\\"), "\"C:\\My Files\\\\\"");
        assert_eq!(quote_arg("say \"hi\""), "\"say \\\"hi\\\"\"");
        assert_eq!(quote_arg("a\\\"b"), "\"a\\\\\\\"b\"");
    }

    #[test]
    fn usb_disks_and_devices_are_read_from_powershell_rows() {
        let disks = usb_disks(&[
            json!({"Number": 0, "FriendlyName": "SSD", "Size": 512110190592u64, "BusType": "NVMe", "IsOffline": false}),
            json!({"Number": 2, "FriendlyName": "Qualcomm MMC Storage", "Size": 31268536320u64, "BusType": "USB", "IsOffline": true}),
            json!({"Number": 3, "FriendlyName": "Stick", "Size": "8000000000", "BusType": 7}),
        ]);
        assert_eq!(disks.len(), 2);
        assert_eq!(
            (disks[0].ident.as_str(), disks[0].raw.to_str().unwrap(), disks[0].note.as_str()),
            ("2", "\\\\.\\PhysicalDrive2", "offline")
        );
        assert_eq!(disks[1].size, 8_000_000_000);

        let usb = usb_from_pnp(&[
            json!({"InstanceId": "USB\\VID_045E&PID_9006\\5&2a", "FriendlyName": "Phone MMC Stor", "Status": "OK"}),
            json!({"InstanceId": "USB\\VID_18D1&PID_D00D\\x", "FriendlyName": "Android", "Status": "OK"}),
            json!({"InstanceId": "USB\\VID_18D1&PID_D00D&MI_00\\y", "FriendlyName": "Android", "Status": "Error"}),
            json!({"InstanceId": "USB\\ROOT_HUB30\\4&1", "FriendlyName": "Hub", "Status": "OK"}),
        ]);
        assert_eq!(usb.len(), 2);
        assert_eq!(usb[0].id(), "045e:9006");
        assert_eq!((usb[1].id().as_str(), usb[1].status.as_str()), ("18d1:d00d", "Error"));
        assert_eq!(rows("\u{feff}{\"a\":1}").unwrap().len(), 1);
        assert!(rows("  ").unwrap().is_empty());
    }

    #[test]
    fn a_partition_is_found_by_its_offset() {
        let rows = [
            json!({"PartitionNumber": 1, "Offset": 2097152, "DriveLetter": "\u{0}", "AccessPaths": ["\\\\?\\Volume{aaaa}\\"]}),
            json!({"PartitionNumber": 25, "Offset": 94371840, "DriveLetter": "E", "AccessPaths": ["E:\\", "\\\\?\\Volume{bbbb}\\"]}),
            json!({"PartitionNumber": 26, "Offset": 127926272, "DriveLetter": "", "AccessPaths": null}),
            json!({"PartitionNumber": 27, "Offset": 134217728, "DriveLetter": "", "AccessPaths": ["C:\\mnt\\phone\\", "\\\\?\\Volume{cccc}\\"]}),
        ];
        assert_eq!(access_path(&rows, 94_371_840).0.as_deref(), Some("E:\\"));
        assert_eq!(access_path(&rows, 2_097_152).0.as_deref(), Some("\\\\?\\Volume{aaaa}\\"));
        assert_eq!(access_path(&rows, 134_217_728).0.as_deref(), Some("C:\\mnt\\phone\\"));
        let (path, row) = access_path(&rows, 127_926_272);
        assert!(path.is_none() && row.is_some());
        assert_eq!(access_path(&rows, 5), (None, None));
    }

    #[test]
    fn the_real_powershell_answers() {
        let system = WindowsSystem::new(Path::new("C:\\"), false);
        assert!(system.missing_requirements().is_empty());
        let disks = ps_json("Get-Disk | Select-Object Number,FriendlyName,Size,BusType,PartitionStyle,IsOffline", 60.0).unwrap();
        assert!(!disks.is_empty(), "this computer has at least one disk");
        assert!(number(&disks[0], "Size").unwrap() > 0);
        // Listing the USB disks and devices must work, whatever is plugged in.
        system.list_disks().unwrap();
        assert!(system.usb_devices().iter().all(|d| d.vid.len() == 4 && d.pid.len() == 4));
        assert_eq!(system.bcd_backend(), "builtin");
    }
}
