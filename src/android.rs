//! The Android side of the install: ROM and TWRP files, lk1st fastboot, TWRP over adb, sideload.
//!
//! Flow used by the Clean and Update modes and by the end of the Full mode, as in the
//! Lumia 950 XL installer:
//!
//! ```text
//!   phone in Android (adb) or in lk1st (fastboot)
//!     -> adb reboot bootloader            lk1st fastboot
//!     -> fastboot boot <TWRP>             TWRP in RAM, never flashed
//!     -> adb in "recovery" state          (adb runs as root in this TWRP)
//!     -> Clean: twrp format data, twrp wipe cache, twrp wipe dalvik
//!     -> twrp sideload, adb sideload <ROM zip>
//!     -> /tmp/recovery.log must say "script succeeded" / "Updater process ended with RC=0"
//!     -> boot partition = boot.img of the zip
//!     -> adb reboot
//! ```
//!
//! Every ROM, TWRP and model check uses the profile of the phone in use (devices.rs).
//!
//! Facts measured on an RM-937 with twrp-3.7.0_9-1-bandit.img:
//! - adb sideload of the ROM stops around 47% with "Total xfer: 1.00x": normal for a
//!   block-based OTA, the installer reads the result from the TWRP log;
//! - the `twrp` command line client prints "Segmentation fault" after it has run the
//!   command: results are checked in the log, never through its exit code;
//! - TWRP's MTP is not used (a libmtp client on the PC made adb lose the phone).

use std::collections::{BTreeMap, BTreeSet};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::{Duration, Instant};

use regex_lite::Regex;
use serde_json::json;
use sha2::{Digest, Sha256};

use crate::core::{io_at, wait, Choice, Error, Field, FieldKind, Result, Ui};
use crate::devices::{self, Device};
use crate::phone::Phone;
use crate::steps::{given_path, lines, tail, typed_path, Ctx, Rom};
use crate::util::{self, human_size, stamp};
use crate::{fat, gpt, images};

pub const BYNAME: &str = "/dev/block/platform/msm_sdcc.1/by-name";
pub const DISK: &str = "/dev/block/mmcblk0";
pub const ANDROID_PARTS: [&str; 8] = ["boot", "recovery", "system", "userdata", "cache", "persist", "modemst1", "modemst2"];
pub const ROM_SDK: &str = "30";
pub const CHECKSUMS: &str = "checksums.sha256";
pub const PRODUCT_DAT: &str = "Nokia/product.dat";

const SUCCESS_LINES: [&str; 2] = ["script succeeded: result was [1.000000]", "Updater process ended with RC=0"];

fn regex(pattern: &str) -> Regex {
    Regex::new(pattern).unwrap_or_else(|e| panic!("{pattern}: {e}"))
}

static FAILURE_RE: LazyLock<Regex> = LazyLock::new(|| {
    regex(r"script aborted|Updater process ended with ERROR|Error installing zip|Updater process ended with signal|Installation aborted")
});
static TWRP_ERROR_RE: LazyLock<Regex> = LazyLock::new(|| {
    regex(r"(?im)^.*(unable to (wipe|format|mount)|failed to (wipe|format)|format_data_err|wipe_err|does not appear to be running).*$")
});
static SHOW_LOG_RE: LazyLock<Regex> = LazyLock::new(|| {
    regex(
        r"(?i)script succeeded|script aborted|Updater process ended|Install took|E[0-9]{4}:|Error installing zip|Formatting|Wiping|wipe|format",
    )
});

const CHUNK: usize = 4 * 1024 * 1024;

fn env_seconds(key: &str, default: f64) -> f64 {
    std::env::var(key).ok().and_then(|v| v.trim().parse().ok()).unwrap_or(default)
}

fn is_hash(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

// ---------------------------------------------------------------------------
// files: checksums, TWRP, ROM
// ---------------------------------------------------------------------------

pub fn sha256_progress(ui: &dyn Ui, path: &Path, label: &str) -> Result<String> {
    let size = std::fs::metadata(path).map_err(io_at(path))?.len();
    let mut last: Option<Instant> = None;
    let mut progress = |done: u64| {
        if last.is_none_or(|l| l.elapsed().as_secs_f64() > 0.3) || done == size {
            last = Some(Instant::now());
            ui.progress(label, done, Some(size));
        }
    };
    images::sha256_file(path, Some(&mut progress)).map_err(io_at(path))
}

/// (hash, file name or "") of a line of a sha256sum file.
fn checksum_line(line: &str) -> Option<(String, String)> {
    let line = line.trim();
    if line.len() < 64 || !line.is_char_boundary(64) || !line[..64].bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let rest = &line[64..];
    if !rest.is_empty() && !rest.starts_with(char::is_whitespace) {
        return None;
    }
    let rest = rest.trim_start();
    let name = match rest.strip_prefix('*') {
        Some(name) if !name.is_empty() && !name.starts_with(char::is_whitespace) => name,
        _ => rest,
    };
    let name = name.replace('\\', "/");
    Some((line[..64].to_lowercase(), name.rsplit('/').next().unwrap_or("").to_string()))
}

/// {file name: sha256} from checksums.sha256 next to the installer.
pub fn pinned(root: &Path) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let Ok(text) = std::fs::read_to_string(root.join(CHECKSUMS)) else { return out };
    for line in text.lines().filter(|l| !l.trim_start().starts_with('#')) {
        if let Some((hash, name)) = checksum_line(line).filter(|(_, name)| !name.is_empty()) {
            out.insert(name, hash);
        }
    }
    out
}

/// {sha256: name} of the pinned TWRP images; with a device, only those for that phone.
pub fn twrp_hashes(root: &Path, device: Option<&Device>) -> BTreeMap<String, String> {
    pinned(root)
        .into_iter()
        .filter(|(n, _)| n.to_lowercase().starts_with("twrp") && device.is_none_or(|d| d.twrp_file(n)))
        .map(|(n, h)| (h, n))
        .collect()
}

/// Fetches a file from the web into `dest`, with progress.
pub fn download(ui: &dyn Ui, url: &str, dest: &Path) -> Result<()> {
    let failed = |e: &dyn std::fmt::Display| Error::Other(format!("download {url}: {e}"));
    let part = PathBuf::from(format!("{}.part", dest.display()));
    let wait = Some(Duration::from_secs(60));
    let config = ureq::Agent::config_builder()
        .timeout_connect(wait)
        .timeout_recv_response(wait)
        .timeout_per_read(wait)
        .timeout_per_write(wait)
        .build();
    let response = ureq::Agent::new_with_config(config).get(url).call().map_err(|e| failed(&e))?;
    let total = response.body().content_length().filter(|n| *n > 0);
    let mut reader = response.into_body().into_with_config().limit(u64::MAX).reader();
    let mut out = std::fs::File::create(&part).map_err(io_at(&part))?;
    let mut buf = vec![0u8; 256 * 1024];
    let mut done = 0u64;
    loop {
        ui.check_cancel()?;
        let n = reader.read(&mut buf).map_err(|e| failed(&e))?;
        if n == 0 {
            break;
        }
        out.write_all(&buf[..n]).map_err(io_at(&part))?;
        done += n as u64;
        ui.progress("download", done, total);
    }
    drop(out);
    std::fs::rename(&part, dest).map_err(io_at(dest))?;
    Ok(())
}

