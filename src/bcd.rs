//! The phone's boot configuration (BCD): read, plan, change, verify.
//!
//! The change is the one the kit's bcd-bootshim.py makes: a "Android (lk1st)"
//! entry that starts BootShim, with the EFIESP device element copied from an
//! entry already on the same partition (resetphone or Mobile Startup), so no
//! BCD from another phone is ever used.
//!
//! Two tools can write it: regfw.rs (built in, the default on Linux and on
//! Windows, so no extra package is needed) and Microsoft's bcdedit (on Windows
//! with LUMIA_BCD_WRITER=bcdedit). The built-in writer makes the calls the
//! python3-hivex writer first proven on the phone made, in the same order.
//! Whichever writes, the result is read back with regf.rs and checked against
//! the same plan before anything is copied to the phone. The volume-up action
//! (flash mode, the way back) is never changed.

use std::collections::BTreeMap;
use std::fmt;
use std::path::Path;

use serde_json::json;

use crate::regf::{Hive, HiveError};
use crate::regfw;

pub const BOOTMGR: &str = "{9dea862c-5cdd-4e70-acc1-f32b344d4795}";
/// Fixed id used by the built-in writer ("bandit" in hex in the last block).
pub const ANDROID_FIXED: &str = "{1520b007-5e1f-4a1b-9b8e-62616e646974}";
/// Placeholder in plans; replaced by the real id.
pub const ANDROID: &str = "<android>";
pub const BOOTSHIM_PATH: &str = "\\Windows\\System32\\BOOT\\bootshim.efi";
pub const ANDROID_DESC: &str = "Android (lk1st)";
pub const TEMPLATE_PATHS: [&str; 2] = ["resetphone.efi", "mobilestartup.efi"];

pub const E_DEVICE: &str = "11000001";
pub const E_PATH: &str = "12000002";
pub const E_DESC: &str = "12000004";
pub const E_NOINTEGRITY: &str = "16000048";
pub const E_TESTSIGN: &str = "16000049";
pub const E_DEFAULT: &str = "23000003";
pub const E_ORDER: &str = "24000001";
pub const E_TIMEOUT: &str = "25000004";
pub const E_CUSTOM_FIRST: &str = "26000028";
pub const E_CUSTOM_LIST: &str = "27000030";
pub const ANDROID_ELEMENTS: [&str; 5] = [E_DEVICE, E_PATH, E_DESC, E_NOINTEGRITY, E_TESTSIGN];

pub const REG_SZ: u32 = 1;
pub const REG_BINARY: u32 = 3;
pub const REG_DWORD: u32 = 4;
pub const REG_MULTI_SZ: u32 = 7;

pub const KEY_VOLUP: u32 = 0x4800_0001;
pub const KEY_VOLDOWN: u32 = 0x5000_0001;

