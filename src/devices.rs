//! The phones the installer knows, one profile each.
//!
//! Everything that differs between the MSM8974 Lumias lives here: names, model codes,
//! ROM and TWRP files, the payload folder with lk1st and test kernels, what is ready.
//! The rest of the installer (BCD, phase 2 layout, provisioning, TWRP over adb) is the
//! same on every phone: same Windows Phone 8.1 boot manager, same Spec B partition set.
//!
//! How the installer knows which phone is connected:
//!   - mass storage: TYPE in DPP Nokia/product.dat (for example "TYPE:RM-937");
//!   - TWRP or Android: ro.product.device (the codename);
//!   - otherwise the profile chosen at start (--device, or the one saved for that phone).
//!
//! A phone that reports another model than the chosen profile stops the task.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};

/// `--allow-untested`: this run also offers the modes that are still locked for the phone, for
/// the testers who take them through their first run. One switch for the program, as the language is.
static ALLOW_UNTESTED: AtomicBool = AtomicBool::new(false);

pub fn allow_untested(on: bool) {
    ALLOW_UNTESTED.store(on, Ordering::Relaxed);
}

pub fn untested_allowed() -> bool {
    ALLOW_UNTESTED.load(Ordering::Relaxed)
}

/// The install modes a phone can be ready for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ready {
    pub full: bool,
    pub clean: bool,
    pub update: bool,
}

impl Ready {
    pub fn get(&self, mode: &str) -> bool {
        match mode {
            "full" => self.full,
            "clean" => self.clean,
            "update" => self.update,
            _ => false,
        }
    }
}

#[derive(Debug, PartialEq)]
pub struct Device {
    pub codename: &'static str,
    /// "Lumia 1520"
    pub name: &'static str,
    /// RM codes confirmed for this codename.
    pub models: &'static [&'static str],
    pub unverified_models: &'static [&'static str],
    pub ready: Ready,
    pub rom_releases: &'static str,
    pub twrp_name: &'static str,
    pub twrp_page: &'static str,
    pub twrp_url: &'static str,
    /// (it, en) shown next to the device choice.
    pub notes: (&'static str, &'static str),
}

impl Device {
    pub fn title(&self) -> String {
        format!("{} ({})", self.name, self.codename)
    }

    /// The folder under `payload/`.
    pub fn payload(&self) -> &'static str {
        self.codename
    }

    /// `lineage-*-<codename>.zip`
    pub fn rom_glob(&self) -> String {
        format!("lineage-*-{}.zip", self.codename)
    }

    /// True when a file name is a ROM zip for this phone (`lineage-<version>-…-<codename>.zip`,
    /// for a version in ROM_VERSIONS).
    pub fn rom_file(&self, name: &str) -> bool {
        let tail = format!("-{}.zip", self.codename);
        ROM_VERSIONS.iter().any(|version| {
            let head = format!("lineage-{version}-");
            name.starts_with(&head) && name.ends_with(&tail) && name.len() >= head.len() + tail.len()
        })
    }

    /// The names a ROM zip may ask for in its device check.
    pub fn rom_devices(&self) -> Vec<&'static str> {
        let mut out = vec![self.codename];
        out.extend(self.all_models());
        out
    }

    pub fn all_models(&self) -> Vec<&'static str> {
        self.models.iter().chain(self.unverified_models).copied().collect()
    }

    pub fn matches_model(&self, model: &str) -> bool {
        let model = normalize_model(model);
        self.all_models().iter().any(|m| *m == model)
    }

    /// True when a file name looks like a TWRP image for this phone (`twrp-…-<codename>.img`).
    pub fn twrp_file(&self, name: &str) -> bool {
        let n = name.to_lowercase();
        let mark = |c: Option<char>| matches!(c, Some('-' | '_' | '.'));
        let named = n
            .match_indices(self.codename)
            .any(|(at, found)| mark(n[..at].chars().next_back()) && mark(n[at + found.len()..].chars().next()));
        n.starts_with("twrp") && n.ends_with(".img") && named
    }

    pub fn note(&self) -> &'static str {
        L!(self.notes.0, self.notes.1)
    }
}

pub static BANDIT: Device = Device {
    codename: "bandit",
    name: "Lumia 1520",
    models: &["RM-937", "RM-938", "RM-939", "RM-940"],
    unverified_models: &[],
    ready: Ready { full: true, clean: true, update: true },
    rom_releases: "https://github.com/lumia-msm8974/android_device_nokia_bandit/releases",
    twrp_name: "twrp-3.7.0_9-2-bandit.img",
    twrp_page: "https://github.com/lumia-msm8974/android_device_nokia_bandit/releases/tag/twrp-bandit-20261212",
    twrp_url:
        "https://github.com/lumia-msm8974/android_device_nokia_bandit/releases/download/twrp-bandit-20261212/twrp-3.7.0_9-2-bandit.img",
    notes: ("", ""),
};