/// Finds the TWRP image and checks it against checksums.sha256. Sets ctx.twrp.
pub fn resolve_twrp(ctx: &mut Ctx) -> Result<PathBuf> {
    let ui = ctx.ui.clone();
    let dev = ctx.device;
    ui.step(L!("Controllo della TWRP", "Checking TWRP"));
    let (title, twrp_name) = (dev.title(), dev.twrp_name);
    if twrp_name.is_empty() {
        abort!(
            "{}",
            Lf!(
                "Per il {title} non c'è ancora una TWRP: questa modalità non è disponibile.",
                "There is no TWRP for the {title} yet: this mode is not available."
            )
        );
    }
    let known = twrp_hashes(&ctx.root, Some(dev));
    if known.is_empty() {
        abort!(
            "{}",
            Lf!(
                "{CHECKSUMS} manca o non contiene la TWRP del {title}: il pacchetto dell'installer è incompleto.",
                "{CHECKSUMS} is missing or lists no TWRP for the {title}: the installer package is incomplete."
            )
        );
    }
    let folder = ctx.root.join("twrp");
    let folder_text = util::show(&folder);
    let path = match &ctx.opts.twrp {
        Some(given) => {
            let path = given_path(given);
            if !path.is_file() {
                let shown = util::show(&path);
                abort!("{}", Lf!("TWRP non trovata: {shown}", "TWRP not found: {shown}"));
            }
            path
        }
        None => {
            // The file with the expected name, or another image for this phone that is pinned. An older TWRP left
            // in the folder is not pinned any more: it is skipped and the current one is downloaded.
            let mut path = Some(folder.join(twrp_name)).filter(|p| p.is_file());
            if path.is_none() {
                let mut others: Vec<PathBuf> = std::fs::read_dir(&folder)
                    .into_iter()
                    .flatten()
                    .flatten()
                    .filter(|e| {
                        let name = e.file_name().to_string_lossy().into_owned();
                        name.starts_with("twrp") && name.ends_with(".img") && dev.twrp_file(&name)
                    })
                    .map(|e| e.path())
                    .collect();
                others.sort();
                for candidate in others {
                    if known.contains_key(&sha256_progress(&*ui, &candidate, "TWRP SHA-256")?) {
                        path = Some(candidate);
                        break;
                    }
                }
            }
            match path {
                Some(path) => path,
                None if dev.twrp_url.is_empty() => abort!(
                    "{}",
                    Lf!(
                        "Metti {twrp_name} nella cartella {folder_text}: per il {title} non c'è ancora una release \
                         da cui scaricarla (l'immagine è nel kit del progetto).",
                        "Put {twrp_name} in the folder {folder_text}: there is no release to download it from for the \
                         {title} yet (the image is in the project kit)."
                    )
                ),
                None => {
                    let (url, page) = (dev.twrp_url, dev.twrp_page);
                    let go = ui.confirm(
                        L!("Scaricare la TWRP?", "Download TWRP?"),
                        &Lf!(
                            "{twrp_name} (circa 20 MB) non è nella cartella twrp. Scaricarla da\n{url}?",
                            "{twrp_name} (about 20 MB) is not in the twrp folder. Download it from\n{url}?"
                        ),
                        L!("scarica", "download"),
                        Some(L!("annulla", "cancel")),
                        None,
                        false,
                    )?;
                    if !go {
                        abort!(
                            "{}",
                            Lf!(
                                "Metti {twrp_name} nella cartella {folder_text} (pagina: {page}).",
                                "Put {twrp_name} in the folder {folder_text} (page: {page})."
                            )
                        );
                    }
                    std::fs::create_dir_all(&folder).map_err(io_at(&folder))?;
                    let path = folder.join(twrp_name);
                    (ctx.download)(&*ui, url, &path)?;
                    ctx.give_back(&folder);
                    path
                }
            }
        }
    };
    let shown = util::show(&path);
    let digest = sha256_progress(&*ui, &path, "TWRP SHA-256")?;
    let Some(pinned_name) = known.get(&digest) else {
        if let Some(other) = twrp_hashes(&ctx.root, None).get(&digest) {
            abort!(
                "{}",
                Lf!(
                    "{shown} è {other}, una TWRP per un altro telefono: per il {title} serve {twrp_name}.",
                    "{shown} is {other}, a TWRP for another phone: the {title} needs {twrp_name}."
                )
            );
        }
        abort!(
            "{}",
            Lf!(
                "{shown} non è il file atteso (SHA-256 {digest}, nessuna corrispondenza in {CHECKSUMS}). \
                 Scarica di nuovo {twrp_name} dalla pagina della release.",
                "{shown} is not the expected file (SHA-256 {digest}, not listed in {CHECKSUMS}). \
                 Download {twrp_name} again from the release page."
            )
        );
    };
    if let Err(e) = images::BootImage::open(&path) {
        abort!("TWRP: {e}");
    }
    ctx.twrp = Some(path.clone());
    let name = util::base_name(&path);
    ui.ok(&Lf!("{name}: SHA-256 verificato ({pinned_name})", "{name}: SHA-256 verified ({pinned_name})"));
    Ok(path)
}

/// (hash, source file) from a SHA256SUMS next to the zip.
pub fn find_rom_checksum(path: &Path) -> Option<(String, PathBuf)> {
    let folder = path.parent().unwrap_or(Path::new(""));
    let name = util::base_name(path).to_lowercase();
    let beside = |ext: &str| PathBuf::from(format!("{}{ext}", path.display()));
    let candidates = [
        (beside(".sha256"), true),
        (beside(".sha256sum"), true),
        (folder.join("SHA256SUMS"), false),
        (folder.join("SHA256SUMS.txt"), false),
        (folder.join("sha256sums.txt"), false),
    ];
    for (candidate, per_file) in candidates {
        let Ok(data) = std::fs::read(&candidate) else { continue };
        for line in String::from_utf8_lossy(&data).lines() {
            if let Some((hash, file)) = checksum_line(line) {
                if file.to_lowercase() == name || (per_file && file.is_empty()) {
                    return Some((hash, candidate));
                }
            }
        }
    }
    None
}

fn pick_rom(ctx: &Ctx) -> Result<PathBuf> {
    let folder = ctx.root.join("rom");
    let folder_text = util::show(&folder);
    let dev = ctx.device;
    let mut zips = crate::steps::rom_zips(ctx);
    if zips.len() == 1 {
        return Ok(zips.remove(0));
    }
    if zips.len() > 1 {
        zips.reverse();
        let options: Vec<Choice> =
            zips.iter().map(|z| Choice::new(util::base_name(z), human_size(std::fs::metadata(z).map(|m| m.len()).unwrap_or(0)))).collect();
        let picked = ctx.ui.choose(
            L!("Quale ROM?", "Which ROM?"),
            &Lf!("Più zip in {folder_text}.", "More than one zip in {folder_text}."),
            &options,
        )?;
        return match picked {
            Some(i) if i < zips.len() => Ok(zips.swap_remove(i)),
            _ => Err(Error::Cancelled),
        };
    }
    let (codename, releases) = (dev.codename, dev.rom_releases);
    let r = ctx.ui.form(
        "ROM",
        &Lf!(
            "Nessuna ROM in {folder_text}. Scarica lineage-18.1-…-UNOFFICIAL-{codename}.zip e il suo SHA256SUMS da\n\
             {releases}\ne mettili in quella cartella, oppure scrivi qui il percorso dello zip.",
            "No ROM in {folder_text}. Download lineage-18.1-…-UNOFFICIAL-{codename}.zip and its SHA256SUMS from\n\
             {releases}\nand put them in that folder, or type the path of the zip here."
        ),
        &[Field::new("path", FieldKind::Text(String::new()), L!("Percorso dello zip", "Path of the zip"), "")],
        L!("avanti", "next"),
    )?;
    match r.map(|r| r.text("path")) {
        Some(text) if !text.trim().is_empty() => Ok(typed_path(&text)),
        _ => Err(Error::Abort(Lf!(
            "Nessuna ROM: mettila in {folder_text} con il suo SHA256SUMS.",
            "No ROM: put it in {folder_text} with its SHA256SUMS."
        ))),
    }
}

/// What the installer needs from inside the ROM zip.
struct ZipFacts {
    has_updater: bool,
    meta: BTreeMap<String, String>,
    /// Size and SHA-256 of boot.img.
    boot: Option<(u64, String)>,
}