fn key_name(key: u32) -> String {
    match key {
        KEY_VOLUP => "volup".into(),
        KEY_VOLDOWN => "voldown".into(),
        other => format!("0x{other:08x}"),
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct BcdError(pub String);

impl fmt::Display for BcdError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for BcdError {}

impl From<HiveError> for BcdError {
    fn from(e: HiveError) -> BcdError {
        BcdError(e.0)
    }
}

impl From<BcdError> for crate::core::Error {
    fn from(e: BcdError) -> Self {
        crate::core::Error::Other(e.0)
    }
}

fn fail<T>(text: impl Into<String>) -> Result<T, BcdError> {
    Err(BcdError(text.into()))
}

// ---------------------------------------------------------------------------
// encoding helpers
// ---------------------------------------------------------------------------

pub fn sz(s: &str) -> Vec<u8> {
    s.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect()
}

pub fn multi_sz<S: AsRef<str>>(items: &[S]) -> Vec<u8> {
    let mut out: Vec<u8> = items.iter().flat_map(|i| sz(i.as_ref())).collect();
    out.extend([0, 0]);
    out
}

fn utf16(b: &[u8]) -> String {
    let units: Vec<u16> = b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
    let mut text = String::from_utf16_lossy(&units);
    if !b.len().is_multiple_of(2) {
        text.push('\u{FFFD}');
    }
    text
}

pub fn parse_sz(b: &[u8]) -> String {
    utf16(b).split('\0').next().unwrap_or("").to_string()
}

pub fn parse_multi_sz(b: &[u8]) -> Vec<String> {
    utf16(b).split('\0').filter(|x| !x.is_empty()).map(str::to_string).collect()
}

/// CustomActionsList: 16-byte records (key, 0x00010000, element, 0).
pub fn parse_actions(b: &[u8]) -> Vec<(u32, u32)> {
    let word = |c: &[u8], at: usize| u32::from_le_bytes(c[at..at + 4].try_into().unwrap());
    b.chunks_exact(16).map(|c| (word(c, 0), word(c, 8))).collect()
}

pub fn pack_actions(actions: &[(u32, u32)]) -> Vec<u8> {
    actions.iter().flat_map(|(k, e)| [*k, 0x0001_0000, *e, 0]).flat_map(u32::to_le_bytes).collect()
}

/// A string the way Python shows it in a message.
fn quoted(s: &str) -> String {
    let body = s.replace('\\', "\\\\");
    if s.contains('\'') && !s.contains('"') {
        format!("\"{body}\"")
    } else {
        format!("'{}'", body.replace('\'', "\\'"))
    }
}

fn list_text<S: AsRef<str>>(items: &[S]) -> String {
    format!("[{}]", items.iter().map(|i| quoted(i.as_ref())).collect::<Vec<_>>().join(", "))
}

// ---------------------------------------------------------------------------
// read-only view
// ---------------------------------------------------------------------------

/// Type and data of the elements of an object, by element id (lower case hex).
pub type Elements = BTreeMap<String, (u32, Vec<u8>)>;

#[derive(Clone, Debug, PartialEq)]
pub struct Object {
    pub name: String,
    pub otype: Option<u32>,
    pub elements: Elements,
}

/// One key action: the key, the element that holds its targets, the targets.
pub type Action = (u32, u32, Vec<String>);

#[derive(Clone, Debug, PartialEq)]
pub struct BcdView {
    /// Lower case id and object, in the order of the hive.
    pub objects: Vec<(String, Object)>,
}

static NO_ELEMENTS: Elements = Elements::new();

impl BcdView {
    pub fn open(path: &Path) -> Result<BcdView, BcdError> {
        BcdView::from_hive(&Hive::open(path)?)
    }

    pub fn from_bytes(data: Vec<u8>) -> Result<BcdView, BcdError> {
        BcdView::from_hive(&Hive::new(data)?)
    }

    fn from_hive(hive: &Hive) -> Result<BcdView, BcdError> {
        let Some(objs) = hive.root().subkey("Objects")? else { return fail("no Objects key: not a BCD") };
        let mut objects: Vec<(String, Object)> = Vec::new();
        for k in objs.subkeys()? {
            let kind = match k.subkey("Description")? {
                Some(desc) => desc.value("Type")?,
                None => None,
            };
            let otype = kind.filter(|t| t.1.len() >= 4).map(|t| u32::from_le_bytes(t.1[..4].try_into().unwrap()));
            let mut elements = Elements::new();
            if let Some(ek) = k.subkey("Elements")? {
                for e in ek.subkeys()? {
                    if let Some(v) = e.value("Element")? {
                        elements.insert(e.name.to_lowercase(), v);
                    }
                }
            }
            let id = k.name.to_lowercase();
            let object = Object { name: k.name.clone(), otype, elements };
            match objects.iter_mut().find(|o| o.0 == id) {
                Some(slot) => slot.1 = object,
                None => objects.push((id, object)),
            }
        }
        let view = BcdView { objects };
        if !view.has(BOOTMGR) {
            return fail("no Windows Boot Manager object in the BCD");
        }
        Ok(view)
    }

    pub fn object(&self, guid: &str) -> Option<&Object> {
        let low = guid.to_lowercase();
        self.objects.iter().find(|o| o.0 == low).map(|o| &o.1)
    }

    pub fn has(&self, guid: &str) -> bool {
        self.objects.iter().any(|o| o.0 == guid)
    }

    pub fn ids(&self) -> impl Iterator<Item = &str> {
        self.objects.iter().map(|o| o.0.as_str())
    }

    pub fn els(&self, guid: &str) -> &Elements {
        self.object(guid).map(|o| &o.elements).unwrap_or(&NO_ELEMENTS)
    }

    pub fn string(&self, guid: &str, etype: &str) -> String {
        self.els(guid).get(etype).map(|v| parse_sz(&v.1)).unwrap_or_default()
    }

    pub fn path(&self, guid: &str) -> String {
        self.string(guid, E_PATH)
    }

    pub fn desc(&self, guid: &str) -> String {
        self.string(guid, E_DESC)
    }

    pub fn label(&self, guid: &str) -> String {
        if guid.to_lowercase() == BOOTMGR {
            return "bootmgr".into();
        }
        let p = self.path(guid).replace('\\', "/");
        let d = self.desc(guid);
        let file = p.rsplit('/').next().unwrap_or("");
        format!("{} ({})", if d.is_empty() { "?" } else { &d }, if file.is_empty() { "-" } else { file })
    }

    pub fn order(&self) -> Vec<String> {
        self.els(BOOTMGR).get(E_ORDER).map(|v| parse_multi_sz(&v.1).iter().map(|g| g.to_lowercase()).collect()).unwrap_or_default()
    }

    pub fn default(&self) -> String {
        self.els(BOOTMGR).get(E_DEFAULT).map(|v| parse_sz(&v.1).to_lowercase()).unwrap_or_default()
    }

    pub fn timeout(&self) -> Option<u64> {
        let v = self.els(BOOTMGR).get(E_TIMEOUT)?;
        Some(u64::from_le_bytes(v.1.get(..8)?.try_into().unwrap()))
    }

    /// [(key, element, [target guids])]
    pub fn actions(&self) -> Vec<Action> {
        let Some(v) = self.els(BOOTMGR).get(E_CUSTOM_LIST) else { return Vec::new() };
        parse_actions(&v.1)
            .into_iter()
            .map(|(key, elem)| {
                let targets = self.els(BOOTMGR).get(&format!("{elem:08x}"));
                (key, elem, targets.map(|t| parse_multi_sz(&t.1).iter().map(|g| g.to_lowercase()).collect()).unwrap_or_default())
            })
            .collect()
    }

    pub fn find_by_path(&self, suffix: &str) -> Vec<String> {
        let suffix = suffix.to_lowercase();
        self.ids().filter(|g| self.path(g).to_lowercase().ends_with(&suffix)).map(str::to_string).collect()
    }

    /// The entry the EFIESP device is copied from, and which kind it is.
    pub fn template(&self) -> Option<(String, &'static str)> {
        for want in TEMPLATE_PATHS {
            for g in self.find_by_path(want) {
                if self.els(&g).contains_key(E_DEVICE) {
                    return Some((g, want));
                }
            }
        }
        None
    }

    /// The entry that starts Windows: the default the phone booted before (winload.efi on the
    /// 1520's Windows Phone 8.1 BCD, Mobile Startup on Windows 10 Mobile), else Mobile Startup,
    /// else the Windows loader.
    pub fn windows(&self) -> Option<String> {
        let d = self.default();
        let path = self.path(&d).to_lowercase();
        if self.has(&d) && (path.ends_with("winload.efi") || path.ends_with("mobilestartup.efi")) {
            return Some(d);
        }
        ["mobilestartup.efi", "winload.efi"].into_iter().find_map(|want| self.find_by_path(want).into_iter().next())
    }

    pub fn bootshim_entries(&self) -> Vec<String> {
        self.find_by_path("bootshim.efi")
    }

    /// Actions that open flash mode (ffuloader.efi): never touched.
    pub fn flash_actions(&self) -> Vec<Action> {
        self.actions().into_iter().filter(|(_, _, t)| t.iter().any(|g| self.path(g).to_lowercase().ends_with("ffuloader.efi"))).collect()
    }

    /// Lines describing the menu and the key actions, for the UI.
    pub fn summary(&self) -> Vec<String> {
        let mut lines = Vec::new();
        let d = self.default();
        let mut shown = self.order();
        if !d.is_empty() && !shown.contains(&d) {
            shown.insert(0, d.clone()); // Lumia BCDs often boot the default with no menu
        }
        for g in &shown {
            lines.push(format!("{} {}", if *g == d { "*" } else { " " }, self.label(g)));
        }
        if let Some(to) = self.timeout() {
            lines.push(format!("  timeout {to}s"));
        }
        for (key, _elem, targets) in self.actions() {
            let labels: Vec<String> = targets.iter().map(|g| self.label(g)).collect();
            lines.push(format!("  [{}] -> {}", key_name(key), labels.join(", ")));
        }
        lines
    }
}

// ---------------------------------------------------------------------------
// plan
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
pub struct Options {
    /// Android starts by default; otherwise Windows does.
    pub default_android: bool,
    pub timeout: u64,
    /// Volume down starts the other system.
    pub voldown: bool,
    pub android_only: bool,
}

impl Default for Options {
    fn default() -> Options {
        Options { default_android: true, timeout: 0, voldown: false, android_only: false }
    }
}

impl Options {
    /// As the Python installer saved them in state.json.
    pub fn to_json(&self) -> serde_json::Value {
        json!({
            "default": if self.default_android { "android" } else { "windows" },
            "timeout": self.timeout,
            "windows_key": if self.voldown { "voldown" } else { "none" },
            "android_only": self.android_only,
        })
    }
}

/// What the BCD must look like after the change (ANDROID = new entry).
#[derive(Clone, Debug, PartialEq)]
pub struct Plan {
    pub opts: Options,
    pub template: String,
    pub template_kind: &'static str,
    /// Type and data of the EFIESP device element.
    pub device: (u32, Vec<u8>),
    pub otype: Option<u32>,
    pub windows: Option<String>,
    pub remove: Vec<String>,
    pub orphans: Vec<String>,
    pub order: Vec<String>,
    pub default: String,
    pub timeout: u64,
    /// element -> new target list (only changed ones), in the order they are written
    pub targets: Vec<(u32, Vec<String>)>,
    pub flash: Vec<Action>,
    pub actions: Vec<(u32, u32)>,
}

fn set_target(targets: &mut Vec<(u32, Vec<String>)>, elem: u32, list: Vec<String>) {
    match targets.iter_mut().find(|t| t.0 == elem) {
        Some(slot) => slot.1 = list,
        None => targets.push((elem, list)),
    }
}

impl Plan {
    pub fn new(view: &BcdView, opts: &Options) -> Result<Plan, BcdError> {
        let Some((template, template_kind)) = view.template() else {
            return fail("no resetphone/Mobile Startup entry to copy the EFIESP device from");
        };
        let device = view.els(&template)[E_DEVICE].clone();
        let otype = view.object(&template).and_then(|o| o.otype);
        let windows = view.windows();
        let remove = view.bootshim_entries();
        // A boot list can name entries that no longer exist (left by other tools):
        // they are dropped, as they could never start anything.
        let orphans: Vec<String> = view.order().into_iter().filter(|g| !view.has(g)).collect();
        let mut order: Vec<String> = view.order().into_iter().filter(|g| !remove.contains(g) && !orphans.contains(g)).collect();
        if opts.android_only {
            order = vec![ANDROID.to_string()];
        } else if opts.default_android {
            order.insert(0, ANDROID.to_string());
        } else {
            order.push(ANDROID.to_string());
        }
        let default = if opts.default_android || opts.android_only {
            ANDROID.to_string()
        } else {
            windows.clone().unwrap_or_else(|| order[0].clone())
        };

        let mut actions: Vec<(u32, u32)> = view.actions().iter().map(|(k, e, _)| (*k, *e)).collect();
        let mut targets: Vec<(u32, Vec<String>)> = Vec::new();
        for (_k, e, t) in view.actions() {
            if t.iter().any(|g| remove.contains(g)) {
                let list = t
                    .iter()
                    .filter(|g| remove.contains(g) || view.has(g))
                    .map(|g| if remove.contains(g) { ANDROID.to_string() } else { g.clone() })
                    .collect();
                set_target(&mut targets, e, list);
            }
        }
        let flash = view.flash_actions();
        if flash.is_empty() {
            return fail("no volume-up flash-mode action in the BCD: refusing to change it");
        }
        let opens_flash = |elem: u32| flash.iter().any(|(_, e, _)| *e == elem);
        let hit = actions.iter().find(|(k, _)| *k == KEY_VOLDOWN).map(|(_, e)| *e);
        if opts.android_only {
            // Only Android left: volume down must not start Reset My Phone
            // (resetphone.efi, a Windows tool) by mistake. It starts Android.
            if let Some(elem) = hit.filter(|e| !opens_flash(*e)) {
                set_target(&mut targets, elem, vec![ANDROID.to_string()]);
            }
        } else if opts.voldown {
            let other = if default == ANDROID { windows.clone() } else { Some(ANDROID.to_string()) };
            let elem = match hit {
                Some(elem) => {
                    if opens_flash(elem) {
                        return fail("that key opens flash mode: not reassigning it");
                    }
                    elem
                }
                None => {
                    let Some(elem) = (0x5400_0001..0x5400_0010).find(|e| !actions.iter().any(|(_, used)| used == e)) else {
                        return fail("no free element for a new key action");
                    };
                    actions.push((KEY_VOLDOWN, elem));
                    elem
                }
            };
            if let Some(other) = other {
                set_target(&mut targets, elem, vec![other]);
            }
        }
        Ok(Plan {
            opts: opts.clone(),
            template,
            template_kind,
            device,
            otype,
            windows,
            remove,
            orphans,
            order,
            default,
            timeout: opts.timeout,
            targets,
            flash,
            actions,
        })
    }

    pub fn resolve(&self, android_guid: &str, items: &[String]) -> Vec<String> {
        items.iter().map(|g| if g == ANDROID { android_guid.to_string() } else { g.clone() }).collect()
    }

    fn default_for(&self, android_guid: &str) -> String {
        if self.default == ANDROID {
            android_guid.to_string()
        } else {
            self.default.clone()
        }
    }
}

/// Checks the written BCD against the plan. Returns (android guid, errors).
pub fn verify(before: &BcdView, after: &BcdView, plan: &Plan) -> (Option<String>, Vec<String>) {
    let mut errors = Vec::new();
    let cands = after.bootshim_entries();
    if cands.len() != 1 {
        return (None, vec![format!("expected one BootShim entry, found {}", cands.len())]);
    }
    let g = cands[0].clone();
    let els = after.els(&g);
    if after.path(&g) != BOOTSHIM_PATH {
        errors.push(format!("BootShim entry path is {}", quoted(&after.path(&g))));
    }
    if after.desc(&g) != ANDROID_DESC {
        errors.push(format!("BootShim entry description is {}", quoted(&after.desc(&g))));
    }
    if els.get(E_DEVICE).map(|v| &v.1) != Some(&plan.device.1) {
        errors.push("BootShim entry device differs from the EFIESP template entry".into());
    }
    for e in [E_NOINTEGRITY, E_TESTSIGN] {
        if els.get(e).and_then(|v| v.1.first()) != Some(&1) {
            errors.push(format!("element {e} is not enabled"));
        }
    }
    let extra: Vec<&str> = els.keys().map(String::as_str).filter(|e| !ANDROID_ELEMENTS.contains(e)).collect();
    if !extra.is_empty() {
        errors.push(format!("unexpected elements on the BootShim entry: {}", extra.join(", ")));
    }
    if after.object(&g).and_then(|o| o.otype) != plan.otype {
        errors.push("BootShim entry type differs from the template".into());
    }
    let want_order = plan.resolve(&g, &plan.order);
    if after.order() != want_order {
        errors.push(format!("display order {} != {}", list_text(&after.order()), list_text(&want_order)));
    }
    let want_default = plan.default_for(&g);
    if after.default() != want_default {
        errors.push(format!("default {} != {want_default}", after.default()));
    }
    if after.timeout() != Some(plan.timeout) {
        let got = after.timeout().map(|t| t.to_string()).unwrap_or_else(|| "None".into());
        errors.push(format!("timeout {got} != {}", plan.timeout));
    }
    // every object except bootmgr and the replaced/new entry must be untouched
    for (o, data) in &before.objects {
        if o == BOOTMGR || plan.remove.contains(o) {
            continue;
        }
        match after.object(o) {
            None => errors.push(format!("object {o} disappeared")),
            Some(now) if now.elements != data.elements || now.otype != data.otype => {
                errors.push(format!("object {o} ({}) was changed", before.label(o)))
            }
            Some(_) => {}
        }
    }
    for o in &plan.remove {
        if *o != g && after.has(o) {
            errors.push(format!("old BootShim entry {o} still present"));
        }
    }
    let mut new_objs: Vec<&str> = after.ids().filter(|o| !before.has(o) && *o != g).collect();
    new_objs.sort_unstable();
    if !new_objs.is_empty() {
        errors.push(format!("unexpected new objects: {}", new_objs.join(", ")));
    }
    // key actions
    let after_actions = after.actions();
    let targets_of = |key: Option<u32>, elem: u32| {
        after_actions.iter().rev().find(|(k, e, _)| *e == elem && key.is_none_or(|key| key == *k)).map(|(_, _, t)| t)
    };
    for (k, e, t) in &plan.flash {
        if targets_of(Some(*k), *e) != Some(t) {
            errors.push("the flash-mode (volume up) action changed".into());
        }
    }
    if after_actions.iter().map(|(k, e, _)| (*k, *e)).collect::<Vec<_>>() != plan.actions {
        errors.push("key action list differs from the plan".into());
    }
    for (e, t) in &plan.targets {
        let want = plan.resolve(&g, t);
        let got = after_actions.iter().find(|(_, e2, _)| e2 == e).map(|(_, _, t)| t);
        if got != Some(&want) {
            errors.push(format!("key action 0x{e:08x} does not point to {}", list_text(&want)));
        }
    }
    (Some(g), errors)
}

// ---------------------------------------------------------------------------
// writers
// ---------------------------------------------------------------------------

/// The built-in writer: the steps of kit/scripts/bcd-bootshim.py on a copy of the BCD.
pub fn write_builtin(src: &Path, dst: &Path, plan: &Plan) -> Result<(), BcdError> {
    let data = std::fs::read(src).map_err(|e| BcdError(format!("{}: {e}", src.display())))?;
    let out = write_hive(data, plan, None)?;
    std::fs::write(dst, out).map_err(|e| BcdError(format!("{}: {e}", dst.display())))
}

/// The changed hive from the bytes of the phone's BCD. `fixed_time` stamps every change with one time.
pub fn write_hive(data: Vec<u8>, plan: &Plan, fixed_time: Option<u64>) -> Result<Vec<u8>, BcdError> {
    let mut h = regfw::Hive::new(data)?;
    h.fixed_time = fixed_time;
    let Some(objects) = h.node_get_child(h.root(), "Objects")? else { return fail("no Objects key: not a BCD") };

    fn obj(h: &regfw::Hive, objects: u32, g: &str) -> Result<Option<u32>, HiveError> {
        for n in h.node_children(objects)? {
            if h.node_name(n)?.to_lowercase() == g.to_lowercase() {
                return Ok(Some(n));
            }
        }
        Ok(None)
    }

    fn set_el(h: &mut regfw::Hive, objects: u32, g: &str, etype: &str, t: u32, value: &[u8]) -> Result<(), BcdError> {
        let Some(o) = obj(h, objects, g)? else { return fail(format!("object {g} is not in the BCD")) };
        let el = match h.node_get_child(o, "Elements")? {
            Some(el) => el,
            None => h.node_add_child(o, "Elements")?,
        };
        let n = match h.node_get_child(el, etype)? {
            Some(n) => n,
            None => h.node_add_child(el, etype)?,
        };
        Ok(h.node_set_value(n, "Element", t, value)?)
    }

    for g in plan.remove.iter().map(String::as_str).chain([ANDROID_FIXED]) {
        if let Some(o) = obj(&h, objects, g)? {
            h.node_delete_child(o)?;
        }
    }
    let Some(otype) = plan.otype else { return fail("the template entry has no type") };
    let o = h.node_add_child(objects, ANDROID_FIXED)?;
    let d = h.node_add_child(o, "Description")?;
    h.node_set_value(d, "Type", REG_DWORD, &otype.to_le_bytes())?;
    h.node_add_child(o, "Elements")?;
    let g = ANDROID_FIXED;
    set_el(&mut h, objects, g, E_DEVICE, plan.device.0, &plan.device.1)?;
    set_el(&mut h, objects, g, E_PATH, REG_SZ, &sz(BOOTSHIM_PATH))?;
    set_el(&mut h, objects, g, E_DESC, REG_SZ, &sz(ANDROID_DESC))?;
    set_el(&mut h, objects, g, E_NOINTEGRITY, REG_BINARY, &[1])?;
    set_el(&mut h, objects, g, E_TESTSIGN, REG_BINARY, &[1])?;
    set_el(&mut h, objects, BOOTMGR, E_ORDER, REG_MULTI_SZ, &multi_sz(&plan.resolve(g, &plan.order)))?;
    set_el(&mut h, objects, BOOTMGR, E_DEFAULT, REG_SZ, &sz(&plan.default_for(g)))?;
    set_el(&mut h, objects, BOOTMGR, E_TIMEOUT, REG_BINARY, &plan.timeout.to_le_bytes())?;
    if !plan.targets.is_empty() {
        for (e, t) in &plan.targets {
            set_el(&mut h, objects, BOOTMGR, &format!("{e:08x}"), REG_MULTI_SZ, &multi_sz(&plan.resolve(g, t)))?;
        }
        set_el(&mut h, objects, BOOTMGR, E_CUSTOM_LIST, REG_BINARY, &pack_actions(&plan.actions))?;
        set_el(&mut h, objects, BOOTMGR, E_CUSTOM_FIRST, REG_BINARY, &[1])?;
    }
    Ok(h.finish().to_vec())
}

/// The ids (`{…}` GUIDs) in a text, in the order they appear.
pub fn guids_in(text: &str) -> Vec<String> {
    let bytes = text.as_bytes();
    let groups = [8usize, 4, 4, 4, 12];
    let mut out = Vec::new();
    let mut at = 0;
    while at + 38 <= bytes.len() {
        let c = &bytes[at..at + 38];
        let mut pos = 1;
        let mut good = c[0] == b'{' && c[37] == b'}';
        for (i, len) in groups.iter().enumerate() {
            good = good && c[pos..pos + len].iter().all(u8::is_ascii_hexdigit) && (i == 4 || c[pos + len] == b'-');
            pos += len + 1;
        }
        if good {
            out.push(text[at..at + 38].to_string());
            at += 38;
        } else {
            at += 1;
        }
    }
    out
}

/// bcdedit arguments after /copy, for an entry already copied to android_guid.
pub fn bcdedit_commands(plan: &Plan, android_guid: &str) -> Vec<Vec<String>> {
    let g = android_guid;
    let own = |items: &[&str]| items.iter().map(|s| s.to_string()).collect::<Vec<String>>();
    let mut cmds = vec![
        own(&["/set", g, "path", BOOTSHIM_PATH]),
        own(&["/set", g, "description", ANDROID_DESC]),
        own(&["/set", g, "nointegritychecks", "on"]),
        own(&["/set", g, "testsigning", "on"]),
        [own(&["/displayorder"]), plan.resolve(g, &plan.order)].concat(),
        own(&["/default", &plan.default_for(g)]),
        own(&["/timeout", &plan.timeout.to_string()]),
    ];
    if !plan.targets.is_empty() {
        let mut ints = Vec::new();
        for (k, e) in &plan.actions {
            ints.push(format!("0x{:x}", (0x0001_0000u64 << 32) | *k as u64));
            ints.push(format!("0x{e:x}"));
        }
        cmds.push([own(&["/set", "{bootmgr}", "customactions"]), ints].concat());
        for (e, t) in &plan.targets {
            cmds.push([own(&["/set", "{bootmgr}", &format!("custom:{e:08x}")]), plan.resolve(g, t)].concat());
        }
        cmds.push(own(&["/set", "{bootmgr}", "processcustomactionsfirst", "yes"]));
    }
    cmds
}

/// Windows writer: Microsoft's bcdedit on a local copy of the phone's BCD.
///
/// `run` gets the arguments (starting with `/store <dst>`) and gives the exit code and the output.
pub fn write_bcdedit(
    src: &Path,
    dst: &Path,
    plan: &Plan,
    run: &mut dyn FnMut(&[String]) -> (i32, String),
    mut log: Option<&mut dyn FnMut(&str)>,
) -> Result<String, BcdError> {
    std::fs::copy(src, dst).map_err(|e| BcdError(format!("{}: {e}", dst.display())))?;
    let mut bcd = |args: &[String]| -> Result<String, BcdError> {
        let mut full = vec!["/store".to_string(), dst.display().to_string()];
        full.extend_from_slice(args);
        let (rc, out) = run(&full);
        if let Some(log) = log.as_mut() {
            log(&format!("bcdedit {}\n{out}", args.join(" ")));
        }
        if rc != 0 {
            return fail(format!("bcdedit {} failed:\n{}", args.join(" "), out.trim()));
        }
        Ok(out)
    };
    let own = |items: &[&str]| items.iter().map(|s| s.to_string()).collect::<Vec<String>>();
    for g in &plan.remove {
        bcd(&own(&["/delete", g, "/cleanup"]))?;
    }
    let out = bcd(&own(&["/copy", &plan.template, "/d", ANDROID_DESC]))?;
    let found: Vec<String> = guids_in(&out).iter().map(|m| m.to_lowercase()).filter(|m| *m != plan.template.to_lowercase()).collect();
    let Some(g) = found.last().cloned() else { return fail(format!("bcdedit /copy did not print the new entry id:\n{out}")) };
    // drop elements the template has and the BootShim entry must not carry
    let view = BcdView::open(dst)?;
    for e in view.els(&g).keys().filter(|e| !ANDROID_ELEMENTS.contains(&e.as_str())) {
        bcd(&own(&["/deletevalue", &g, &format!("custom:{e}")]))?;
    }
    for c in bcdedit_commands(plan, &g) {
        bcd(&c)?;
    }
    Ok(g)
}

// ---------------------------------------------------------------------------
// a BCD for tests
// ---------------------------------------------------------------------------

/// Ids of the entries of [`sample_bcd`].
#[doc(hidden)]
pub mod sample {
    pub const WINLOAD: &str = "{7619dcc9-fafe-11d9-b411-000476eba25f}";
    pub const RESETPHONE: &str = "{bd8951c4-eabd-4c6f-aafb-4ddb4eb0469b}";
    pub const FFULOADER: &str = "{a5935ff2-32ba-4617-bf36-5ac314b3f9bf}";
    pub const GONE: &str = "{0ff5f24a-3785-4aeb-b8fe-4226215b88c4}";
    /// The EFIESP device element of the made-up phone.
    pub const DEVICE: [u8; 88] = {
        let mut d = [0u8; 88];
        d[16] = 6;
        d[24] = 0x48;
        d[32] = 0xC1;
        d[33] = 0x2A;
        d[87] = 0x15;
        d
    };
}

/// A BCD shaped like the one of a Lumia with Windows Phone 8.1: the boot manager, the
/// Windows loader (default), Reset My Phone on volume down and flash mode on volume up.
/// With `old_bootshim`, also a BootShim entry left by an earlier install.
#[doc(hidden)]
pub fn sample_bcd(old_bootshim: bool) -> Vec<u8> {
    use sample::*;
    let app = 0x1020_0003u32;
    let mut h = regfw::Hive::new(regfw::empty_hive("NewStoreRoot")).unwrap();
    h.fixed_time = Some(0x01D0_0000_0000_0000);
    let root = h.root();
    let desc = h.node_add_child(root, "Description").unwrap();
    h.node_set_value(desc, "KeyName", REG_SZ, &sz("BCD00000000")).unwrap();
    let objects = h.node_add_child(root, "Objects").unwrap();
    let mut add = |id: &str, otype: u32, elements: &[(&str, u32, Vec<u8>)]| {
        let o = h.node_add_child(objects, id).unwrap();
        let d = h.node_add_child(o, "Description").unwrap();
        h.node_set_value(d, "Type", REG_DWORD, &otype.to_le_bytes()).unwrap();
        let els = h.node_add_child(o, "Elements").unwrap();
        for (etype, t, value) in elements {
            let n = h.node_add_child(els, etype).unwrap();
            h.node_set_value(n, "Element", *t, value).unwrap();
        }
    };
    let entry = |path: &str, desc: &str| {
        vec![
            (E_DEVICE, REG_BINARY, DEVICE.to_vec()),
            (E_PATH, REG_SZ, sz(path)),
            (E_DESC, REG_SZ, sz(desc)),
            ("250000c2", REG_BINARY, vec![1, 0, 0, 0, 0, 0, 0, 0]),
        ]
    };
    let old = "{11111111-2222-3333-4444-555555555555}";
    let mut order = vec![WINLOAD, GONE];
    let mut voldown = vec![RESETPHONE];
    if old_bootshim {
        order.insert(0, old);
        voldown = vec![old];
    }
    add(
        BOOTMGR,
        0x1010_0002,
        &[
            (E_DEVICE, REG_BINARY, DEVICE.to_vec()),
            (E_PATH, REG_SZ, sz("\\EFI\\Microsoft\\Boot\\bootmgfw.efi")),
            (E_DESC, REG_SZ, sz("Windows Boot Manager")),
            (E_ORDER, REG_MULTI_SZ, multi_sz(&order)),
            (E_DEFAULT, REG_SZ, sz(WINLOAD)),
            (E_TIMEOUT, REG_BINARY, 3u64.to_le_bytes().to_vec()),
            (E_CUSTOM_LIST, REG_BINARY, pack_actions(&[(KEY_VOLUP, 0x5400_0001), (KEY_VOLDOWN, 0x5400_0002)])),
            ("54000001", REG_MULTI_SZ, multi_sz(&[FFULOADER])),
            ("54000002", REG_MULTI_SZ, multi_sz(&voldown)),
        ],
    );
    add(WINLOAD, app, &entry("\\Windows\\System32\\winload.efi", "Windows Phone"));
    add(RESETPHONE, app, &entry("\\Windows\\System32\\boot\\resetphone.efi", "Reset My Phone"));
    add(FFULOADER, app, &entry("\\Windows\\System32\\boot\\ffuloader.efi", "FFU Loader"));
    if old_bootshim {
        add(old, app, &entry("\\EFI\\boot\\BootShim.efi", "Android"));
    }
    h.finish().to_vec()
}

#[cfg(test)]
mod tests {
    use super::sample::*;
    use super::*;

    fn opts(default_android: bool, timeout: u64, voldown: bool, android_only: bool) -> Options {
        Options { default_android, timeout, voldown, android_only }
    }

    fn change(data: &[u8], o: &Options) -> (BcdView, BcdView, Plan, Vec<u8>) {
        let before = BcdView::from_bytes(data.to_vec()).unwrap();
        let plan = Plan::new(&before, o).unwrap();
        let out = write_hive(data.to_vec(), &plan, Some(0x01DB_0000_0000_0000)).unwrap();
        assert_eq!(regfw::check_bytes(&out), Vec::<String>::new());
        let after = BcdView::from_bytes(out.clone()).unwrap();
        (before, after, plan, out)
    }

    #[test]
    fn encodings() {
        assert_eq!(sz("ab"), [b'a', 0, b'b', 0, 0, 0]);
        assert_eq!(multi_sz(&["a", "b"]), [b'a', 0, 0, 0, b'b', 0, 0, 0, 0, 0]);
        assert_eq!(parse_sz(&sz("path\\x")), "path\\x");
        assert_eq!(parse_multi_sz(&multi_sz(&["x", "yz"])), ["x", "yz"]);
        let actions = [(KEY_VOLUP, 0x5400_0001), (KEY_VOLDOWN, 0x5400_0002)];
        assert_eq!(parse_actions(&pack_actions(&actions)), actions);
        assert_eq!(pack_actions(&actions).len(), 32);
        assert_eq!(quoted("\\Windows\\x"), "'\\\\Windows\\\\x'");
        assert_eq!(list_text(&["a", "b"]), "['a', 'b']");
        assert_eq!(guids_in(&format!("The entry was copied to {WINLOAD}.\r\n{{not-a-guid}} {RESETPHONE}")), [WINLOAD, RESETPHONE]);
    }

    #[test]
    fn the_sample_is_read_like_a_phone_bcd() {
        let view = BcdView::from_bytes(sample_bcd(false)).unwrap();
        assert_eq!(view.default(), WINLOAD);
        assert_eq!(view.order(), [WINLOAD, GONE]);
        assert_eq!(view.timeout(), Some(3));
        assert_eq!(view.template(), Some((RESETPHONE.to_string(), "resetphone.efi")));
        assert_eq!(view.windows().as_deref(), Some(WINLOAD));
        assert_eq!(view.label(WINLOAD), "Windows Phone (winload.efi)");
        assert_eq!(view.label(BOOTMGR), "bootmgr");
        assert_eq!(view.label("{00000000-0000-0000-0000-000000000000}"), "? (-)");
        assert_eq!(view.flash_actions(), [(KEY_VOLUP, 0x5400_0001, vec![FFULOADER.to_string()])]);
        assert_eq!(
            view.summary(),
            [
                "* Windows Phone (winload.efi)",
                "  ? (-)",
                "  timeout 3s",
                "  [volup] -> FFU Loader (ffuloader.efi)",
                "  [voldown] -> Reset My Phone (resetphone.efi)"
            ]
        );
    }

    #[test]
    fn android_by_default() {
        let (before, after, plan, _) = change(&sample_bcd(false), &Options::default());
        assert_eq!(plan.orphans, [GONE]);
        assert_eq!(plan.order, [ANDROID, WINLOAD]);
        assert!(plan.targets.is_empty());
        let (g, errors) = verify(&before, &after, &plan);
        assert_eq!(errors, Vec::<String>::new());
        assert_eq!(g.as_deref(), Some(ANDROID_FIXED));
        assert_eq!(after.default(), ANDROID_FIXED);
        assert_eq!(after.order(), [ANDROID_FIXED, WINLOAD]);
        assert_eq!(after.timeout(), Some(0));
        assert_eq!(after.path(ANDROID_FIXED), BOOTSHIM_PATH);
        assert_eq!(after.els(ANDROID_FIXED)[E_DEVICE].1, DEVICE);
        assert_eq!(after.flash_actions(), before.flash_actions());
    }

    #[test]
    fn windows_by_default_and_android_on_volume_down() {
        let (before, after, plan, _) = change(&sample_bcd(false), &opts(false, 5, true, false));
        assert_eq!(plan.order, [WINLOAD, ANDROID]);
        assert_eq!(plan.default, WINLOAD);
        assert_eq!(plan.targets, [(0x5400_0002, vec![ANDROID.to_string()])]);
        assert_eq!(verify(&before, &after, &plan).1, Vec::<String>::new());
        assert_eq!(after.actions()[1], (KEY_VOLDOWN, 0x5400_0002, vec![ANDROID_FIXED.to_string()]));
        assert_eq!(after.timeout(), Some(5));
        assert_eq!(after.els(BOOTMGR)[E_CUSTOM_FIRST].1, [1]);
    }

    #[test]
    fn android_only_takes_volume_down_from_reset_my_phone() {
        let (before, after, plan, _) = change(&sample_bcd(false), &opts(true, 0, false, true));
        assert_eq!(plan.order, [ANDROID]);
        assert_eq!(verify(&before, &after, &plan).1, Vec::<String>::new());
        assert_eq!(after.order(), [ANDROID_FIXED]);
        assert_eq!(after.actions()[1].2, [ANDROID_FIXED]);
        assert_eq!(after.actions()[0].2, [FFULOADER]);
    }

    #[test]
    fn an_old_bootshim_entry_is_replaced_and_the_change_can_be_repeated() {
        let (before, after, plan, out) = change(&sample_bcd(true), &opts(true, 0, true, false));
        assert_eq!(plan.remove.len(), 1);
        assert_eq!(verify(&before, &after, &plan).1, Vec::<String>::new());
        assert_eq!(after.bootshim_entries(), [ANDROID_FIXED]);
        // Volume down pointed to the old entry: it now starts Windows, the system that is not the default.
        assert_eq!(after.actions()[1].2, [WINLOAD]);

        let (before2, after2, plan2, _) = change(&out, &Options::default());
        assert_eq!(plan2.remove, [ANDROID_FIXED]);
        assert_eq!(verify(&before2, &after2, &plan2).1, Vec::<String>::new());
    }

    #[test]
    fn verify_notices_what_differs_from_the_plan() {
        let (before, _, plan, out) = change(&sample_bcd(false), &Options::default());
        // The same hive with another timeout and a changed Windows entry.
        let mut h = regfw::Hive::new(out).unwrap();
        let objects = h.node_get_child(h.root(), "Objects").unwrap().unwrap();
        let path = |h: &regfw::Hive, id: &str, element: &str| {
            let o = h.node_get_child(objects, id).unwrap().unwrap();
            let els = h.node_get_child(o, "Elements").unwrap().unwrap();
            h.node_get_child(els, element).unwrap().unwrap()
        };
        let timeout = path(&h, BOOTMGR, E_TIMEOUT);
        h.node_set_value(timeout, "Element", REG_BINARY, &9u64.to_le_bytes()).unwrap();
        let desc = path(&h, WINLOAD, E_DESC);
        h.node_set_value(desc, "Element", REG_SZ, &sz("Changed")).unwrap();
        let flash = path(&h, BOOTMGR, "54000001");
        h.node_set_value(flash, "Element", REG_MULTI_SZ, &multi_sz(&[WINLOAD])).unwrap();
        let after = BcdView::from_bytes(h.finish().to_vec()).unwrap();
        let (_, errors) = verify(&before, &after, &plan);
        assert_eq!(
            errors,
            [
                "timeout 9 != 0".to_string(),
                format!("object {WINLOAD} (Windows Phone (winload.efi)) was changed"),
                "the flash-mode (volume up) action changed".to_string(),
            ]
        );
        let untouched = BcdView::from_bytes(sample_bcd(false)).unwrap();
        assert_eq!(verify(&before, &untouched, &plan), (None, vec!["expected one BootShim entry, found 0".to_string()]));
    }

    #[test]
    fn a_bcd_without_flash_mode_or_template_is_refused() {
        let mut h = regfw::Hive::new(sample_bcd(false)).unwrap();
        let objects = h.node_get_child(h.root(), "Objects").unwrap().unwrap();
        let ffu = h.node_get_child(objects, FFULOADER).unwrap().unwrap();
        h.node_delete_child(ffu).unwrap();
        let view = BcdView::from_bytes(h.finish().to_vec()).unwrap();
        assert_eq!(
            Plan::new(&view, &Options::default()).unwrap_err().0,
            "no volume-up flash-mode action in the BCD: refusing to change it"
        );
        let reset = h.node_get_child(objects, RESETPHONE).unwrap().unwrap();
        h.node_delete_child(reset).unwrap();
        let view = BcdView::from_bytes(h.finish().to_vec()).unwrap();
        assert_eq!(
            Plan::new(&view, &Options::default()).unwrap_err().0,
            "no resetphone/Mobile Startup entry to copy the EFIESP device from"
        );
        assert_eq!(BcdView::from_bytes(regfw::empty_hive("x")).unwrap_err().0, "no Objects key: not a BCD");
    }

    #[test]
    fn bcdedit_gets_the_same_plan() {
        let before = BcdView::from_bytes(sample_bcd(false)).unwrap();
        let plan = Plan::new(&before, &opts(false, 5, true, false)).unwrap();
        let cmds = bcdedit_commands(&plan, "{new}");
        assert_eq!(cmds[4], ["/displayorder", WINLOAD, "{new}"]);
        assert_eq!(cmds[5], ["/default", WINLOAD]);
        assert_eq!(cmds[6], ["/timeout", "5"]);
        assert_eq!(cmds[7], ["/set", "{bootmgr}", "customactions", "0x1000048000001", "0x54000001", "0x1000050000001", "0x54000002"]);
        assert_eq!(cmds[8], ["/set", "{bootmgr}", "custom:54000002", "{new}"]);
        assert_eq!(cmds[9], ["/set", "{bootmgr}", "processcustomactionsfirst", "yes"]);
        assert_eq!(plan.opts.to_json()["windows_key"], "voldown");
    }
}
