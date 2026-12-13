//! What the tools of macOS print, read: property lists, `diskutil`, `ioreg`.
//!
//! Nothing here touches the system, so it is also compiled for the tests of the other
//! systems.

use serde_json::{Map, Value};

use super::{Disk, UsbDevice};

#[derive(Clone, Copy, Debug, PartialEq)]
enum Tag<'a> {
    Open(&'a str),
    Close(&'a str),
    Empty(&'a str),
}

struct Plist<'a> {
    rest: &'a str,
}

impl<'a> Plist<'a> {
    /// The text up to the next tag, and that tag. Declarations and comments are passed over.
    fn tag(&mut self) -> Option<(&'a str, Tag<'a>)> {
        loop {
            let start = self.rest.find('<')?;
            let text = &self.rest[..start];
            let after = &self.rest[start + 1..];
            if let Some(comment) = after.strip_prefix("!--") {
                self.rest = &comment[comment.find("-->")? + 3..];
                continue;
            }
            let end = after.find('>')?;
            let inner = &after[..end];
            self.rest = &after[end + 1..];
            if inner.starts_with(['?', '!']) {
                continue;
            }
            let tag = if let Some(name) = inner.strip_prefix('/') {
                Tag::Close(name.trim())
            } else if let Some(name) = inner.strip_suffix('/') {
                Tag::Empty(name.trim())
            } else {
                Tag::Open(inner.split_whitespace().next().unwrap_or(""))
            };
            return Some((text, tag));
        }
    }

    /// The text of the element whose opening tag was just read.
    fn text(&mut self, name: &str) -> Option<String> {
        let (text, tag) = self.tag()?;
        (tag == Tag::Close(name)).then(|| unescape(text))
    }

    /// The value that starts with `tag`.
    fn value(&mut self, tag: Tag<'a>) -> Option<Value> {
        Some(match tag {
            Tag::Empty("true") => Value::Bool(true),
            Tag::Empty("false") => Value::Bool(false),
            Tag::Empty("dict") => Value::Object(Map::new()),
            Tag::Empty("array") => Value::Array(Vec::new()),
            Tag::Empty("string" | "data" | "date") => Value::String(String::new()),
            Tag::Open("dict") => {
                let mut map = Map::new();
                loop {
                    match self.tag()?.1 {
                        Tag::Close("dict") => break,
                        Tag::Open("key") => {
                            let key = self.text("key")?;
                            let tag = self.tag()?.1;
                            map.insert(key, self.value(tag)?);
                        }
                        _ => return None,
                    }
                }
                Value::Object(map)
            }
            Tag::Open("array") => {
                let mut list = Vec::new();
                loop {
                    match self.tag()?.1 {
                        Tag::Close("array") => break,
                        tag => list.push(self.value(tag)?),
                    }
                }
                Value::Array(list)
            }
            Tag::Open("integer") => {
                let text = self.text("integer")?;
                let text = text.trim();
                text.parse::<i64>().map(Value::from).or_else(|_| text.parse::<u64>().map(Value::from)).ok()?
            }
            Tag::Open("real") => Value::from(self.text("real")?.trim().parse::<f64>().ok()?),
            Tag::Open(name @ ("string" | "data" | "date")) => Value::String(self.text(name)?),
            _ => return None,
        })
    }
}

/// The text of an element with its entities (`&amp;`, `&#38;`…) put back.
fn unescape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let named = rest.find(';').filter(|end| *end <= 10).and_then(|end| {
            let name = &rest[1..end];
            let ch = match name {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                _ => name
                    .strip_prefix("#x")
                    .map(|hex| u32::from_str_radix(hex, 16))
                    .or_else(|| name.strip_prefix('#').map(|dec| dec.parse::<u32>()))
                    .and_then(|n| n.ok())
                    .and_then(char::from_u32),
            };
            ch.map(|ch| (ch, end))
        });
        match named {
            Some((ch, end)) => {
                out.push(ch);
                rest = &rest[end + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// What an XML property list holds, as JSON values (dates and data as their text). `None` when it is not one.
pub fn parse_plist(text: &str) -> Option<Value> {
    let mut p = Plist { rest: text };
    loop {
        match p.tag()?.1 {
            Tag::Open("plist") => {}
            tag => return p.value(tag),
        }
    }
}

fn text(v: &Value, key: &str) -> String {
    v.get(key).and_then(Value::as_str).unwrap_or("").trim().to_string()
}

fn number(v: &Value, key: &str) -> Option<u64> {
    v.get(key).and_then(Value::as_u64)
}

/// The names of the whole disks (`disk4`) in what `diskutil list -plist` printed.
pub fn whole_disks(list: &Value) -> Vec<String> {
    list.get("WholeDisks").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).map(str::to_string).collect()
}

/// The disk that `diskutil info -plist` described, when it is a real one on USB (in test mode, also a disk image).
pub fn disk_from_info(info: &Value, test_mode: bool) -> Option<Disk> {
    let bus = text(info, "BusProtocol");
    let image = bus == "Disk Image";
    // a container that macOS makes up on a USB disk (APFS) is on USB too, but it is not the disk
    let usb = bus == "USB" && text(info, "VirtualOrPhysical") != "Virtual";
    if !(usb || image && test_mode) || info.get("WholeDisk").and_then(Value::as_bool) == Some(false) {
        return None;
    }
    let name = text(info, "DeviceIdentifier");
    if name.is_empty() {
        return None;
    }
    let size = number(info, "TotalSize").or_else(|| number(info, "Size")).unwrap_or(0);
    let model = [text(info, "MediaName"), text(info, "IORegistryEntryName")].into_iter().find(|t| !t.is_empty()).unwrap_or_default();
    // the character device (rdisk) reads and writes the disk itself, without the system's cache: many times faster
    Some(Disk::new(format!("/dev/{name}"), format!("/dev/r{name}"), size, model, if image { "image" } else { "usb" }, ""))
}

/// The USB devices in what `ioreg -a` printed: the tree of the USB plane, or a list of devices.
pub fn usb_from_ioreg(tree: &Value) -> Vec<UsbDevice> {
    fn walk(v: &Value, out: &mut Vec<UsbDevice>) {
        match v {
            Value::Array(list) => list.iter().for_each(|entry| walk(entry, out)),
            Value::Object(entry) => {
                if let (Some(vid), Some(pid)) = (number(v, "idVendor"), number(v, "idProduct")) {
                    let name = ["USB Product Name", "kUSBProductString", "IORegistryEntryName"]
                        .iter()
                        .map(|key| text(v, key))
                        .find(|t| !t.is_empty())
                        .unwrap_or_default();
                    let dev = UsbDevice::new(&format!("{vid:04x}"), &format!("{pid:04x}"), &name, "OK");
                    if !out.contains(&dev) {
                        out.push(dev);
                    }
                }
                if let Some(children) = entry.get("IORegistryEntryChildren") {
                    walk(children, out);
                }
            }
            _ => {}
        }
    }
    let mut out = Vec::new();
    walk(tree, &mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEAD: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \
                        \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n<plist version=\"1.0\">\n";

    fn plist(body: &str) -> Value {
        parse_plist(&format!("{HEAD}{body}\n</plist>\n")).unwrap_or_else(|| panic!("not read: {body}"))
    }

    #[test]
    fn property_lists_are_read() {
        let v = plist(
            "<dict>\n\t<key>Name</key>\n\t<string>R&amp;D &lt;1&gt; &#233;&#x41;</string>\n\t<key>Size</key>\n\t<integer>31268536320</integer>\n\
             \t<key>Big</key>\n\t<integer>18446744073709551615</integer>\n\t<key>Neg</key>\n\t<integer>-3</integer>\n\
             \t<key>Ratio</key>\n\t<real>0.5</real>\n\t<key>Yes</key>\n\t<true/>\n\t<key>No</key>\n\t<false/>\n\
             \t<key>None</key>\n\t<array/>\n\t<key>Blank</key>\n\t<string></string>\n\t<key>Void</key>\n\t<string/>\n\
             \t<!-- a note -->\n\t<key>List</key>\n\t<array>\n\t\t<string>a</string>\n\t\t<dict>\n\t\t\t<key>k</key>\n\t\t\t<data>\n\t\t\tAAEC\n\t\t\t</data>\n\t\t</dict>\n\t</array>\n</dict>",
        );
        assert_eq!(v["Name"], "R&D <1> éA");
        assert_eq!(v["Size"].as_u64(), Some(31_268_536_320));
        assert_eq!(v["Big"].as_u64(), Some(u64::MAX));
        assert_eq!(v["Neg"].as_i64(), Some(-3));
        assert_eq!(v["Ratio"].as_f64(), Some(0.5));
        assert_eq!((v["Yes"].as_bool(), v["No"].as_bool()), (Some(true), Some(false)));
        assert_eq!((v["None"].as_array().map(Vec::len), v["Blank"].as_str(), v["Void"].as_str()), (Some(0), Some(""), Some("")));
        assert_eq!(v["List"][0], "a");
        assert_eq!(v["List"][1]["k"].as_str().map(str::trim), Some("AAEC"));
        assert_eq!(unescape("a & b &unknown; &#xZZ; &amp"), "a & b &unknown; &#xZZ; &amp");

        for broken in ["", "not a property list", "<plist><dict><key>a</key>", "<plist><dict><string>no key</string></dict></plist>"] {
            assert!(parse_plist(broken).is_none(), "{broken}");
        }
        assert_eq!(parse_plist("<plist version=\"1.0\"><array/></plist>"), Some(Value::Array(Vec::new())));
    }

    #[test]
    fn usb_disks_are_picked_from_diskutil() {
        let list = plist(
            "<dict>\n<key>AllDisks</key>\n<array>\n<string>disk0</string>\n<string>disk0s1</string>\n<string>disk4</string>\n</array>\n\
             <key>WholeDisks</key>\n<array>\n<string>disk0</string>\n<string>disk4</string>\n</array>\n</dict>",
        );
        assert_eq!(whole_disks(&list), ["disk0", "disk4"]);
        assert!(whole_disks(&plist("<dict/>")).is_empty());

        let info = |bus: &str, kind: &str, whole: &str| {
            plist(&format!(
                "<dict>\n<key>BusProtocol</key>\n<string>{bus}</string>\n<key>DeviceBlockSize</key>\n<integer>512</integer>\n\
                 <key>DeviceIdentifier</key>\n<string>disk4</string>\n<key>DeviceNode</key>\n<string>/dev/disk4</string>\n\
                 <key>IORegistryEntryName</key>\n<string>Qualcomm MMC Storage Media</string>\n<key>MediaName</key>\n<string>MMC Storage</string>\n\
                 <key>Size</key>\n<integer>31268536320</integer>\n<key>TotalSize</key>\n<integer>31268536320</integer>\n\
                 <key>VirtualOrPhysical</key>\n<string>{kind}</string>\n<key>WholeDisk</key>\n<{whole}/>\n</dict>"
            ))
        };
        let phone = disk_from_info(&info("USB", "Physical", "true"), false).unwrap();
        assert_eq!(
            (phone.ident.as_str(), phone.raw.to_str().unwrap(), phone.size, phone.model.as_str(), phone.bus.as_str()),
            ("/dev/disk4", "/dev/rdisk4", 31_268_536_320, "MMC Storage", "usb")
        );
        // not the built-in disk, not a container made up on a USB disk, not one partition
        assert!(disk_from_info(&info("Apple Fabric", "Physical", "true"), true).is_none());
        assert!(disk_from_info(&info("USB", "Virtual", "true"), true).is_none());
        assert!(disk_from_info(&info("USB", "Physical", "false"), false).is_none());
        // a disk image stands for the phone in the tests only
        assert!(disk_from_info(&info("Disk Image", "Virtual", "true"), false).is_none());
        assert_eq!(disk_from_info(&info("Disk Image", "Virtual", "true"), true).unwrap().bus, "image");
        // an older diskutil has no TotalSize, and the name may be all there is
        let bare = plist("<dict><key>BusProtocol</key><string>USB</string><key>DeviceIdentifier</key><string>disk7</string><key>Size</key><integer>512</integer></dict>");
        let bare = disk_from_info(&bare, false).unwrap();
        assert_eq!((bare.raw.to_str().unwrap(), bare.size, bare.model.as_str()), ("/dev/rdisk7", 512, ""));
    }

    #[test]
    fn usb_devices_are_read_from_the_registry() {
        let device = |name: &str, vid: u32, pid: u32, children: &str| {
            format!(
                "<dict>\n<key>IORegistryEntryName</key>\n<string>{name}</string>\n<key>USB Product Name</key>\n<string>{name}</string>\n\
                 <key>idProduct</key>\n<integer>{pid}</integer>\n<key>idVendor</key>\n<integer>{vid}</integer>\n\
                 <key>IORegistryEntryChildren</key>\n<array>{children}</array>\n</dict>"
            )
        };
        let phone = device("Android", 0x18d1, 0xd00d, "");
        let hub = device("USB3.0 Hub", 0x2109, 0x0817, &phone);
        // the plane: the root, a controller without ids, a hub and the phone behind it
        let tree = plist(&format!(
            "<dict>\n<key>IORegistryEntryName</key>\n<string>Root</string>\n<key>IORegistryEntryChildren</key>\n<array>\n\
             <dict>\n<key>IORegistryEntryName</key>\n<string>AppleT8103USBXHCI</string>\n<key>IORegistryEntryChildren</key>\n<array>{hub}</array>\n</dict>\n\
             </array>\n</dict>"
        ));
        let found = usb_from_ioreg(&tree);
        assert_eq!(found.iter().map(UsbDevice::id).collect::<Vec<_>>(), ["2109:0817", "18d1:d00d"]);
        assert_eq!((found[1].name.as_str(), found[1].status.as_str()), ("Android", "OK"));
        // a list of devices, where the phone is there twice: on its own and behind its hub
        let list = plist(&format!("<array>{hub}{phone}</array>"));
        assert_eq!(usb_from_ioreg(&list).len(), 2);
        assert!(usb_from_ioreg(&plist("<dict><key>IORegistryEntryName</key><string>Root</string></dict>")).is_empty());
    }
}