fn read_rom_zip(path: &Path) -> std::result::Result<ZipFacts, String> {
    let text = |e: &dyn std::fmt::Display| e.to_string();
    let file = std::fs::File::open(path).map_err(|e| text(&e))?;
    let mut z = zip::ZipArchive::new(file).map_err(|e| text(&e))?;
    let names: BTreeSet<String> = z.file_names().map(str::to_string).collect();
    let mut facts =
        ZipFacts { has_updater: names.contains("META-INF/com/google/android/update-binary"), meta: BTreeMap::new(), boot: None };
    if names.contains("META-INF/com/android/metadata") {
        let mut data = Vec::new();
        z.by_name("META-INF/com/android/metadata").map_err(|e| text(&e))?.read_to_end(&mut data).map_err(|e| text(&e))?;
        for line in String::from_utf8_lossy(&data).lines() {
            if let Some((k, v)) = line.split_once('=') {
                facts.meta.insert(k.trim().to_string(), v.trim().to_string());
            }
        }
    }
    if names.contains("boot.img") {
        let mut boot = z.by_name("boot.img").map_err(|e| text(&e))?;
        let size = boot.size();
        let mut hasher = Sha256::new();
        let mut buf = vec![0u8; CHUNK.min(size.max(1) as usize)];
        loop {
            let n = boot.read(&mut buf).map_err(|e| text(&e))?;
            if n == 0 {
                break;
            }
            hasher.update(&buf[..n]);
        }
        facts.boot = Some((size, util::hex(&hasher.finalize())));
    }
    Ok(facts)
}

/// Finds the ROM zip, checks its SHA-256 and its contents. Sets ctx.rom.
pub fn resolve_rom(ctx: &mut Ctx) -> Result<Rom> {
    let ui = ctx.ui.clone();
    let dev = ctx.device;
    ui.step(L!("Controllo della ROM", "Checking the ROM"));
    let path = match &ctx.opts.rom {
        Some(rom) => rom.clone(),
        None => pick_rom(ctx)?,
    };
    let path = given_path(&path);
    let shown = util::show(&path);
    if !path.is_file() {
        abort!("{}", Lf!("ROM non trovata: {shown}", "ROM not found: {shown}"));
    }
    let name = util::base_name(&path);
    let mut want = ctx.opts.rom_sha256.clone().unwrap_or_default().trim().to_lowercase();
    let mut source = "--rom-sha256".to_string();
    if want.is_empty() {
        let Some((hash, file)) = find_rom_checksum(&path) else {
            abort!(
                "{}",
                Lf!(
                    "Nessun SHA-256 per {name}. Metti accanto allo zip il file SHA256SUMS della pagina di download, oppure usa --rom-sha256 <hash>.",
                    "No SHA-256 found for {name}. Put the SHA256SUMS file from the download page next to the zip, or pass --rom-sha256 <hash>."
                )
            );
        };
        (want, source) = (hash, util::show(&file));
    }
    if !is_hash(&want) {
        abort!("{}", Lf!("SHA-256 atteso non valido: {want}", "The expected SHA-256 is not a valid hash: {want}"));
    }
    let size = human_size(std::fs::metadata(&path).map_err(io_at(&path))?.len());
    ui.info(&Lf!("{name}: calcolo dello SHA-256 ({size})…", "{name}: computing SHA-256 ({size})…"));
    let digest = sha256_progress(&*ui, &path, "ROM SHA-256")?;
    if digest != want {
        abort!(
            "{}",
            Lf!(
                "Lo zip della ROM non corrisponde al suo checksum (zip {digest}, atteso {want} da {source}). \
                 Il download è danneggiato o è un altro file: scaricalo di nuovo.",
                "The ROM zip does not match its checksum (zip {digest}, expected {want} from {source}). \
                 The download is damaged or it is another file: download it again."
            )
        );
    }
    let source_name = util::base_name(Path::new(&source));
    ui.ok(&Lf!("SHA-256 corrisponde ({source_name})", "SHA-256 matches ({source_name})"));
    let facts = match read_rom_zip(&path) {
        Ok(facts) => facts,
        Err(e) => abort!("{}", Lf!("{name} non è uno zip valido: {e}", "{name} is not a valid zip file: {e}")),
    };
    let Some((boot_size, boot_sha)) = facts.boot.clone().filter(|_| facts.has_updater) else {
        abort!(
            "{}",
            Lf!(
                "{name} non è uno zip di ROM installabile (manca boot.img o update-binary).",
                "{name} is not a flashable ROM zip (no boot.img or update-binary)."
            )
        );
    };
    let meta = |key: &str| facts.meta.get(key).cloned().unwrap_or_default();
    let listed: Vec<String> = meta("pre-device").split(',').map(|d| d.trim().to_string()).filter(|d| !d.is_empty()).collect();
    if listed.is_empty() {
        abort!(
            "{}",
            Lf!(
                "{name} non dice per quale telefono è (manca pre-device nei metadati OTA): non lo installo.",
                "{name} does not say which phone it is for (no pre-device in its OTA metadata): not installing it."
            )
        );
    }
    let (title, codename) = (dev.title(), dev.codename);
    if !listed.iter().any(|d| dev.rom_devices().contains(&d.as_str())) {
        let listed = listed.join(", ");
        abort!("{}", Lf!("{name} è per «{listed}», non per il {title}.", "{name} is for '{listed}', not for the {title}."));
    }
    let sdk = meta("post-sdk-level");
    if !sdk.is_empty() && sdk != ROM_SDK {
        ui.warn(&Lf!(
            "La ROM è Android SDK {sdk}: installer e TWRP sono pensati per LineageOS 18.1 (SDK {ROM_SDK}).",
            "The ROM is Android SDK {sdk}: installer and TWRP are meant for LineageOS 18.1 (SDK {ROM_SDK})."
        ));
    }
    let rom = Rom { path, name, sha256: digest, boot_size, boot_sha, build: meta("post-build") };
    ctx.rom = Some(rom.clone());
    ui.ok(&Lf!("Zip installabile per {codename}; boot.img {boot_size} byte", "Flashable zip for {codename}; boot.img {boot_size} bytes"));
    Ok(rom)
}

// ---------------------------------------------------------------------------
// phone: fastboot (lk1st) and TWRP
// ---------------------------------------------------------------------------

const FASTBOOT_HELP_IT: [&str; 6] = [
    "Collega il telefono e portalo in lk1st (fastboot):",
    " • da Android con il debug USB attivo: l'installer lo riavvia da solo (adb reboot bootloader);",
    " • dalla TWRP: Riavvia → Bootloader;",
    " • se Android non è installato o non si avvia, accendendo il telefono lk1st resta in fastboot",
    "   (schermo fermo dopo il testo di BootShim); con il menu di avvio attivo scegli «Android (lk1st)».",
    "Volume su all'accensione è la modalità flash di Windows Phone (WPinternals), non fastboot.",
];
const FASTBOOT_HELP_EN: [&str; 6] = [
    "Connect the phone and bring it to lk1st (fastboot):",
    " • from Android with USB debugging on: the installer restarts it by itself (adb reboot bootloader);",
    " • from TWRP: Reboot → Bootloader;",
    " • if Android is not installed or does not start, powering the phone on leaves lk1st in fastboot",
    "   (still screen after the BootShim text); with the boot menu on, pick \"Android (lk1st)\".",
    "Volume up at power-on is Windows Phone's flash mode (WPinternals), not fastboot.",
];

fn one_device(devs: &[String], what: &str) -> Result<()> {
    if devs.len() > 1 {
        let all = devs.join(", ");
        abort!(
            "{}",
            Lf!(
                "Più di un dispositivo in {what}: {all}. Scollega gli altri o usa --serial.",
                "More than one device in {what}: {all}. Disconnect the others or use --serial."
            )
        );
    }
    Ok(())
}

fn serials(devs: &[(String, String)]) -> Vec<String> {
    devs.iter().map(|(serial, _)| serial.clone()).collect()
}