// Lumia 930: RM-1045. RM-1087 is listed as a 930 by one source only. The Lumia Icon
// (929, RM-927) shares the codename but has its own Windows firmware set (VANQUISH),
// so it is not accepted.
pub static MARTINI: Device = Device {
    codename: "martini",
    name: "Lumia 930",
    models: &["RM-1045"],
    unverified_models: &["RM-1087"],
    // Full stays locked: it starts from mass storage (WPinternals) and has not run end to end on a
    // 930. Clean and Update follow phase 2 (advanced tools) on a phone whose boot chain is in place.
    ready: Ready { full: false, clean: true, update: true },
    rom_releases: "https://github.com/lumia-msm8974/android_device_nokia_martini/releases",
    // Built from android_device_nokia_martini branch twrp-9.0 (ad8b259), used on an RM-1045 for
    // every install step. Pinned in checksums.sha256.
    twrp_name: "twrp-3.7.0_9-2-martini.img",
    twrp_page: "https://github.com/lumia-msm8974/android_device_nokia_martini/releases/tag/twrp-martini-20261212",
    twrp_url:
        "https://github.com/lumia-msm8974/android_device_nokia_martini/releases/download/twrp-martini-20261212/twrp-3.7.0_9-2-martini.img",
    notes: (
        "Build di prova: ogni passo è stato eseguito su un RM-1045. Dopo la catena di avvio si fa la fase 2 dagli \
         strumenti avanzati, poi la modalità Pulita; la Completa resta bloccata finché non gira per intero su un 930.",
        "Test builds: every step has run on an RM-1045. After the boot chain, run phase 2 from the advanced tools, \
         then the Clean mode; Full stays locked until it has run end to end on a 930.",
    ),
};

pub static DEVICES: [&Device; 2] = [&BANDIT, &MARTINI];
pub const DEFAULT: &str = "bandit";

/// The LineageOS versions a ROM zip in `rom/` may be of (android::RELEASES says what goes with each).
pub const ROM_VERSIONS: [&str; 2] = ["18.1", "23.2"];

/// 'rm-1045', 'RM1045', ' RM-1045 ' -> 'RM-1045'.
pub fn normalize_model(model: &str) -> String {
    let trimmed = model.trim();
    let upper = trimmed.to_uppercase();
    if let Some(rest) = upper.strip_prefix("RM") {
        let digits = rest.strip_prefix('-').unwrap_or(rest);
        if (3..=4).contains(&digits.len()) && digits.bytes().all(|b| b.is_ascii_digit()) {
            return format!("RM-{digits}");
        }
    }
    upper
}

/// The profile for an RM code, or None (also for the Lumia Icon RM-927).
pub fn by_model(model: &str) -> Option<&'static Device> {
    DEVICES.iter().copied().find(|d| d.matches_model(model))
}

/// {'TYPE': 'RM-937', …} from DPP Nokia/product.dat (KEY:VALUE lines).
pub fn parse_product_dat(text: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for line in text.split(['\n', '\r']) {
        if let Some((k, v)) = line.split_once(':') {
            out.insert(k.trim().to_uppercase(), v.trim().to_string());
        }
    }
    out
}

pub fn get(codename: &str) -> Option<&'static Device> {
    DEVICES.iter().copied().find(|d| d.codename == codename)
}

/// The profile for a codename the installer itself stored or checked.
pub fn must(codename: &str) -> &'static Device {
    get(codename).unwrap_or(&BANDIT)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn models_are_normalised() {
        assert_eq!(normalize_model("rm-1045"), "RM-1045");
        assert_eq!(normalize_model("RM1045"), "RM-1045");
        assert_eq!(normalize_model(" RM-937 "), "RM-937");
        assert_eq!(normalize_model("rm-12"), "RM-12");
        assert_eq!(normalize_model("  foo "), "FOO");
        assert_eq!(normalize_model(""), "");
    }

    #[test]
    fn profiles_by_model() {
        assert_eq!(by_model("RM-937").unwrap().codename, "bandit");
        assert_eq!(by_model("rm940").unwrap().codename, "bandit");
        assert_eq!(by_model("RM-1045").unwrap().codename, "martini");
        assert_eq!(by_model("RM-1087").unwrap().codename, "martini");
        assert!(by_model("RM-927").is_none(), "the Lumia Icon is not accepted");
        assert!(by_model("").is_none());
        assert!(!MARTINI.ready.get("full") && MARTINI.ready.get("clean") && BANDIT.ready.get("full"));
    }

    #[test]
    fn twrp_and_rom_file_names() {
        assert!(BANDIT.twrp_file("twrp-3.7.0_9-2-bandit.img"));
        assert!(BANDIT.twrp_file("TWRP_bandit_test.IMG"));
        assert!(!BANDIT.twrp_file("twrp-3.7.0_9-2-martini.img"));
        assert!(!BANDIT.twrp_file("twrp-banditx.img"));
        assert!(!BANDIT.twrp_file("recovery-bandit-.img"));
        assert!(BANDIT.twrp_file(BANDIT.twrp_name) && MARTINI.twrp_file(MARTINI.twrp_name));
        assert!(BANDIT.rom_file("lineage-18.1-20261101-UNOFFICIAL-bandit.zip"));
        assert!(!BANDIT.rom_file("lineage-18.1-20261101-UNOFFICIAL-martini.zip"));
        assert!(!BANDIT.rom_file("lineage-19.1-x-bandit.zip"));
        assert!(MARTINI.rom_file("lineage-23.2-20261216-UNOFFICIAL-martini.zip"));
        assert!(!MARTINI.rom_file("lineage-23.2-martini.zip") && !MARTINI.rom_file("lineage-23.2-20261216-UNOFFICIAL-bandit.zip"));
        assert_eq!(MARTINI.rom_devices(), vec!["martini", "RM-1045", "RM-1087"]);
    }

    #[test]
    fn product_dat_is_parsed() {
        let p = parse_product_dat("TYPE:RM-937\r\nCTR: 059T2F2\r\nno colon\r\nhwid : 1002\n");
        assert_eq!(p["TYPE"], "RM-937");
        assert_eq!(p["CTR"], "059T2F2");
        assert_eq!(p["HWID"], "1002");
        assert_eq!(p.len(), 3);
    }
}