/// Gets the phone to lk1st fastboot, from Android, TWRP or fastboot itself.
pub fn enter_fastboot(ctx: &Ctx, timeout: f64) -> Result<()> {
    let ui = &*ctx.ui;
    let ph = &*ctx.phone;
    if ph.fastboot_exe().is_none() || ph.adb_exe().is_none() {
        abort!(
            "{}",
            L!(
                "Servono adb e fastboot: usa «Platform Tools» negli strumenti avanzati.",
                "adb and fastboot are needed: use \"Platform Tools\" in the advanced tools."
            )
        );
    }
    ph.start_adb_server();
    let fb = ph.fastboot_serials();
    one_device(&fb, "fastboot")?;
    if !fb.is_empty() {
        ui.ok(L!("Telefono in lk1st (fastboot)", "Phone in lk1st (fastboot)"));
        return Ok(());
    }
    let mut devs = ph.adb_devices();
    one_device(&serials(&devs), "adb")?;
    let mut asked = false;
    if devs.first().is_some_and(|d| d.1 == "unauthorized") {
        ui.info(L!(
            "Autorizza il debug USB sullo schermo del telefono («Consenti sempre»).",
            "Allow USB debugging on the phone screen (tick \"Always allow\")."
        ));
        asked = true;
        let allowed =
            wait(ui, Some(180.0), 2.0, || Ok(ph.adb_devices().first().filter(|d| d.1 == "device" || d.1 == "recovery").map(|_| ())))?;
        if allowed.is_some() {
            devs = ph.adb_devices();
        }
    }
    let mut rebooted = false;
    match devs.first().map(|d| d.1.as_str()) {
        Some(state @ ("device" | "recovery" | "sideload")) => {
            ui.info(&Lf!("Telefono trovato ({state}): riavvio in lk1st.", "Phone found ({state}): restarting it into lk1st."));
            ph.adb(&["reboot", "bootloader"], 30.0);
            rebooted = true;
        }
        _ if !asked => ui.show(L!("Telefono in fastboot", "Phone in fastboot"), &lines(L!(&FASTBOOT_HELP_IT, &FASTBOOT_HELP_EN))),
        _ => {}
    }
    let found = wait(ui, Some(timeout), 1.5, || {
        let fb = ph.fastboot_serials();
        one_device(&fb, "fastboot")?;
        if let Some(first) = fb.into_iter().next() {
            return Ok(Some(first));
        }
        if !rebooted {
            let d = ph.adb_devices();
            if d.len() == 1 && (d[0].1 == "device" || d[0].1 == "recovery") {
                let state = &d[0].1;
                ui.info(&Lf!("Telefono in adb ({state}): riavvio in lk1st.", "Phone on adb ({state}): restarting it into lk1st."));
                ph.adb(&["reboot", "bootloader"], 30.0);
                rebooted = true;
            }
        }
        ui.status(L!("Attesa di lk1st (fastboot)…", "Waiting for lk1st (fastboot)…"));
        Ok(None)
    })?;
    if found.is_none() {
        abort!(
            "{}",
            L!(
                "Il telefono non è comparso in fastboot. Controlla il cavo e, su Windows, il driver USB \
                 (Google USB Driver, «Android Bootloader Interface»).",
                "The phone did not appear in fastboot. Check the cable and, on Windows, the USB driver \
                 (Google USB Driver, \"Android Bootloader Interface\")."
            )
        );
    }
    ui.ok(L!("Telefono in lk1st (fastboot)", "Phone in lk1st (fastboot)"));
    Ok(())
}

pub fn wait_adb_state(ctx: &Ctx, states: &[&str], timeout: f64, hint: Option<&str>) -> Result<Option<String>> {
    let ui = &*ctx.ui;
    let ph = &*ctx.phone;
    let mut next_hint = Instant::now() + Duration::from_secs(45);
    wait(ui, Some(timeout), 1.0, || {
        let d = ph.adb_devices();
        one_device(&serials(&d), "adb")?;
        let state = d.first().map(|d| d.1.clone());
        if let Some(state) = state.as_ref().filter(|s| states.contains(&s.as_str())) {
            return Ok(Some(state.clone()));
        }
        if let Some(hint) = hint.filter(|_| Instant::now() > next_hint) {
            ui.info(hint);
            next_hint = Instant::now() + Duration::from_secs(45);
        }
        ui.status(&format!(
            "{}{}",
            L!("Attesa del telefono su adb… ora: ", "Waiting for the phone on adb… now: "),
            state.as_deref().unwrap_or("-")
        ));
        Ok(None)
    })
}

/// lk1st -> fastboot boot <image> -> adb in recovery with a working root shell.
pub fn boot_recovery(ctx: &Ctx, image: &Path, label: &str) -> Result<()> {
    let ui = &*ctx.ui;
    enter_fastboot(ctx, 600.0)?;
    let name = util::base_name(image);
    ui.info(&Lf!(
        "Avvio di {label} in RAM (fastboot boot {name}): non viene scritta sul telefono.",
        "Starting {label} in RAM (fastboot boot {name}): it is not written to the phone."
    ));
    let (rc, out) = ctx.phone.fastboot(&["boot", &util::show(image)], 180.0);
    if rc != 0 {
        abort!("{}{}", L!("fastboot boot non riuscito:\n", "fastboot boot failed:\n"), tail(out.trim(), 600));
    }
    wait_recovery(ctx, label)
}

/// Seconds of uptime before which the recovery may still switch USB.
pub const USB_SETTLE_S: f64 = 12.0;

/// What the recovery is asked about its USB: uptime, the configuration it wants, the one it
/// says it has, and the kernel's own word on the link.
const USB_PROBE: &str = "echo up=$(cut -d' ' -f1 /proc/uptime) config=$(getprop sys.usb.config) state=$(getprop sys.usb.state) \
                         kernel=$(cat /sys/class/android_usb/android0/state 2>/dev/null)";

/// True when the answer to USB_PROBE says the recovery is done switching USB.
///
/// A recovery that sets sys.usb.state is done when it equals sys.usb.config. The TWRP
/// 3.7.0_9-2 of the kit never sets it (seen on an RM-1045, 2026-12-13): there the kernel's
/// word counts, CONFIGURED once the PC has taken the link.
fn usb_steady(answer: &str) -> bool {
    let field = |key: &str| answer.split_whitespace().find_map(|f| f.strip_prefix(key).and_then(|v| v.strip_prefix('='))).unwrap_or("");
    let (config, state, kernel) = (field("config"), field("state"), field("kernel"));
    let switched = if state.is_empty() { kernel.is_empty() || kernel == "CONFIGURED" } else { state == config };
    field("up").parse::<f64>().is_ok_and(|up| up >= USB_SETTLE_S) && switched
}

/// The recovery in ADB sideload has no shell: nothing can be asked until that is cancelled.
/// Seen when ADB Sideload is started on the phone's screen while the installer still waits.
fn leave_sideload(ctx: &Ctx, label: &str) -> Result<()> {
    let ui = &*ctx.ui;
    ui.warn(&Lf!(
        "{label} è in modalità ADB Sideload: la sua shell è chiusa e l'installer non può lavorare. Se il telefono mostra \
         «ADB Sideload», premi Cancel sul telefono: il sideload lo avvia l'installer quando serve.",
        "{label} is in ADB Sideload mode: its shell is closed and the installer cannot work. If the phone shows \
         \"ADB Sideload\", press Cancel on the phone: the installer starts the sideload itself when it is time."
    ));
    if wait_adb_state(ctx, &["recovery"], 300.0, None)?.is_none() {
        abort!(
            "{}",
            Lf!(
                "{label} è rimasta in modalità ADB Sideload. Annullala sul telefono (o riavvia il telefono in lk1st), poi riavvia l'installer.",
                "{label} stayed in ADB Sideload mode. Cancel it on the phone (or restart the phone into lk1st), then run the installer again."
            )
        );
    }
    ui.ok(&Lf!("{label} è uscita dalla modalità ADB Sideload", "{label} is out of ADB Sideload mode"));
    Ok(())
}

fn in_sideload(ctx: &Ctx) -> bool {
    ctx.phone.adb_states().iter().any(|s| s == "sideload")
}

/// Waits until the recovery is done switching USB.
///
/// TWRP switches USB to mtp,adb about 6.5 s after the kernel starts (seen on a Lumia 930):
/// the link goes down and up twice and adb loses the phone each time. Work starts only
/// after USB_SETTLE_S of uptime, with the switch done (see usb_steady) and adb answering
/// every second for LUMIA_USB_STEADY_S (4 s).
pub fn settle_usb(ctx: &Ctx, label: &str, limit: f64) -> Result<bool> {
    let ui = &*ctx.ui;
    let steady_for = env_seconds("LUMIA_USB_STEADY_S", 4.0);
    let mut end = Instant::now() + Duration::from_secs_f64(limit);
    let mut steady_since: Option<Instant> = None;
    let mut said = false;
    while Instant::now() < end {
        ui.check_cancel()?;
        let (rc, out) = ctx.phone.adb_opt(&["shell", USB_PROBE], 10.0, true, false);
        if rc == 0 && usb_steady(&out) {
            if steady_since.get_or_insert_with(Instant::now).elapsed().as_secs_f64() >= steady_for {
                return Ok(true);
            }
        } else if rc != 0 && in_sideload(ctx) {
            leave_sideload(ctx, label)?;
            (end, steady_since) = (Instant::now() + Duration::from_secs_f64(limit), None);
            continue;
        } else {
            steady_since = None;
            if !said {
                ui.detail(L!(
                    "La recovery sta ancora configurando l'USB: attendo che sia stabile.",
                    "The recovery is still setting up USB: waiting until it is stable."
                ));
                said = true;
            }
        }
        ui.sleep(1.0)?;
    }
    ui.warn(L!("L'USB della recovery non si è stabilizzato: continuo comunque.", "The recovery's USB did not settle: going on anyway."));
    Ok(false)
}

pub fn wait_recovery(ctx: &Ctx, label: &str) -> Result<()> {
    let ui = &*ctx.ui;
    ui.info(&Lf!("Attesa di {label} su adb (fino a 5 minuti)…", "Waiting for {label} on adb (up to 5 minutes)…"));
    let hint = Lf!(
        "Ancora in attesa di {label}. Se il telefono la mostra ma qui non succede niente, controlla il driver USB.",
        "Still waiting for {label}. If the phone shows it but nothing happens here, check the USB driver."
    );
    if wait_adb_state(ctx, &["recovery"], 300.0, Some(&hint))?.is_none() {
        abort!(
            "{}",
            Lf!(
                "{label} non è comparsa su adb entro 5 minuti. Controlla cavo e driver USB, poi riavvia l'installer.",
                "{label} did not appear on adb within 5 minutes. Check the cable and the USB driver, then run the installer again."
            )
        );
    }
    let no_shell = Lf!(
        "{label} è su adb ma la shell non risponde. Riavvia il telefono in lk1st e riprova.",
        "{label} is on adb but its shell does not answer. Restart the phone into lk1st and try again."
    );
    let mut end = Instant::now() + Duration::from_secs(120);
    loop {
        if Instant::now() >= end {
            abort!("{no_shell}");
        }
        ui.check_cancel()?;
        let (_rc, out) = ctx.phone.adb_quiet(&["shell", "echo bandit-shell-ok"], 15.0);
        if out.contains("bandit-shell-ok") {
            break;
        }
        if in_sideload(ctx) {
            leave_sideload(ctx, label)?;
            end = Instant::now() + Duration::from_secs(120);
            continue;
        }
        ui.sleep(2.0)?;
    }
    settle_usb(ctx, label, 90.0)?;
    let (_rc, out) = ctx.phone.adb_quiet(&["shell", "id -u"], 15.0);
    let uid = out.trim();
    if uid != "0" {
        // a number is a user that is not root; anything else is adb's own complaint
        if uid.is_empty() || !uid.chars().all(|c| c.is_ascii_digit()) {
            abort!("{no_shell} (adb: {})", tail(uid, 200));
        }
        abort!("{}", Lf!("adb in {label} non è root (uid {uid}).", "adb in {label} is not root (uid {uid})."));
    }
    ui.ok(&Lf!("{label} pronta, adb root", "{label} ready, adb root"));
    check_model_in_recovery(ctx)?;
    Ok(())
}

/// TYPE of DPP Nokia/product.dat (for example 'RM-937') from the raw DPP partition, or None.
pub fn model_from_dpp(data: Vec<u8>) -> Option<String> {
    let file = fat::FatImage::new(data).ok()?.read(PRODUCT_DAT).ok()?;
    let fields = devices::parse_product_dat(&String::from_utf8_lossy(&file));
    Some(devices::normalize_model(fields.get("TYPE")?)).filter(|m| !m.is_empty())
}

/// Stops when the phone is not the one the profile in use is for.
pub fn check_model(ctx: &Ctx, model: Option<&str>, place: &str) -> Result<Option<String>> {
    let dev = ctx.device;
    let title = dev.title();
    let Some(model) = model.filter(|m| !m.is_empty()) else {
        ctx.ui.warn(&Lf!(
            "Modello del telefono non leggibile ({place}): controlla tu che sia un {title}.",
            "Could not read the phone model ({place}): make sure it is a {title}."
        ));
        return Ok(None);
    };
    if dev.matches_model(model) {
        let extra =
            if dev.unverified_models.contains(&model) { L!(" (codice non ancora confermato)", " (code not confirmed yet)") } else { "" };
        ctx.ui.ok(&Lf!("Telefono {model}: {title}{extra}", "Phone {model}: {title}{extra}"));
        return Ok(Some(model.to_string()));
    }
    if let Some(other) = devices::by_model(model) {
        let (other_title, other_name, other_code) = (other.title(), other.name, other.codename);
        abort!(
            "{}",
            Lf!(
                "Il telefono è un {model} ({other_title}), ma l'installer è impostato sul {title}. \
                 Scegli il {other_name} all'avvio (--device {other_code}).",
                "The phone is an {model} ({other_title}), but the installer is set to the {title}. \
                 Pick the {other_name} at start (--device {other_code})."
            )
        );
    }
    let models = dev.models.join(", ");
    abort!(
        "{}",
        Lf!(
            "Il telefono è un {model}: non è un modello supportato ({title} = {models}).",
            "The phone is an {model}: not a supported model ({title} = {models})."
        )
    )
}

pub fn check_model_in_recovery(ctx: &Ctx) -> Result<Option<String>> {
    let (rc, data) = ctx.phone.adb_bytes(&["exec-out", &format!("dd if={BYNAME}/DPP bs=4096 2>/dev/null")], 60.0);
    let model = if rc == 0 { model_from_dpp(data) } else { None };
    check_model(ctx, model.as_deref(), "DPP")
}

/// How long TWRP may take to accept commands (the tests shorten it).
fn twrp_wait_s() -> f64 {
    env_seconds("BANDIT_TWRP_WAIT_S", 180.0)
}

/// Copies `adb devices` and the end of TWRP's log into the log of this run.
pub fn twrp_diagnostics(ctx: &Ctx) {
    let ui = &*ctx.ui;
    ui.info(L!("Per una segnalazione (anche nel log di questa esecuzione):", "For a bug report (also in the log of this run):"));
    let (_rc, out) = ctx.phone.adb_quiet(&["devices", "-l"], 30.0);
    for line in out.lines().filter(|l| !l.trim().is_empty()) {
        ui.detail(&format!("  adb devices: {}", line.trim()));
    }
    let log = String::from_utf8_lossy(&recovery_log(ctx)).into_owned();
    let all: Vec<&str> = log.lines().collect();
    for line in &all[all.len().saturating_sub(40)..] {
        ui.detail(&format!("  recovery.log: {}", line.trim_end()));
    }
}

/// Waits until the `twrp` command line client reaches the TWRP interface.
pub fn wait_twrp_commands(ctx: &Ctx) -> Result<()> {
    let ui = &*ctx.ui;
    let limit = twrp_wait_s();
    let end = Instant::now() + Duration::from_secs_f64(limit);
    let mut next_hint = Instant::now() + Duration::from_secs(45);
    let mut said = String::new();
    while Instant::now() < end {
        ui.check_cancel()?;
        let (rc, out) = ctx.phone.adb(&["shell", "twrp print bandit-twrp-ready"], 20.0);
        said = util::head(&out.split_whitespace().collect::<Vec<_>>().join(" "), 200).to_string();
        if rc == 124 {
            said = format!("no answer within 20 s {said}").trim().to_string();
        }
        if rc != 124 && !out.contains("does not appear to be running") {
            return Ok(());
        }
        if rc == 124 {
            ctx.phone.adb_quiet(&["shell", "pkill -f 'twrp [p]rint'"], 15.0);
        }
        ui.status(L!("Attesa dell'interfaccia della TWRP…", "Waiting for the TWRP interface…"));
        if Instant::now() > next_hint {
            ui.info(&Lf!(
                "La TWRP non accetta ancora comandi (adb ha risposto: {said}).",
                "TWRP does not take commands yet (adb said: {said})."
            ));
            ui.info(L!(
                "Se la TWRP sul telefono mostra una domanda o una richiesta di password, rispondi (scorri, o Annulla).",
                "If TWRP on the phone shows a question or a password screen, answer it (swipe, or Cancel)."
            ));
            next_hint = Instant::now() + Duration::from_secs(45);
        }
        ui.sleep(5.0)?;
    }
    twrp_diagnostics(ctx);
    abort!(
        "{}",
        Lf!(
            "L'interfaccia a comandi della TWRP non è partita entro {limit:.0} s (ultima risposta di adb: {said}). \
             Riavvia il telefono in lk1st e riprova; se succede ancora, manda il log di questa esecuzione.",
            "The TWRP command interface did not start within {limit:.0} s (last adb answer: {said}). \
             Restart the phone into lk1st and try again; if it happens again, send the log of this run."
        )
    )
}

/// TWRP's own log, as bytes (empty when it cannot be read).
pub fn recovery_log(ctx: &Ctx) -> Vec<u8> {
    let (rc, data) = ctx.phone.adb_bytes(&["exec-out", "cat /tmp/recovery.log"], 60.0);
    if rc == 0 {
        return data;
    }
    let (rc, text) = ctx.phone.adb_quiet(&["shell", "cat /tmp/recovery.log"], 60.0);
    if rc == 0 {
        text.into_bytes()
    } else {
        Vec::new()
    }
}

/// What the log gained since it was `before` bytes long.
fn log_since(log: &[u8], before: usize) -> String {
    String::from_utf8_lossy(log.get(before..).unwrap_or(&[])).into_owned()
}

/// Runs `twrp <command>`; the client may crash afterwards, so the log decides.
pub fn twrp_command(ctx: &Ctx, command: &str, timeout: f64) -> Result<()> {
    let ui = &*ctx.ui;
    let before = recovery_log(ctx).len();
    ui.info(&format!("twrp {command}"));
    let (rc, out) = ctx.phone.adb(&["shell", &format!("twrp {command}")], timeout);
    if rc == 124 {
        abort!("{}", Lf!("La TWRP non ha finito «{command}» entro {timeout} s.", "TWRP did not finish '{command}' within {timeout} s."));
    }
    let new = log_since(&recovery_log(ctx), before);
    for line in new.lines().filter(|l| SHOW_LOG_RE.is_match(l)) {
        ui.detail(&format!("  {}", line.trim()));
    }
    if let Some(m) = TWRP_ERROR_RE.find(&format!("{out}\n{new}")) {
        let found = m.as_str().trim();
        abort!(
            "{}",
            Lf!("La TWRP ha segnalato un errore durante «{command}»: {found}", "TWRP reported an error during '{command}': {found}")
        );
    }
    if out.contains("Segmentation fault") {
        ui.detail(L!(
            "  (il client twrp si è chiuso con «Segmentation fault» dopo il comando: è normale con questa TWRP)",
            "  (the twrp client ended with \"Segmentation fault\" after the command: normal with this TWRP)"
        ));
    }
    Ok(())
}

pub fn android_partitions(ctx: &Ctx) -> BTreeSet<String> {
    let (_rc, out) = ctx.phone.adb_quiet(&["shell", &format!("ls {BYNAME}")], 20.0);
    out.split_whitespace().map(str::to_string).collect()
}

pub fn check_android_layout(ctx: &Ctx) -> Result<()> {
    let names = android_partitions(ctx);
    let missing: Vec<&str> = ANDROID_PARTS.iter().copied().filter(|p| !names.contains(*p)).collect();
    if !missing.is_empty() {
        if names.contains("MainOS") || names.contains("Data") {
            abort!(
                "{}",
                L!(
                    "Il telefono ha ancora le partizioni di Windows (MainOS, Data) e non quelle Android: usa la modalità Completa.",
                    "The phone still has the Windows partitions (MainOS, Data) and not the Android ones: use the Full mode."
                )
            );
        }
        let missing = missing.join(", ");
        abort!(
            "{}",
            Lf!(
                "Partizioni Android mancanti: {missing}. Usa la modalità Completa.",
                "Android partitions missing: {missing}. Use the Full mode."
            )
        );
    }
    ctx.ui.ok(L!("Partizioni Android presenti", "Android partitions present"));
    Ok(())
}

/// Disk GUID of the eMMC (key of the saved progress), or None.
pub fn disk_guid(ctx: &Ctx) -> Option<String> {
    let (rc, hdr) = ctx.phone.adb_bytes(&["exec-out", &format!("dd if={DISK} bs=512 skip=1 count=1 2>/dev/null")], 30.0);
    if rc != 0 || hdr.len() < 92 || &hdr[..8] != b"EFI PART" || u32::from_le_bytes([hdr[12], hdr[13], hdr[14], hdr[15]]) < 92 {
        return None;
    }
    Some(gpt::guid_text(&hdr[56..72]))
}

pub fn remember_phone(ctx: &Ctx) -> Option<String> {
    let guid = disk_guid(ctx)?;
    ctx.state.set_phone(&guid, json!({}));
    Some(guid)
}

pub fn battery_check(ctx: &Ctx) {
    let (_rc, out) = ctx.phone.adb_quiet(&["shell", "cat /sys/class/power_supply/battery/capacity"], 15.0);
    let Ok(level) = out.trim().parse::<u32>() else { return };
    if level < 30 {
        ctx.ui.warn(&Lf!(
            "Batteria al {level}%: meglio sopra il 50% (in TWRP con il cavo del PC si carica poco).",
            "Battery at {level}%: better above 50% (in TWRP the PC cable charges it slowly)."
        ));
    } else {
        ctx.ui.info(&Lf!("Batteria al {level}%", "Battery at {level}%"));
    }
}

/// What is installed, read from the system partition.
#[derive(Clone, Debug, PartialEq)]
pub struct Installed {
    pub sdk: String,
    pub lineage: String,
    pub device: String,
}

pub fn installed_system(ctx: &Ctx) -> Option<Installed> {
    let mnt = "/tmp/bandit-system";
    let cmd = format!(
        "mkdir -p {mnt}; umount {mnt} 2>/dev/null; mount -t ext4 -o ro {BYNAME}/system {mnt} && \
         grep -h -E '^ro\\.(build\\.version\\.sdk|lineage\\.build\\.version|lineage\\.device|product\\.device)=' \
         {mnt}/system/build.prop {mnt}/build.prop 2>/dev/null; umount {mnt} 2>/dev/null; echo bandit-props-done"
    );
    let (_rc, out) = ctx.phone.adb(&["shell", &cmd], 60.0);
    if !out.contains("bandit-props-done") {
        return None;
    }
    let mut props: BTreeMap<String, String> = BTreeMap::new();
    for line in out.lines().filter(|l| l.starts_with("ro.")) {
        if let Some((k, v)) = line.trim().split_once('=') {
            props.entry(k.to_string()).or_insert_with(|| v.to_string());
        }
    }
    if props.is_empty() {
        return None;
    }
    let get = |key: &str| props.get(key).cloned().unwrap_or_default();
    let device = Some(get("ro.lineage.device")).filter(|d| !d.is_empty()).unwrap_or_else(|| get("ro.product.device"));
    Some(Installed { sdk: get("ro.build.version.sdk"), lineage: get("ro.lineage.build.version"), device })
}

pub fn check_update_target(ctx: &mut Ctx) -> Result<()> {
    let ui = ctx.ui.clone();
    let codename = ctx.device.codename;
    match installed_system(ctx) {
        Some(Installed { sdk, lineage, device }) => {
            ui.info(&Lf!(
                "Installato: LineageOS «{lineage}», Android SDK «{sdk}», dispositivo «{device}»",
                "Installed: LineageOS '{lineage}', Android SDK '{sdk}', device '{device}'"
            ));
            if sdk == ROM_SDK && lineage.starts_with("18.1") && ctx.device.rom_devices().contains(&device.as_str()) {
                ui.ok(&Lf!(
                    "Sul telefono c'è LineageOS 18.1 per {codename}: i dati restano.",
                    "The phone runs LineageOS 18.1 for {codename}: data is kept."
                ));
                return Ok(());
            }
            ui.warn(&Lf!(
                "Non è LineageOS 18.1 per {codename}. Aggiornare un altro sistema senza formattare i dati di solito finisce \
                 in un riavvio continuo: per quello usa la modalità Pulita.",
                "This is not LineageOS 18.1 for {codename}. Updating another system without formatting data usually ends \
                 in a boot loop: use the Clean mode for that."
            ));
        }
        None => ui.warn(L!(
            "Non riesco a leggere il sistema installato (partizione system vuota o illeggibile).",
            "Could not read the installed system (system partition empty or unreadable)."
        )),
    }
    let sure = ui.confirm(
        L!("Aggiornare comunque, conservando i dati?", "Update anyway, keeping data?"),
        L!("Niente è stato scritto: il telefono è nella TWRP.", "Nothing has been written: the phone is in TWRP."),
        L!("aggiorna", "update"),
        Some(L!("annulla", "cancel")),
        Some(L!("AGGIORNA", "UPDATE")),
        true,
    )?;
    if sure {
        Ok(())
    } else {
        Err(Error::Cancelled)
    }
}

pub fn wipe(ctx: &Ctx) -> Result<()> {
    let ui = &*ctx.ui;
    ui.step(L!("Formattazione dei dati, pulizia di cache e Dalvik", "Format data, wipe cache and Dalvik"));
    wait_twrp_commands(ctx)?;
    twrp_command(ctx, "format data", 1800.0)?;
    twrp_command(ctx, "wipe cache", 600.0)?;
    twrp_command(ctx, "wipe dalvik", 600.0)?;
    let (_rc, out) = ctx.phone.adb(&["shell", "ls -d /data/system 2>/dev/null; echo bandit-data-checked"], 30.0);
    if out.contains("/data/system") {
        abort!(
            "{}",
            L!("Dopo la formattazione /data contiene ancora i dati di Android.", "/data still contains Android data after the format.")
        );
    }
    ui.ok(L!("Dati formattati, cache e Dalvik puliti", "Data formatted, cache and Dalvik wiped"));
    Ok(())
}

fn rom(ctx: &Ctx) -> Result<&Rom> {
    ctx.rom.as_ref().ok_or_else(|| Error::Other("the ROM zip has not been checked yet".into()))
}

pub fn enter_sideload(ctx: &Ctx) -> Result<()> {
    let ui = &*ctx.ui;
    for attempt in 1..=6 {
        if attempt > 1 {
            ui.info(&Lf!(
                "La TWRP non è ancora in sideload, nuovo tentativo ({attempt}/6)…",
                "TWRP is not in sideload mode yet, retrying ({attempt}/6)…"
            ));
            ui.sleep(5.0)?;
        }
        let mut child = ctx.phone.adb_background(&["shell", "twrp sideload"]).ok();
        let end = Instant::now() + Duration::from_secs(25);
        let mut entered = Ok(false);
        while Instant::now() < end {
            if let Err(e) = ui.sleep(1.0) {
                entered = Err(e);
                break;
            }
            let d = ctx.phone.adb_devices();
            if d.len() == 1 && d[0].1 == "sideload" {
                entered = Ok(true);
                break;
            }
        }
        if let Some(child) = child.as_mut() {
            if !matches!(child.try_wait(), Ok(Some(_))) {
                let _ = child.kill();
            }
            let _ = child.wait();
        }
        if entered? {
            return Ok(());
        }
    }
    let path = util::show(&rom(ctx)?.path);
    abort!(
        "{}",
        Lf!(
            "La TWRP non è entrata in ADB sideload. Sul telefono scegli Avanzate → ADB Sideload, scorri, poi: adb sideload \"{path}\"",
            "TWRP did not enter ADB sideload mode. On the phone choose Advanced → ADB Sideload and swipe, then run: adb sideload \"{path}\""
        )
    )
}

/// The number in "(~47%)".
fn sideload_percent(piece: &str) -> Option<u64> {
    let rest = &piece[piece.find("(~")? + 2..];
    let rest = rest.trim_start();
    let digits = rest.len() - rest.trim_start_matches(|c: char| c.is_ascii_digit()).len();
    if digits == 0 || !rest[digits..].starts_with("%)") {
        return None;
    }
    rest[..digits].parse().ok()
}

/// adb sideload of the ROM; the TWRP log decides the result.
pub fn sideload(ctx: &Ctx, log_dir: &Path) -> Result<()> {
    let ui = &*ctx.ui;
    ui.step(L!("Installazione della ROM (adb sideload)", "Installing the ROM (adb sideload)"));
    wait_twrp_commands(ctx)?;
    let before = recovery_log(ctx).len();
    enter_sideload(ctx)?;
    ui.info(L!(
        "Invio della ROM: la TWRP la installa mentre arriva (alcuni minuti). Il trasferimento si ferma intorno \
         al 47% con «Total xfer: 1.00x»: è normale, la ROM è a blocchi.",
        "Sending the ROM: TWRP installs it while it arrives (a few minutes). The transfer stops around 47% \
         with \"Total xfer: 1.00x\": that is normal, the ROM is block based."
    ));
    let mut last = 0u64;
    let mut on_text = |piece: &str| match sideload_percent(piece) {
        Some(pct) => {
            if pct != last {
                last = pct;
                ui.progress("adb sideload", pct, Some(100));
            }
        }
        None => ui.detail(&format!("  {piece}")),
    };
    let (rc, _out) = ctx.phone.adb_stream(&["sideload", &util::show(&rom(ctx)?.path)], &mut on_text, 3600.0);
    if rc == 124 {
        abort!(
            "{}",
            L!(
                "adb sideload non è finito entro un'ora. Guarda lo schermo del telefono.",
                "adb sideload did not finish within an hour. Look at the phone screen."
            )
        );
    }
    if rc != 0 {
        ui.info(&Lf!(
            "adb sideload è terminato con codice {rc}: la TWRP spesso segnala un errore di trasferimento alla fine \
             anche quando l'installazione è riuscita. Controllo il log della TWRP.",
            "adb sideload ended with code {rc}. TWRP often reports a transfer error at the end even when the \
             install worked: checking the TWRP log."
        ));
    }
    let back =
        wait_adb_state(ctx, &["recovery"], 900.0, Some(L!("La TWRP sta finendo l'installazione…", "TWRP is finishing the installation…")))?;
    if back.is_none() {
        abort!(
            "{}",
            L!(
                "La TWRP non è tornata dopo il sideload. Guarda lo schermo; poi riavvia l'installer in modalità Aggiornamento o Pulita.",
                "TWRP did not come back after the sideload. Look at the phone screen; then run the installer again in Update or Clean mode."
            )
        );
    }
    wait_recovery(ctx, "TWRP")?;
    let log = recovery_log(ctx);
    let file = log_dir.join("recovery.log");
    std::fs::write(&file, String::from_utf8_lossy(&log).as_bytes()).map_err(io_at(&file))?;
    let new = if log.len() >= before { log_since(&log, before) } else { String::from_utf8_lossy(&log).into_owned() };
    let shown: Vec<String> = new.lines().filter(|l| SHOW_LOG_RE.is_match(l)).map(|l| l.trim().to_string()).collect();
    if !shown.is_empty() {
        ui.show(L!("Log della TWRP", "TWRP log"), &shown[shown.len().saturating_sub(10)..]);
    }
    let folder = util::show(log_dir);
    if FAILURE_RE.is_match(&new) {
        abort!(
            "{}",
            Lf!(
                "La TWRP segnala che l'installazione della ROM non è riuscita. Log in {folder}.",
                "TWRP reports that the ROM installation failed. Log in {folder}."
            )
        );
    }
    if !SUCCESS_LINES.iter().any(|s| new.contains(s)) {
        abort!(
            "{}",
            Lf!(
                "Il log della TWRP non conferma l'installazione della ROM. Log in {folder}.",
                "The TWRP log does not confirm the ROM installation. Log in {folder}."
            )
        );
    }
    ui.ok(L!("La TWRP conferma l'installazione (script succeeded)", "TWRP confirms the installation (script succeeded)"));
    Ok(())
}

pub const EMPTY_SHA256: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

/// SHA-256 of the first `size` bytes of a file on the phone ("" if it cannot be read).
///
/// A shell without `head -c` still runs sha256sum on empty input: that hash means "failed".
pub fn prefix_sha256(phone: &Phone, path: &str, size: u64, timeout: f64) -> String {
    let hashed = |cmd: String| {
        let (_rc, out) = phone.adb(&["shell", &cmd], timeout);
        let got = out.split_whitespace().next().unwrap_or("").to_lowercase();
        if is_hash(&got) && (got != EMPTY_SHA256 || size == 0) {
            got
        } else {
            String::new()
        }
    };
    let mut got = hashed(format!("head -c {size} {path} | sha256sum"));
    if got.is_empty() && size.is_multiple_of(4096) {
        // older toybox without head -c
        got = hashed(format!("dd if={path} bs=4096 count={} 2>/dev/null | sha256sum", size / 4096));
    }
    got
}

pub fn check_boot(ctx: &Ctx) -> Result<()> {
    let rom = rom(ctx)?;
    let got = prefix_sha256(&ctx.phone, &format!("{BYNAME}/boot"), rom.boot_size, 300.0);
    let want = &rom.boot_sha;
    if got != *want {
        abort!(
            "{}",
            Lf!(
                "La partizione boot non corrisponde a boot.img dello zip (telefono {got}, zip {want}). \
                 L'installazione è incompleta: riavvia l'installer.",
                "The boot partition does not match boot.img from the zip (phone {got}, zip {want}). \
                 The installation is incomplete: run the installer again."
            )
        );
    }
    ctx.ui.ok(L!("Partizione boot = boot.img dello zip", "boot partition = boot.img of the zip"));
    Ok(())
}

pub fn finish(ctx: &Ctx, clean: bool) {
    let ui = &*ctx.ui;
    ui.step(L!("Riavvio in Android", "Restarting into Android"));
    ctx.phone.adb(&["reboot"], 30.0);
    let end = match (clean, crate::i18n::is_it()) {
        (true, true) => ", di più dopo un'installazione pulita.",
        (true, false) => ", longer after a clean install.",
        (false, _) => ".",
    };
    ui.ok(&format!("{}{end}", L!("Fatto. Il primo avvio richiede diversi minuti", "Done. The first start takes several minutes")));
}

/// TWRP in RAM, optional wipe, sideload, checks, reboot. Expects resolve_twrp/resolve_rom done.
///
/// before_write(ctx) runs in TWRP before anything is written (questions, checks).
pub fn install_rom(ctx: &mut Ctx, wipe_data: bool, before_write: Option<fn(&mut Ctx) -> Result<()>>, twrp_running: bool) -> Result<()> {
    let log_dir = ctx.path(&["logs", &format!("rom-{}", stamp())]);
    std::fs::create_dir_all(&log_dir).map_err(io_at(&log_dir))?;
    if !twrp_running {
        let twrp = ctx.twrp.clone().ok_or_else(|| Error::Other("the TWRP image has not been checked yet".into()))?;
        boot_recovery(ctx, &twrp, "TWRP")?;
    }
    remember_phone(ctx);
    check_android_layout(ctx)?;
    battery_check(ctx);
    if let Some(before_write) = before_write {
        before_write(ctx)?;
    }
    if wipe_data {
        wipe(ctx)?;
    }
    sideload(ctx, &log_dir)?;
    check_boot(ctx)?;
    let rom = rom(ctx)?;
    ctx.state.mark("rom", json!({"rom": rom.name, "sha256": rom.sha256, "wiped": wipe_data, "log": util::show(&log_dir)}));
    ctx.give_back(&log_dir);
    finish(ctx, wipe_data);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_usb_of_the_recovery_is_steady() {
        // a recovery that sets sys.usb.state: done when it follows sys.usb.config
        assert!(usb_steady("up=30.00 config=mtp,adb state=mtp,adb kernel=CONFIGURED\n"));
        assert!(!usb_steady("up=30.00 config=mtp,adb state=adb kernel=CONFIGURED"), "still switching");
        assert!(!usb_steady("up=6.50 config=mtp,adb state=mtp,adb kernel=CONFIGURED"), "too early: it may still switch");
        // TWRP 3.7.0_9-2 on an RM-1045 never sets sys.usb.state: the kernel's word counts
        assert!(usb_steady("up=218.02 config=mtp,adb state= kernel=CONFIGURED"));
        assert!(!usb_steady("up=218.02 config=mtp,adb state= kernel=DISCONNECTED"));
        assert!(!usb_steady("up=218.02 config=mtp,adb state= kernel=CONNECTED"));
        // neither word: adb answering is all there is to go by
        assert!(usb_steady("up=40.1 config=adb state= kernel="));
        assert!(!usb_steady("") && !usb_steady("error: closed") && !usb_steady("up=x config=adb state=adb kernel="));
    }

    #[test]
    fn checksum_lines_are_read() {
        let h = "A".repeat(64);
        assert_eq!(checksum_line(&format!("{h}  twrp-3.7.0_9-2-bandit.img")), Some((h.to_lowercase(), "twrp-3.7.0_9-2-bandit.img".into())));
        assert_eq!(checksum_line(&format!("  {h} *folder\\rom.zip  ")), Some((h.to_lowercase(), "rom.zip".into())));
        assert_eq!(checksum_line(&h), Some((h.to_lowercase(), String::new())));
        assert_eq!(checksum_line(&format!("{h}0  x")), None);
        assert_eq!(checksum_line("# comment"), None);
        assert_eq!(checksum_line(&format!("{}  x", "g".repeat(64))), None);
    }

    #[test]
    fn the_repository_pins_one_twrp_per_phone() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        assert_eq!(
            twrp_hashes(root, None).get("c3320b65bf2e5bb1821982b55fb1bad13f4474073023e7c4ddd9bcbddb42987a").map(String::as_str),
            Some(devices::BANDIT.twrp_name)
        );
        let names = |d: &Device| twrp_hashes(root, Some(d)).into_values().collect::<Vec<_>>();
        assert_eq!(names(&devices::BANDIT), [devices::BANDIT.twrp_name]);
        assert_eq!(names(&devices::MARTINI), [devices::MARTINI.twrp_name]);
    }

    #[test]
    fn rom_checksums_are_found_next_to_the_zip() {
        let dir = util::temp_dir("bandit-android-test-").unwrap();
        let zip = dir.join("lineage-18.1-20261102-UNOFFICIAL-bandit.zip");
        std::fs::write(&zip, b"zip").unwrap();
        assert_eq!(find_rom_checksum(&zip), None);
        let (a, b) = ("1".repeat(64), "2".repeat(64));
        std::fs::write(dir.join("SHA256SUMS"), format!("{a}  other.zip\n{b} *LINEAGE-18.1-20261102-unofficial-bandit.zip\n")).unwrap();
        assert_eq!(find_rom_checksum(&zip), Some((b, dir.join("SHA256SUMS"))));
        let own = PathBuf::from(format!("{}.sha256", zip.display()));
        std::fs::write(&own, format!("{a}\n")).unwrap();
        assert_eq!(find_rom_checksum(&zip), Some((a, own)));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn progress_and_log_lines_are_recognised() {
        assert_eq!(sideload_percent("serving: 'rom.zip'  (~47%)"), Some(47));
        assert_eq!(sideload_percent("serving: 'rom.zip'  (~ 5%)"), Some(5));
        assert_eq!(sideload_percent("Total xfer: 1.00x"), None);
        assert_eq!(sideload_percent("(~%)"), None);
        assert!(SHOW_LOG_RE.is_match("I:FORMATTING data") && !SHOW_LOG_RE.is_match("I:Set page: 'main'"));
        assert!(FAILURE_RE.is_match("Updater process ended with ERROR: 7"));
        let found = TWRP_ERROR_RE.find("ok\nE:Unable to wipe '/data'\r\nmore").unwrap();
        assert_eq!(found.as_str().trim(), "E:Unable to wipe '/data'");
        assert!(TWRP_ERROR_RE.find("Done processing script file").is_none());
        assert_eq!(log_since(b"abcdef", 4), "ef");
        assert_eq!(log_since(b"abc", 9), "");
        assert!(is_hash(EMPTY_SHA256) && !is_hash("E3B0") && !is_hash(&"G".repeat(64)));
    }
}
