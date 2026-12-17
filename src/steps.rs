//! The installer's tasks. Front-end independent: they talk to ctx.ui only.
//!
//! Boot chain on the MSM8974 Lumias (1520, 930):
//!   UEFI Nokia -> bootmgr -> BCD entry "Android (lk1st)" -> BootShim -> lk1st (fastboot)

use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::core::{io_at, wait, Choice, DeviceKit, Entry, Error, Field, FieldKind, Kit, Result, State, Ui};
use crate::devices::{self, Device};
use crate::phone::{mode_text, Phone};
use crate::sysdeps::{self, with_mounted, Disk, System};
use crate::util::{self, human_size, stamp};
use crate::{android, bcd, gpt, images, phase2};

pub const SMALL_PART: u64 = 512 * 1024 * 1024;
pub const CHUNK: usize = 4 * 1024 * 1024;
/// Partitions fastboot may write. Everything Windows/Qualcomm owns is refused.
pub const FLASHABLE: [&str; 8] = ["boot", "recovery", "system", "vendor", "cache", "userdata", "misc", "persist"];

/// What the command line may set for the steps.
#[derive(Clone, Debug, Default)]
pub struct Opts {
    pub device: Option<String>,
    pub rom: Option<PathBuf>,
    pub rom_sha256: Option<String>,
    pub twrp: Option<PathBuf>,
    pub phase2_recovery: Option<PathBuf>,
    /// `--gapps`: the Google apps package to install after the ROM.
    pub gapps: Option<PathBuf>,
    /// `--no-gapps`: no Google apps, and no question about them.
    pub no_gapps: bool,
}

/// Codename in use: --device, else the one chosen last (saved in state.json), else bandit.
pub fn current_device(state: &State, opts: &Opts) -> &'static str {
    let asked = opts.device.clone().or_else(|| state.setting("device")).unwrap_or_default();
    devices::get(&asked).map(|d| d.codename).unwrap_or(devices::DEFAULT)
}

/// The ROM zip in use, once checked.
#[derive(Clone, Debug)]
pub struct Rom {
    pub path: PathBuf,
    pub name: String,
    pub sha256: String,
    pub boot_size: u64,
    pub boot_sha: String,
    pub build: String,
    /// Android SDK level the zip says it installs (post-sdk-level), or "".
    pub sdk: String,
}

/// The Google apps package in use, once checked.
#[derive(Clone, Debug, PartialEq)]
pub struct Gapps {
    pub path: PathBuf,
    pub name: String,
    pub sha256: String,
    /// What its files take on the system partition, in KiB, when the zip holds them as they are.
    pub need_kb: Option<u64>,
}

pub struct Ctx {
    pub root: PathBuf,
    pub opts: Opts,
    pub rom: Option<Rom>,
    /// Google apps to install after the ROM; `None` for an install without them.
    pub gapps: Option<Gapps>,
    /// The Update mode: Google apps were on the phone before the ROM was written.
    pub gapps_before: bool,
    pub twrp: Option<PathBuf>,
    pub work: PathBuf,
    pub system: Arc<dyn System>,
    pub phone: Arc<Phone>,
    pub state: Arc<State>,
    pub device: &'static Device,
    pub kit: DeviceKit,
    pub ui: Arc<dyn Ui>,
    pub disk: Option<Disk>,
    /// The Full mode: the phone must have been unlocked before anything else is asked.
    pub require_unlocked: bool,
    /// Fetches a file from the web (the tests put their own here).
    pub download: Downloader,
}

pub type Downloader = fn(&dyn Ui, &str, &Path) -> Result<()>;

impl Ctx {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        root: &Path,
        work: &Path,
        system: Arc<dyn System>,
        phone: Arc<Phone>,
        state: Arc<State>,
        kit: &Arc<Kit>,
        ui: Arc<dyn Ui>,
        opts: Opts,
    ) -> Result<Ctx> {
        let device = devices::must(current_device(&state, &opts));
        for d in ["backups", "logs", "private", "boot"] {
            let dir = work.join(d);
            std::fs::create_dir_all(&dir).map_err(io_at(&dir))?;
        }
        Ok(Ctx {
            root: root.to_path_buf(),
            opts,
            rom: None,
            gapps: None,
            gapps_before: false,
            twrp: None,
            work: work.to_path_buf(),
            system,
            phone,
            state,
            device,
            kit: kit.for_device(device.codename),
            ui,
            disk: None,
            require_unlocked: false,
            download: android::download,
        })
    }

    pub fn path(&self, parts: &[&str]) -> PathBuf {
        parts.iter().fold(self.work.clone(), |p, part| p.join(part))
    }

    pub fn give_back(&self, path: &Path) {
        self.system.give_back(path);
    }
}

// ---------------------------------------------------------------------------
// helpers
// ---------------------------------------------------------------------------

pub(crate) fn lines(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| s.to_string()).collect()
}

/// The last `n` characters of a text.
pub(crate) fn tail(text: &str, n: usize) -> &str {
    let count = text.chars().count();
    match text.char_indices().nth(count.saturating_sub(n)) {
        Some((i, _)) => &text[i..],
        None => "",
    }
}

/// `~` and `~/…` as the home folder of the user.
pub fn expand_user(text: &str) -> PathBuf {
    let home = || std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).filter(|h| !h.is_empty()).map(PathBuf::from);
    if text == "~" {
        if let Some(home) = home() {
            return home;
        }
    } else if let Some(rest) = text.strip_prefix("~/").or_else(|| text.strip_prefix("~\\").filter(|_| cfg!(windows))) {
        if let Some(home) = home() {
            return home.join(rest);
        }
    }
    PathBuf::from(text)
}

/// A path as a person types or pastes it: spaces and quotes around it removed.
pub fn typed_path(text: &str) -> PathBuf {
    expand_user(text.trim().trim_matches('"'))
}

/// A path given on the command line, made absolute.
pub fn given_path(path: &Path) -> PathBuf {
    let expanded = expand_user(&path.to_string_lossy());
    std::path::absolute(&expanded).unwrap_or(expanded)
}

/// Case-insensitive lookup of rel ('a/b/c') under root (FAT keeps any case).
pub fn ci_find(root: &Path, rel: &str) -> Option<PathBuf> {
    let mut cur = root.to_path_buf();
    for part in rel.split('/') {
        let want = part.to_lowercase();
        let hit = std::fs::read_dir(&cur).ok()?.flatten().find(|e| e.file_name().to_string_lossy().to_lowercase() == want)?;
        cur = cur.join(hit.file_name());
    }
    Some(cur)
}

/// Every file under a folder: (path relative to it with `/`, full path), sorted.
pub fn walk_files(folder: &Path) -> Vec<(String, PathBuf)> {
    fn walk(dir: &Path, prefix: &str, out: &mut Vec<(String, PathBuf)>) {
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let rel = format!("{prefix}{}", entry.file_name().to_string_lossy());
            let path = entry.path();
            match entry.file_type() {
                Ok(kind) if kind.is_dir() => walk(&path, &format!("{rel}/"), out),
                Ok(kind) if kind.is_symlink() && path.is_dir() => {}
                Ok(_) => out.push((rel, path)),
                Err(_) => {}
            }
        }
    }
    let mut out = Vec::new();
    walk(folder, "", &mut out);
    out.sort();
    out
}

/// Copies the bytes of a file (not its dates or rights).
pub fn copy_data(src: &Path, dst: &Path) -> Result<()> {
    let mut from = std::fs::File::open(src).map_err(io_at(src))?;
    let mut to = std::fs::File::create(dst).map_err(io_at(dst))?;
    std::io::copy(&mut from, &mut to).map_err(io_at(dst))?;
    Ok(())
}

/// Copies a file with its modification time.
pub fn copy_file(src: &Path, dst: &Path) -> Result<()> {
    std::fs::copy(src, dst).map_err(io_at(dst))?;
    if let Ok(time) = std::fs::metadata(src).and_then(|m| m.modified()) {
        if let Ok(f) = std::fs::OpenOptions::new().write(true).open(dst) {
            let _ = f.set_modified(time);
        }
    }
    Ok(())
}

/// Copies a folder and everything in it.
pub fn copy_tree(src: &Path, dst: &Path) -> Result<()> {
    std::fs::create_dir_all(dst).map_err(io_at(dst))?;
    for entry in std::fs::read_dir(src).map_err(io_at(src))? {
        let entry = entry.map_err(io_at(src))?;
        let (from, to) = (entry.path(), dst.join(entry.file_name()));
        if from.is_dir() {
            copy_tree(&from, &to)?;
        } else {
            copy_file(&from, &to)?;
        }
    }
    Ok(())
}

fn read_full(f: &mut dyn Read, buf: &mut [u8]) -> std::io::Result<usize> {
    let mut got = 0;
    while got < buf.len() {
        match f.read(&mut buf[got..]) {
            Ok(0) => break,
            Ok(n) => got += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(got)
}

/// Copies size bytes at offset from raw file f to out, with progress.
pub fn read_range<R: Read + Seek + ?Sized>(
    ui: &dyn Ui,
    f: &mut R,
    offset: u64,
    size: u64,
    out: &mut dyn Write,
    label: &str,
    mut hasher: Option<&mut Sha256>,
) -> Result<()> {
    f.seek(SeekFrom::Start(offset))?;
    let mut buf = vec![0u8; (CHUNK as u64).min(size.max(1)) as usize];
    let mut done = 0u64;
    let t0 = Instant::now();
    let mut last: Option<Instant> = None;
    while done < size {
        let n = (CHUNK as u64).min(size - done) as usize;
        let mut reader: &mut R = f;
        let got = read_full(&mut reader, &mut buf[..n])?;
        if got == 0 {
            abort!("{}", Lf!("lettura interrotta a {done} di {size} byte", "read stopped at {done} of {size} bytes"));
        }
        out.write_all(&buf[..got])?;
        if let Some(h) = hasher.as_mut() {
            h.update(&buf[..got]);
        }
        done += got as u64;
        if last.is_none_or(|l| l.elapsed().as_secs_f64() > 0.3) || done == size {
            last = Some(Instant::now());
            let speed = done as f64 / t0.elapsed().as_secs_f64().max(0.001);
            let eta = if speed > 0.0 { ((size - done) as f64 / speed) as u64 } else { 0 };
            ui.progress(&format!("{label} — {}/s, {}:{:02}", human_size(speed as u64), eta / 60, eta % 60), done, Some(size));
        }
    }
    ui.progress(label, size, Some(size));
    Ok(())
}

fn file_hash(path: &Path) -> Result<String> {
    util::sha256_file(path).map_err(io_at(path))
}

fn write_text(path: &Path, text: &str) -> Result<()> {
    std::fs::write(path, text).map_err(io_at(path))
}

fn write_json(path: &Path, value: &Value) -> Result<()> {
    write_text(path, &serde_json::to_string_pretty(value)?)
}

/// `SHA256SUMS` of everything in a folder, in the format of sha256sum.
pub fn write_manifest(folder: &Path, name: &str) -> Result<()> {
    let mut text = String::new();
    for (rel, path) in walk_files(folder) {
        if rel != name {
            text.push_str(&format!("{}  ./{rel}\n", file_hash(&path)?));
        }
    }
    if text.is_empty() {
        text.push('\n');
    }
    write_text(&folder.join(name), &text)
}

/// Returns the list of files that differ from a sha256sum manifest.
pub fn check_manifest(folder: &Path, manifest: &Path) -> Result<Vec<String>> {
    let mut bad = Vec::new();
    let text = std::fs::read_to_string(manifest).map_err(io_at(manifest))?;
    for line in text.lines() {
        if line.len() < 67 || !line.is_char_boundary(64) || !line.is_char_boundary(66) {
            continue;
        }
        let (hash, rel) = (&line[..64], line[66..].trim_start_matches('*'));
        let rel = rel.strip_prefix("./").unwrap_or(rel);
        let same = ci_find(folder, rel).is_some_and(|p| util::sha256_file(&p).is_ok_and(|h| h == hash));
        if !same {
            bad.push(rel.to_string());
        }
    }
    Ok(bad)
}

pub fn fsync_file(path: &Path) {
    if let Ok(f) = std::fs::OpenOptions::new().read(true).write(true).open(path) {
        let _ = f.sync_all();
    }
}

pub fn flush_all() {
    #[cfg(unix)]
    // SAFETY: sync() takes no arguments and only flushes the file systems.
    unsafe {
        libc::sync()
    };
}

/// Write-only compressed file (zstd).
pub struct Compressed {
    pub path: PathBuf,
    pub kind: &'static str,
    encoder: zstd::stream::write::Encoder<'static, std::fs::File>,
}

impl Compressed {
    pub fn new(base: &Path) -> Result<Compressed> {
        let path = PathBuf::from(format!("{}.zst", base.display()));
        let file = std::fs::File::create(&path).map_err(io_at(&path))?;
        let mut encoder = zstd::stream::write::Encoder::new(file, 3).map_err(io_at(&path))?;
        let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1).min(16) as u32;
        if threads > 1 {
            let _ = encoder.multithread(threads);
        }
        Ok(Compressed { path, kind: "zstd", encoder })
    }

    pub fn close(self) -> Result<()> {
        let file = self.encoder.finish().map_err(io_at(&self.path))?;
        file.sync_all().map_err(io_at(&self.path))?;
        Ok(())
    }
}

impl Write for Compressed {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        self.encoder.write(data)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.encoder.flush()
    }
}

// ---------------------------------------------------------------------------
// requirements and tools
// ---------------------------------------------------------------------------

/// The ROM zips for this phone in the rom folder, sorted.
pub fn rom_zips(ctx: &Ctx) -> Vec<PathBuf> {
    let folder = ctx.root.join("rom");
    let mut zips: Vec<PathBuf> = std::fs::read_dir(&folder)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| ctx.device.rom_file(&e.file_name().to_string_lossy()))
        .map(|e| e.path())
        .collect();
    zips.sort();
    zips
}

/// The zips in the gapps folder, sorted.
pub fn gapps_zips(ctx: &Ctx) -> Vec<PathBuf> {
    let folder = ctx.root.join("gapps");
    let mut zips: Vec<PathBuf> = std::fs::read_dir(&folder)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().to_lowercase().ends_with(".zip") && e.path().is_file())
        .map(|e| e.path())
        .collect();
    zips.sort();
    zips
}

/// [(name, ok, hint)] for the home page.
pub fn requirements(ctx: &Ctx) -> Vec<(String, bool, String)> {
    let mut out = Vec::new();
    ctx.phone.refresh_tools();
    let shown = |exe: &Option<PathBuf>| exe.as_ref().map(|p| util::show(p));
    let fastboot = ctx.phone.fastboot_exe();
    out.push((
        "fastboot".to_string(),
        fastboot.is_some(),
        shown(&fastboot).unwrap_or_else(|| {
            L!("Android SDK Platform Tools: scaricabili dall'installer", "Android SDK Platform Tools: the installer can download them")
                .to_string()
        }),
    ));
    let adb = ctx.phone.adb_exe();
    out.push(("adb".to_string(), adb.is_some(), shown(&adb).unwrap_or_default()));
    for (name, hint) in ctx.system.missing_requirements() {
        out.push((name, false, hint));
    }
    out.push(("BCD".to_string(), true, ctx.system.bcd_backend().to_string()));
    let dev = ctx.device;
    let title = dev.title();
    if !dev.twrp_name.is_empty() {
        let twrp = ctx.opts.twrp.clone().unwrap_or_else(|| ctx.root.join("twrp").join(dev.twrp_name));
        let name = dev.twrp_name;
        let hint = if twrp.is_file() {
            util::show(&twrp)
        } else {
            Lf!("{name}: l'installer la scarica quando serve", "{name}: the installer downloads it when needed")
        };
        out.push(("TWRP".to_string(), twrp.is_file(), hint));
    } else {
        out.push(("TWRP".to_string(), false, Lf!("non ancora rilasciata per il {title}", "not released yet for the {title}")));
    }
    let roms = match &ctx.opts.rom {
        Some(rom) => vec![rom.clone()],
        None => rom_zips(ctx),
    };
    let hint = if roms.is_empty() {
        L!("metti lo zip e SHA256SUMS nella cartella rom", "put the zip and SHA256SUMS in the rom folder").to_string()
    } else {
        roms.iter().map(|r| util::base_name(r)).collect::<Vec<_>>().join(", ")
    };
    out.push(("ROM".to_string(), !roms.is_empty(), hint));
    // optional: the row tells where a package goes, and is never a missing requirement
    let gapps = match &ctx.opts.gapps {
        Some(zip) => vec![zip.clone()],
        None => gapps_zips(ctx),
    };
    let hint = if ctx.opts.no_gapps {
        L!("senza (--no-gapps)", "none (--no-gapps)").to_string()
    } else if gapps.is_empty() {
        L!(
            "facoltative: l'installer le propone nelle modalità Completa e Pulita",
            "optional: the installer offers them in the Full and Clean modes"
        )
        .to_string()
    } else {
        gapps.iter().map(|g| util::base_name(g)).collect::<Vec<_>>().join(", ")
    };
    out.push((L!("App Google", "Google apps").to_string(), true, hint));
    let admin = ctx.system.is_admin();
    out.push((
        L!("amministratore", "administrator").to_string(),
        admin,
        if admin {
            String::new()
        } else {
            L!("serve per leggere e scrivere il telefono", "needed to read and write the phone").to_string()
        },
    ));
    out
}

fn show_requirements(ctx: &Ctx) {
    for (name, ok, hint) in requirements(ctx) {
        let text = format!("{name}: {}", if hint.is_empty() { "OK" } else { &hint });
        if ok {
            ctx.ui.ok(&text);
        } else {
            ctx.ui.warn(&text);
        }
    }
}

pub fn act_tools(ctx: &mut Ctx) -> Result<()> {
    let ui = ctx.ui.clone();
    ui.step(L!("Strumenti", "Tools"));
    show_requirements(ctx);
    let old = ctx.phone.outdated_tools();
    let (fastboot, adb) = (ctx.phone.fastboot_exe(), ctx.phone.adb_exe());
    if fastboot.is_some() && adb.is_some() && old.is_empty() {
        return Ok(());
    }
    let mut note = "";
    if !old.is_empty() {
        let found = adb.or(fastboot).unwrap_or_default();
        let folder = util::show(found.parent().unwrap_or(Path::new("")));
        let (it, en) = (old.join(" e "), old.join(" and "));
        ui.warn(&Lf!("{it} in {folder} troppo vecchi per la TWRP", "{en} in {folder} too old for TWRP"));
        note = L!(
            "\nQuelli già sul PC restano dove sono: l'installer userà i suoi.",
            "\nThe ones already on the PC stay where they are: the installer will use its own."
        );
    }
    let url = sysdeps::platform_tools_url();
    let tool_dir = util::show(&ctx.system.tool_dir());
    let body = Lf!(
        "fastboot e adb di Google (circa 7 MB) da\n{url}\nin {tool_dir}.",
        "Google's fastboot and adb (about 7 MB) from\n{url}\ninto {tool_dir}."
    ) + note;
    if !ui.confirm(
        L!("Scaricare Platform Tools?", "Download Platform Tools?"),
        &body,
        L!("scarica", "download"),
        Some(L!("annulla", "cancel")),
        None,
        false,
    )? {
        return Ok(());
    }
    let dest = ctx.path(&["platform-tools.zip"]);
    (ctx.download)(&*ui, url, &dest)?;
    ctx.system.install_platform_tools(&dest)?;
    let _ = std::fs::remove_file(&dest);
    ctx.give_back(&ctx.root.join("tools"));
    ctx.phone.refresh_tools();
    if ctx.phone.fastboot_exe().is_none() {
        abort!("{}", L!("fastboot non trovato dopo l'estrazione", "fastboot not found after extraction"));
    }
    ui.ok(&format!("Platform Tools in {tool_dir}"));
    Ok(())
}

pub fn need_admin(ctx: &Ctx) -> Result<()> {
    if !ctx.system.is_admin() {
        abort!(
            "{}",
            L!(
                "Serve l'esecuzione come amministratore (root su Linux e macOS). Riavvia l'installer senza --no-elevate.",
                "Administrator (root on Linux and macOS) rights are needed. Start the installer without --no-elevate."
            )
        );
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// phone disk (mass storage)
// ---------------------------------------------------------------------------

// The unlock and the switch to mass storage are the preparation, done with WPinternals
// on Windows before the installer starts (see the guide): the installer never drives
// WPinternals, it only checks the result.
const MASS_HELP_IT: [&str; 4] = [
    "Collega il telefono già preparato: sbloccato e in mass storage (simbolo USB sullo schermo).",
    "La preparazione si fa prima, con WPinternals su un PC Windows (guida, «Preparazione»);",
    "poi puoi spostare il cavo su qualsiasi computer, anche Linux o un Mac: il telefono resta in mass storage",
    "fino al riavvio.",
];
const MASS_HELP_EN: [&str; 4] = [
    "Connect the prepared phone: unlocked and in mass storage mode (USB symbol on the screen).",
    "The preparation is done first, with WPinternals on a Windows PC (guide, \"Preparation\");",
    "then you may move the cable to any computer, Linux or a Mac too: the phone stays in mass storage until",
    "it restarts.",
];
const NOT_UNLOCKED_IT: &str = "Il telefono non è sbloccato (manca IS_UNLOCKED): fai prima la preparazione con WPinternals su Windows \
(sblocco del bootloader, poi «Switch to Mass Storage Mode»), poi ricollegalo qui. Nessuna scrittura è stata fatta.";
const NOT_UNLOCKED_EN: &str = "The phone is not unlocked (no IS_UNLOCKED): do the preparation with WPinternals on Windows first \
(bootloader unlock, then \"Switch to Mass Storage Mode\"), then connect it here again. Nothing has been written.";

pub fn find_lumia_disks(ctx: &Ctx) -> Result<Vec<Disk>> {
    let mut disks = Vec::new();
    for mut d in ctx.system.list_disks()? {
        sysdeps::read_disk_gpt(&*ctx.system, &mut d);
        if d.gpt.as_ref().is_some_and(|g| g.looks_like_lumia()) {
            disks.push(d);
        }
    }
    Ok(disks)
}

pub fn wait_mass_storage(ctx: &Ctx) -> Result<()> {
    let ui = &*ctx.ui;
    if !find_lumia_disks(ctx)?.is_empty() {
        return Ok(());
    }
    ui.show(L!("Telefono in mass storage", "Phone in mass storage mode"), &lines(L!(&MASS_HELP_IT, &MASS_HELP_EN)));
    wait(ui, None, 2.0, || {
        if !find_lumia_disks(ctx)?.is_empty() {
            return Ok(Some(()));
        }
        let s = ctx.phone.snapshot_opt(false);
        ui.status(&format!(
            "{}{}",
            L!("In attesa del telefono in mass storage… ora: ", "Waiting for the phone in mass storage… now: "),
            mode_text(s.mode)
        ));
        Ok(None)
    })?;
    Ok(())
}

/// The partition of the phone with this name.
pub fn need_part(d: &Disk, name: &str) -> Result<gpt::Partition> {
    match d.gpt.as_ref().and_then(|g| g.by_name(name)) {
        Some(p) => Ok(p.clone()),
        None => Err(Error::Abort(Lf!("Il telefono non ha la partizione {name}.", "The phone has no {name} partition."))),
    }
}

pub fn select_disk(ctx: &mut Ctx, need_unlocked: bool) -> Result<Disk> {
    let ui = ctx.ui.clone();
    need_admin(ctx)?;
    wait_mass_storage(ctx)?;
    let mut disks = find_lumia_disks(ctx)?;
    let d = if disks.len() == 1 {
        disks.remove(0)
    } else {
        let options: Vec<Choice> = disks.iter().map(|x| Choice::new(x.ident.clone(), x.label())).collect();
        match ui.choose(L!("Quale telefono?", "Which phone?"), L!("Più dischi Lumia collegati.", "More than one Lumia disk."), &options)? {
            Some(i) if i < disks.len() => disks.swap_remove(i),
            _ => return Err(Error::Cancelled),
        }
    };
    let Some(g) = d.gpt.clone() else { return Err(Error::Abort(d.gpt_error.clone().unwrap_or_default())) };
    let unlocked = g.by_name("IS_UNLOCKED").is_some();
    let model = disk_model(ctx, &d);
    let (guid, count) = (&g.disk_guid, g.partitions.len());
    let (model_it, model_en) =
        (model.clone().unwrap_or_else(|| "non leggibile".into()), model.clone().unwrap_or_else(|| "unreadable".into()));
    let shown = vec![
        d.label(),
        Lf!("modello {model_it} (DPP)", "model {model_en} (DPP)"),
        Lf!("GPT {guid}, {count} partizioni", "GPT {guid}, {count} partitions"),
        if unlocked {
            L!("sbloccato con WPinternals (IS_UNLOCKED presente)", "unlocked with WPinternals (IS_UNLOCKED present)")
        } else {
            L!("NON sbloccato: manca IS_UNLOCKED", "NOT unlocked: IS_UNLOCKED missing")
        }
        .to_string(),
        if g.has_android() {
            L!("partizioni Android presenti", "Android partitions present")
        } else {
            L!("nessuna partizione Android (Windows intatto)", "no Android partitions (Windows intact)")
        }
        .to_string(),
    ];
    ui.show(L!("Telefono trovato", "Phone found"), &shown);
    android::check_model(ctx, model.as_deref(), "DPP")?;
    if (need_unlocked || ctx.require_unlocked) && !unlocked {
        abort!("{}", L!(NOT_UNLOCKED_IT, NOT_UNLOCKED_EN));
    }
    ctx.disk = Some(d.clone());
    ctx.state.set_phone(
        &g.disk_guid,
        json!({"size": d.size, "model": d.model, "unlocked": unlocked, "device": ctx.device.codename, "rm": model}),
    );
    Ok(d)
}

/// RM code from DPP Nokia/product.dat, read raw from the phone in mass storage, or None.
pub fn disk_model(ctx: &Ctx, d: &Disk) -> Option<String> {
    let p = d.gpt.as_ref()?.by_name("DPP")?;
    if p.size() > 64 * 1024 * 1024 {
        return None;
    }
    let mut raw = ctx.system.open_raw(d, false).ok()?;
    let data = gpt::read_at(&mut raw, p.offset(), p.size() as usize).ok()?;
    android::model_from_dpp(data)
}

// ---------------------------------------------------------------------------
// backup
// ---------------------------------------------------------------------------

pub fn act_backup(ctx: &mut Ctx, full: Option<bool>) -> Result<()> {
    let ui = ctx.ui.clone();
    ui.step(L!("Backup del telefono", "Phone backup"));
    let d = select_disk(ctx, false)?;
    let g = d.gpt.clone().unwrap_or_else(|| unreachable!("select_disk gives a disk with a GPT"));
    let free = ctx.system.free_space(&ctx.work).map_err(io_at(&ctx.work))?;
    let full = match full {
        Some(full) => full,
        None => {
            let (work, free_text, size_text) = (util::show(&ctx.work), human_size(free), human_size(d.size));
            let answers = ui.form(
                "Backup",
                &Lf!(
                    "Spazio libero in {work}: {free_text}. Le partizioni piccole (GPT, DPP, modem, UEFI, EFIESP…) si salvano sempre.",
                    "Free space in {work}: {free_text}. Small partitions (GPT, DPP, modem, UEFI, EFIESP…) are always saved."
                ),
                &[Field::new(
                    "full",
                    FieldKind::Toggle(true),
                    L!("Immagine completa compressa", "Full compressed image"),
                    Lf!(
                        "{size_text} letti, 20-60 minuti; serve per tornare a Windows esattamente com'era",
                        "reads {size_text}, 20-60 minutes; needed to get Windows back exactly as it was"
                    ),
                )],
                L!("inizia", "start"),
            )?;
            answers.ok_or(Error::Cancelled)?.flag("full")
        }
    };
    if full && free < d.size / 3 {
        ui.warn(L!("Lo spazio libero potrebbe non bastare per l'immagine completa.", "Free space may not be enough for the full image."));
    }
    let busy = ctx.system.unmount_all(&d).join(", ");
    if !busy.is_empty() {
        abort!(
            "{}",
            Lf!(
                "Partizioni ancora montate: {busy}. Chiudi le finestre che le usano.",
                "Partitions still mounted: {busy}. Close the windows using them."
            )
        );
    }
    let out = ctx.path(&["backups", &format!("telefono-{}", stamp())]);
    let parts_dir = out.join("partizioni");
    std::fs::create_dir_all(&parts_dir).map_err(io_at(&parts_dir))?;
    let partitions: Vec<Value> = g
        .partitions
        .iter()
        .map(|p| json!({"index": p.index, "name": p.name, "first": p.first, "last": p.last, "type": p.type_guid, "guid": p.part_guid, "attrs": p.attrs}))
        .collect();
    write_json(
        &out.join("gpt.json"),
        &json!({"disk": d.ident, "size": d.size, "model": d.model, "disk_guid": g.disk_guid, "partitions": partitions}),
    )?;
    let mut raw = ctx.system.open_raw(&d, false).map_err(io_at(&d.raw))?;
    let create = |path: &Path| std::fs::File::create(path).map_err(io_at(path));
    read_range(&*ui, &mut raw, 0, 34 * gpt::SECTOR, &mut create(&out.join("gpt-primaria.bin"))?, "GPT", None)?;
    read_range(
        &*ui,
        &mut raw,
        d.size - 33 * gpt::SECTOR,
        33 * gpt::SECTOR,
        &mut create(&out.join("gpt-secondaria.bin"))?,
        "GPT backup",
        None,
    )?;
    let small: Vec<&gpt::Partition> = g.partitions.iter().filter(|p| p.size() < SMALL_PART).collect();
    let count = small.len();
    let mut hashes = Vec::new();
    for (i, p) in small.iter().enumerate() {
        ui.check_cancel()?;
        let mut h = Sha256::new();
        let mut o = create(&parts_dir.join(format!("{}.img", p.name)))?;
        read_range(&*ui, &mut raw, p.offset(), p.size(), &mut o, &format!("{}/{count} {}", i + 1, p.name), Some(&mut h))?;
        hashes.push(util::hex(&h.finalize()));
    }
    ui.ok(&Lf!("{count} partizioni piccole salvate", "{count} small partitions saved"));
    // read them again: a USB glitch must not go unnoticed
    ui.info(L!("Rilettura di controllo delle partizioni piccole…", "Reading the small partitions again to check them…"));
    for (p, first) in small.iter().zip(&hashes) {
        let mut h = Sha256::new();
        let name = &p.name;
        read_range(&*ui, &mut raw, p.offset(), p.size(), &mut std::io::sink(), &Lf!("controllo {name}", "check {name}"), Some(&mut h))?;
        if util::hex(&h.finalize()) != *first {
            abort!(
                "{}",
                Lf!("{name}: due letture diverse. Cavo o porta USB instabili.", "{name}: two different reads. Unstable USB cable or port.")
            );
        }
    }
    ui.ok(L!("letture identiche", "reads match"));
    if full {
        let mut c = Compressed::new(&out.join(format!("lumia-{}-full.img", ctx.device.codename)))?;
        let kind = c.kind;
        ui.info(&Lf!("Immagine completa ({kind})…", "Full image ({kind})…"));
        let path = c.path.clone();
        let copied = read_range(&*ui, &mut raw, 0, d.size, &mut c, L!("immagine completa", "full image"), None);
        let closed = c.close();
        copied?;
        closed?;
        ui.ok(&format!("{} {}", util::base_name(&path), human_size(std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0))));
    }
    drop(raw);
    write_manifest(&out, "SHA256SUMS")?;
    ctx.give_back(&out);
    ctx.state.mark("backup", json!({"path": util::show(&out), "full": full}));
    let shown = util::show(&out);
    ui.ok(&format!("Backup in {shown}"));
    ui.warn(L!(
        "Contiene dati personali e del modem (DPP, MODEM_FS*): non pubblicarlo.",
        "It contains personal and modem data (DPP, MODEM_FS*): do not publish it."
    ));
    Ok(())
}

// ---------------------------------------------------------------------------
// firmware
// ---------------------------------------------------------------------------

const FW_SUFFIXES: [&str; 3] = [".mbn", ".acdb", ".mdt"];

fn is_fw(name: &str) -> bool {
    let n = name.to_lowercase();
    if FW_SUFFIXES.iter().any(|s| n.ends_with(s)) || n.contains("wlan") || n.contains("wcnss") {
        return true;
    }
    let b = n.as_bytes();
    b.len() > 4 && b[b.len() - 4] == b'.' && b[b.len() - 3] == b'b' && b[b.len() - 2].is_ascii_digit() && b[b.len() - 1].is_ascii_digit()
}

fn copy_firmware(ui: &dyn Ui, dir: &Path, mainos: &Path, stock: &Path, n: &mut u64) -> Result<()> {
    ui.check_cancel()?;
    let mut entries: Vec<std::fs::DirEntry> = std::fs::read_dir(dir).into_iter().flatten().flatten().collect();
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        let Ok(kind) = entry.file_type() else { continue };
        if kind.is_dir() {
            if name.to_lowercase() != "winsxs" {
                copy_firmware(ui, &path, mainos, stock, n)?;
            }
        } else if is_fw(&name) && !(kind.is_symlink() && path.is_dir()) {
            let rel = path.strip_prefix(mainos).unwrap_or(&path);
            let dst = stock.join(rel);
            if let Some(parent) = dst.parent() {
                std::fs::create_dir_all(parent).map_err(io_at(parent))?;
            }
            copy_file(&path, &dst)?;
            *n += 1;
            ui.status(&util::show(rel));
        }
    }
    Ok(())
}

pub fn act_firmware(ctx: &mut Ctx) -> Result<()> {
    let ui = ctx.ui.clone();
    ui.step(L!("Estrazione firmware da Windows", "Firmware extraction from Windows"));
    let d = select_disk(ctx, false)?;
    let out = ctx.path(&["private", &format!("firmware-{}", stamp())]);
    for sub in ["stock", "split", "acpi", "registro"] {
        let dir = out.join(sub);
        std::fs::create_dir_all(&dir).map_err(io_at(&dir))?;
    }
    let system = ctx.system.clone();
    with_mounted(&*system, &d, &need_part(&d, "PLAT")?, "vfat", false, |plat| {
        let shown = util::show(plat);
        ui.info(&Lf!("PLAT (ACPI) da {shown}", "PLAT (ACPI) from {shown}"));
        copy_tree(plat, &out.join("acpi"))
    })?;
    let stock = out.join("stock");
    let n = with_mounted(&*system, &d, &need_part(&d, "MainOS")?, "ntfs", false, |mainos| {
        let Some(win) = ci_find(mainos, "Windows") else {
            abort!("{}", L!("Cartella Windows assente in MainOS", "No Windows folder in MainOS"));
        };
        let shown = util::show(&win);
        ui.info(&Lf!("Ricerca firmware in {shown}…", "Looking for firmware in {shown}…"));
        let mut n = 0u64;
        copy_firmware(&*ui, &win, mainos, &stock, &mut n)?;
        ui.ok(&Lf!("{n} file di firmware e calibrazione", "{n} firmware and calibration files"));
        for hive in ["SYSTEM", "SOFTWARE"] {
            match ci_find(&win, &format!("System32/config/{hive}")) {
                Some(p) => copy_file(&p, &out.join("registro").join(hive))?,
                None => ui.warn(&Lf!("registro {hive} non trovato", "registry {hive} not found")),
            }
        }
        Ok(n)
    })?;
    let found = walk_files(&stock);
    for (win_name, pil) in images::PIL_NAMES {
        let wanted = format!("{win_name}.mbn");
        let Some((_, hit)) = found.iter().rev().find(|(_, p)| util::base_name(p).to_lowercase() == wanted) else {
            ui.warn(&format!("{win_name}.mbn {}", L!("non trovato", "not found")));
            continue;
        };
        match images::pil_split(hit, &out.join("split"), pil) {
            Ok(files) if files.len() == 1 => ui.ok(&format!("{win_name}.mbn -> {pil}.b00")),
            Ok(files) => ui.ok(&format!("{win_name}.mbn -> {pil}.mdt + {} .bNN", files.len() - 1)),
            Err(e) => ui.warn(&format!("{win_name}.mbn: {e}")),
        }
    }
    write_manifest(&out, "SHA256SUMS")?;
    ctx.give_back(&out);
    ctx.state.mark("firmware", json!({"path": util::show(&out), "files": n}));
    ui.ok(&format!("Firmware in {}", util::show(&out)));
    ui.warn(L!(
        "File Nokia/Microsoft e dati del telefono: non vanno nei repository pubblici.",
        "Nokia/Microsoft files and phone data: keep them out of public repositories."
    ));
    Ok(())
}

// ---------------------------------------------------------------------------
// boot chain
// ---------------------------------------------------------------------------

pub struct EfiespLayout {
    pub bcd: PathBuf,
    pub bootdir: PathBuf,
    pub bootarm: PathBuf,
}

pub fn efiesp_layout(root: &Path) -> Result<EfiespLayout> {
    let found = [
        ("bcd", ci_find(root, "EFI/Microsoft/Boot/BCD")),
        ("bootdir", ci_find(root, "Windows/System32/Boot")),
        ("bootarm", ci_find(root, "EFI/Boot/bootarm.efi")),
    ];
    let missing = found.iter().filter(|(_, v)| v.is_none()).map(|(k, _)| *k).collect::<Vec<_>>().join(", ");
    match found {
        [(_, Some(bcd)), (_, Some(bootdir)), (_, Some(bootarm))] => Ok(EfiespLayout { bcd, bootdir, bootarm }),
        _ => Err(Error::Abort(Lf!("EFIESP inattesa, mancano: {missing}", "Unexpected EFIESP, missing: {missing}"))),
    }
}

/// Boot options. In the Full mode Windows is erased afterwards: Android only, no menu.
pub fn chain_options(ctx: &Ctx, view: &bcd::BcdView, for_full: bool) -> Result<(String, bcd::Options)> {
    let ui = &*ctx.ui;
    let entries = ctx.kit.lk1st_entries();
    if entries.is_empty() {
        let title = ctx.device.title();
        abort!("{}", Lf!("Il kit non contiene lk1st per il {title}.", "The kit holds no lk1st for the {title}."));
    }
    let variants: Vec<Choice> = entries
        .iter()
        .map(|e| {
            let missing = if ctx.kit.check(e) { "" } else { L!(" — FILE MANCANTE O DIVERSO", " — FILE MISSING OR CHANGED") };
            Choice::new(e.title(), format!("{}{missing}", e.note()))
        })
        .collect();
    let has_win = view.windows().is_some() && !for_full;
    let mut note = L!(
        "Il tasto volume su all'accensione apre sempre la modalità flash: è la via di recupero e non viene mai cambiato.",
        "Holding volume up at power-on always opens flash mode: it is the way back and is never changed."
    )
    .to_string();
    if for_full {
        note.push('\n');
        note.push_str(L!(
            "Installazione completa: Windows verrà cancellato, quindi Android parte all'accensione ed è l'unico sistema.",
            "Full install: Windows will be erased, so Android starts at power-on and is the only system."
        ));
    }
    let fields = [
        Field::new("variant", FieldKind::Select(variants, 0), "lk1st", ""),
        Field::new(
            "android_default",
            FieldKind::Toggle(true),
            L!("Avvia Android all'accensione", "Start Android at power-on"),
            L!("altrimenti parte Windows e Android resta nel menu", "otherwise Windows starts and Android stays in the menu"),
        )
        .disabled(for_full),
        Field::new(
            "voldown",
            FieldKind::Toggle(has_win),
            L!("Volume giù → l'altro sistema", "Volume down → the other system"),
            L!("al posto di «Reset My Phone»", "instead of \"Reset My Phone\""),
        )
        .disabled(!has_win),
        Field::new(
            "android_only",
            FieldKind::Toggle(!has_win),
            L!("Solo Android", "Android only"),
            L!("quando Windows è già stato rimosso", "when Windows has already been removed"),
        )
        .disabled(for_full),
        Field::new("timeout", FieldKind::Number(0), L!("Attesa del menu (s)", "Menu timeout (s)"), L!("0 = nessun menu", "0 = no menu")),
    ];
    let r = ui.form(L!("Opzioni di avvio", "Boot options"), &note, &fields, L!("anteprima", "preview"))?.ok_or(Error::Cancelled)?;
    let android_only = r.flag("android_only");
    let opts = bcd::Options {
        default_android: r.flag("android_default"),
        timeout: r.number("timeout").clamp(0, 30) as u64,
        voldown: r.flag("voldown") && !android_only,
        android_only,
    };
    let variant = entries.get(r.index("variant")).unwrap_or(&entries[0]).id().to_string();
    Ok((variant, opts))
}

struct ChainDone {
    backup: PathBuf,
    variant: String,
    opts: bcd::Options,
    entry: Option<String>,
}

fn relative(path: &Path, root: &Path) -> String {
    path.strip_prefix(root).unwrap_or(path).to_string_lossy().replace('\\', "/")
}

fn write_new_bcd(ctx: &Ctx, backend: &str, src: &Path, dst: &Path, plan: &bcd::Plan) -> Result<()> {
    #[cfg(windows)]
    if backend == "bcdedit" {
        let ui = ctx.ui.clone();
        bcd::write_bcdedit(src, dst, plan, &mut |args| sysdeps::windows::run_bcdedit(args), Some(&mut |text| ui.detail(text)))?;
        return Ok(());
    }
    let _ = (ctx, backend);
    bcd::write_builtin(src, dst, plan)?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn chain_on_efiesp(
    ctx: &mut Ctx,
    d: &Disk,
    part: &gpt::Partition,
    root: &Path,
    for_full: bool,
    backend: &str,
    shim: &Entry,
) -> Result<ChainDone> {
    let ui = ctx.ui.clone();
    let lay = efiesp_layout(root)?;
    let before = bcd::BcdView::open(&lay.bcd)?;
    ui.show(L!("BCD attuale", "Current BCD"), &before.summary());
    let (variant, opts) = chain_options(ctx, &before, for_full)?;
    let lk = ctx.kit.lk1st(Some(&variant)).filter(|lk| ctx.kit.check(lk));
    let Some(lk) = lk else {
        abort!("{}", Lf!("lk1st {variant}: file mancante o diverso", "lk1st {variant}: file missing or changed"));
    };
    let lk_path = ctx.kit.path(lk.path());
    let elf = images::check_bootshim_elf(&lk_path).map_err(io_at(&lk_path))?;
    if !elf.ok {
        abort!("lk1st: {}", elf.errors.join("; "));
    }
    let entry = elf.entry.unwrap_or(0);
    let pinned = lk.get("entry");
    if !pinned.is_empty() && u32::from_str_radix(pinned.trim_start_matches("0x").trim_start_matches("0X"), 16).ok() != Some(entry) {
        abort!(
            "{}",
            Lf!(
                "lk1st {variant}: ingresso 0x{entry:08x}, il kit dice {pinned}",
                "lk1st {variant}: entry 0x{entry:08x}, the kit says {pinned}"
            )
        );
    }
    ui.ok(&Lf!(
        "lk1st {variant}: ELF valido per BootShim, ingresso 0x{entry:08x}",
        "lk1st {variant}: ELF valid for BootShim, entry 0x{entry:08x}"
    ));
    if lk.get("status") != "verified" {
        let name = ctx.device.name;
        ui.warn(&Lf!(
            "lk1st {variant} non è mai stato provato su un {name}. Se il telefono non arriva a fastboot: \
             volume su all'accensione apre la modalità flash; da lì WPinternals porta il telefono in mass storage e \
             «Ripristino EFIESP» rimette il backup.",
            "lk1st {variant} has never been tried on a {name}. If the phone does not reach fastboot: \
             volume up at power-on opens flash mode; from there WPinternals switches the phone to mass storage and \
             \"Restore EFIESP\" puts the backup back."
        ));
    }

    // backup: files, raw partition image, manifest, info
    let bk = ctx.path(&["backups", &format!("efiesp-{}", stamp())]);
    let bk_text = util::show(&bk);
    ui.info(&Lf!("Backup di EFIESP in {bk_text}", "EFIESP backup in {bk_text}"));
    copy_tree(root, &bk.join("EFIESP"))?;
    manifest_to(&bk.join("EFIESP"), &bk.join("EFIESP.sha256"))?;
    flush_all();
    {
        let mut raw = ctx.system.open_raw(d, false).map_err(io_at(&d.raw))?;
        let image = bk.join("efiesp-partition.img");
        let mut o = std::fs::File::create(&image).map_err(io_at(&image))?;
        read_range(&*ui, &mut raw, part.offset(), part.size(), &mut o, L!("immagine EFIESP", "EFIESP image"), None)?;
    }
    let old_lk = ci_find(root, "emmc_appsboot.mbn");
    let info = json!({
        "date": stamp(),
        "disk_guid": d.gpt.as_ref().map(|g| g.disk_guid.clone()).unwrap_or_default(),
        "partition_offset": part.offset(),
        "partition_size": part.size(),
        "variant": variant,
        "bcd": relative(&lay.bcd, root),
        "bootdir": relative(&lay.bootdir, root),
        "had_bootshim": ci_find(&lay.bootdir, "bootshim.efi").is_some(),
        "had_lk": old_lk.is_some(),
        "options": opts.to_json(),
        "backend": backend,
    });
    write_json(&bk.join("info.json"), &info)?;
    write_text(&bk.join("BCD-originale.txt"), &format!("{}\n", before.summary().join("\n")))?;

    // new BCD, written next to the backup and checked before it goes to the phone
    let plan = bcd::Plan::new(&before, &opts)?;
    let new_bcd = bk.join("BCD.new");
    write_new_bcd(ctx, backend, &lay.bcd, &new_bcd, &plan)?;
    let after = bcd::BcdView::open(&new_bcd)?;
    let (guid, errors) = bcd::verify(&before, &after, &plan);
    if !errors.is_empty() {
        for e in &errors {
            ui.error(e);
        }
        abort!(
            "{}",
            L!(
                "Il nuovo BCD non corrisponde al piano: niente è stato scritto sul telefono.",
                "The new BCD does not match the plan: nothing was written to the phone."
            )
        );
    }
    write_text(&bk.join("BCD-nuovo.txt"), &format!("{}\n", after.summary().join("\n")))?;
    let mut shown = after.summary();
    let (entry_id, kind) = (guid.clone().unwrap_or_default(), plan.template_kind);
    shown.push(Lf!("voce {entry_id}, device copiato da {kind}", "entry {entry_id}, device copied from {kind}"));
    ui.show(L!("Nuovo BCD (verificato)", "New BCD (verified)"), &shown);
    ctx.give_back(&bk);
    let sure = ui.confirm(
        L!("Scrivere su EFIESP?", "Write to EFIESP?"),
        L!(
            "Verranno scritti BootShim, lk1st e il nuovo BCD. Windows per ora resta intatto; il backup è pronto per il ripristino.",
            "BootShim, lk1st and the new BCD will be written. Windows stays intact for now; the backup is ready for a restore."
        ),
        L!("installa", "install"),
        Some(L!("annulla", "cancel")),
        Some(L!("INSTALLA", "INSTALL")),
        true,
    )?;
    if !sure {
        return Err(Error::Cancelled);
    }
    let targets = [
        (ctx.kit.path(shim.path()), lay.bootdir.join("bootshim.efi")),
        (lk_path, old_lk.unwrap_or_else(|| root.join("emmc_appsboot.mbn"))),
        (new_bcd, lay.bcd.clone()),
    ];
    for (src, dst) in &targets {
        copy_data(src, dst)?;
        fsync_file(dst);
        let rel = util::show(dst.strip_prefix(root).unwrap_or(dst));
        ui.info(&Lf!("scritto {rel}", "wrote {rel}"));
    }
    flush_all();
    for (src, dst) in &targets {
        if file_hash(src)? != file_hash(dst)? {
            let dst = util::show(dst);
            abort!(
                "{}",
                Lf!(
                    "Verifica fallita su {dst}. Ripristina EFIESP dal backup {bk_text}.",
                    "Check failed on {dst}. Restore EFIESP from the backup {bk_text}."
                )
            );
        }
    }
    ui.ok(L!("File su EFIESP identici al kit", "Files on EFIESP match the kit"));
    Ok(ChainDone { backup: bk, variant, opts, entry: guid })
}

pub fn act_chain(ctx: &mut Ctx, for_full: bool) -> Result<()> {
    let ui = ctx.ui.clone();
    ui.step(L!("Catena di avvio: BootShim + lk1st", "Boot chain: BootShim + lk1st"));
    let backend = ctx.system.bcd_backend();
    let shim = ctx.kit.bootshim();
    if !ctx.kit.check(&shim) {
        abort!(
            "{}",
            L!(
                "BootShim del kit mancante o diverso dall'originale elf-loader-pre3.",
                "The kit's BootShim is missing or not the original elf-loader-pre3."
            )
        );
    }
    let d = select_disk(ctx, true)?;
    let part = need_part(&d, "EFIESP")?;
    let system = ctx.system.clone();
    let done = with_mounted(&*system, &d, &part, "vfat", true, |root| chain_on_efiesp(ctx, &d, &part, root, for_full, backend, &shim))?;
    ctx.state.mark(
        "chain",
        json!({"backup": util::show(&done.backup), "variant": done.variant, "options": done.opts.to_json(), "entry": done.entry}),
    );
    ui.ok(L!("Catena di avvio installata.", "Boot chain installed."));
    let go_on = ui.confirm(
        L!("Riavviare e verificare?", "Restart and check?"),
        L!(
            "Ora il telefono va riavviato: l'installer aspetta lk1st in fastboot.",
            "The phone now needs a restart: the installer waits for lk1st in fastboot."
        ),
        L!("continua", "continue"),
        Some(L!("più tardi", "later")),
        None,
        false,
    )?;
    if go_on {
        act_verify_lk1st(ctx, 300.0)?;
    }
    Ok(())
}

fn manifest_to(folder: &Path, manifest_path: &Path) -> Result<()> {
    let mut text = String::new();
    for (rel, path) in walk_files(folder) {
        text.push_str(&format!("{}  ./{rel}\n", file_hash(&path)?));
    }
    write_text(manifest_path, &text)
}

// ---------------------------------------------------------------------------
// restart and lk1st
// ---------------------------------------------------------------------------

const REBOOT_HELP_IT: [&str; 5] = [
    "Riavvia il telefono:",
    " • da WPinternals esci dalla modalità mass storage, oppure",
    " • tieni premuti accensione + volume giù per circa 10 s, finché vibra.",
    "Compare il testo di BootShim, poi lo schermo resta fermo: è lk1st in fastboot.",
    "Recupero: volume su tenuto all'accensione = modalità flash (WPinternals).",
];
const REBOOT_HELP_EN: [&str; 5] = [
    "Restart the phone:",
    " • leave mass storage mode in WPinternals, or",
    " • hold power + volume down for about 10 s, until it vibrates.",
    "BootShim text appears, then the screen stays still: that is lk1st in fastboot.",
    "Recovery: hold volume up at power-on = flash mode (WPinternals).",
];

fn or_unknown(text: String) -> String {
    if text.is_empty() {
        "?".to_string()
    } else {
        text
    }
}

/// Waits for a fastboot device; explains the modes seen on the way.
pub fn wait_fastboot(ctx: &Ctx, timeout: f64, help_lines: Option<Vec<String>>) -> Result<String> {
    let ui = &*ctx.ui;
    if ctx.phone.fastboot_exe().is_none() {
        abort!("{}", L!("fastboot non trovato: usa «Strumenti».", "fastboot not found: use \"Tools\"."));
    }
    if !ctx.phone.fastboot_serials().is_empty() {
        return Ok(or_unknown(ctx.phone.getvar("product").unwrap_or_default()));
    }
    if let Some(help) = help_lines {
        ui.show(L!("Riavvio", "Restart"), &help);
    }
    let mut seen: Vec<&'static str> = Vec::new();
    let mut out_of_reach = false;
    let found = wait(ui, Some(timeout), 1.5, || {
        let s = ctx.phone.snapshot();
        if !seen.contains(&s.mode) {
            seen.push(s.mode);
            let detail = if s.detail.is_empty() { String::new() } else { format!(" ({})", s.detail) };
            ui.info(&format!("{}{}{detail}", L!("visto: ", "seen: "), mode_text(s.mode)));
            if !s.problem.is_empty() {
                ui.warn(&s.problem);
            }
        }
        if s.mode == "fastboot" {
            // fastboot gave the product ("?" when it has none): the phone answers
            if !s.detail.is_empty() {
                return Ok(Some(s.detail));
            }
            // only the USB ids say fastboot: the program itself does not reach the phone
            if !out_of_reach {
                out_of_reach = true;
                ui.warn(fastboot_out_of_reach());
            }
            ui.status(L!("Attesa che fastboot raggiunga il telefono…", "Waiting for fastboot to reach the phone…"));
            return Ok(None);
        }
        if s.mode == "edl" {
            abort!(
                "{}",
                L!(
                    "Il telefono è finito in Qualcomm 9008: la catena non è partita. Tieni premuto accensione + volume giù 10 s per riavviarlo, \
                     poi volume su all'accensione (modalità flash) e ripristina EFIESP dal backup.",
                    "The phone ended in Qualcomm 9008: the chain did not start. Hold power + volume down for 10 s to restart it, \
                     then volume up at power-on (flash mode) and restore EFIESP from the backup."
                )
            );
        }
        ui.status(&format!("{}{}", L!("Attesa di fastboot… ora: ", "Waiting for fastboot… now: "), mode_text(s.mode)));
        Ok(None)
    })?;
    match found {
        Some(product) => Ok(product),
        None if out_of_reach => Err(Error::Abort(fastboot_out_of_reach().to_string())),
        None => Err(Error::Abort(
            L!(
                "fastboot non è comparso. Se lo schermo mostra un punto esclamativo o «Cannot load this LK image», annota il messaggio \
                 e ripristina EFIESP; su Windows controlla anche il driver USB (Google USB Driver).",
                "fastboot did not appear. If the screen shows an exclamation mark or \"Cannot load this LK image\", note the message \
                 and restore EFIESP; on Windows also check the USB driver (Google USB Driver)."
            )
            .to_string(),
        )),
    }
}

/// The USB ids show the phone in fastboot, but the fastboot program lists no device.
fn fastboot_out_of_reach() -> &'static str {
    if sysdeps::IS_WINDOWS {
        L!(
            "Il telefono è in fastboot ma il programma fastboot non lo raggiunge: a Windows manca il driver. Installa «Google, Inc. - \
             Android Bootloader Interface» da Windows Update (Impostazioni → Windows Update → Opzioni avanzate → Aggiornamenti \
             facoltativi → Aggiornamenti driver), oppure scegli a mano «Android Bootloader Interface» del Google USB Driver in \
             Gestione dispositivi. L'installer prosegue da solo appena fastboot risponde.",
            "The phone is in fastboot but the fastboot program cannot reach it: Windows has no driver for it. Install \"Google, Inc. - \
             Android Bootloader Interface\" from Windows Update (Settings → Windows Update → Advanced options → Optional updates → \
             Driver updates), or pick \"Android Bootloader Interface\" of the Google USB Driver by hand in Device Manager. The \
             installer goes on by itself as soon as fastboot answers."
        )
    } else {
        L!(
            "Il telefono è in fastboot ma il programma fastboot non lo raggiunge: controlla che nessun altro programma lo stia usando \
             (un altro fastboot o adb), poi stacca e riattacca il cavo. L'installer prosegue da solo appena fastboot risponde.",
            "The phone is in fastboot but the fastboot program cannot reach it: check that no other program is using it (another \
             fastboot or adb), then unplug the cable and plug it in again. The installer goes on by itself as soon as fastboot answers."
        )
    }
}

fn is_lk(product: &str) -> bool {
    product.starts_with("lk1st") || product.starts_with("lk2nd")
}

pub fn act_verify_lk1st(ctx: &mut Ctx, timeout: f64) -> Result<()> {
    let ui = ctx.ui.clone();
    ui.step(L!("Verifica di lk1st", "lk1st check"));
    let product = wait_fastboot(ctx, timeout, Some(lines(L!(&REBOOT_HELP_IT, &REBOOT_HELP_EN))))?;
    let out = ctx.path(&["logs", &format!("lk1st-{}", stamp())]);
    std::fs::create_dir(&out).map_err(io_at(&out))?;
    let (_rc, txt) = ctx.phone.fastboot(&["getvar", "all"], 30.0);
    write_text(&out.join("getvar-all.txt"), &txt)?;
    let (rc, _) = ctx.phone.fastboot(&["oem", "log"], 30.0);
    if rc == 0 {
        ctx.phone.fastboot(&["get_staged", &util::show(&out.join("lk1st.log"))], 30.0);
    }
    let usb: String = ctx.system.usb_devices().iter().map(|u| format!("{} {} {}\n", u.id(), u.name, u.status)).collect();
    write_text(&out.join("usb.txt"), &usb)?;
    let keys = ["product", "version-bootloader", "version", "unlocked", "hw-revision", "serialno"];
    let mut shown: Vec<String> = txt
        .lines()
        .filter(|l| {
            let plain = l.replace("(bootloader)", "");
            keys.iter().any(|k| plain.trim().starts_with(&format!("{k}:")))
        })
        .map(|l| l.rsplit("(bootloader)").next().unwrap_or(l).trim().to_string())
        .collect();
    if shown.is_empty() {
        shown.push(product.clone());
    }
    ui.show("fastboot getvar", &shown);
    ctx.give_back(&out);
    if !is_lk(&product) {
        ui.warn(&Lf!("product={product}: non sembra lk1st", "product={product}: does not look like lk1st"));
    }
    let shown = util::show(&out);
    ctx.state.mark("lk1st", json!({"product": product, "log": shown}));
    ui.ok(&Lf!("lk1st risponde ({product}). Log in {shown}", "lk1st answers ({product}). Logs in {shown}"));
    Ok(())
}

// ---------------------------------------------------------------------------
// boot an image in RAM
// ---------------------------------------------------------------------------

/// What "Boot in RAM" starts.
#[derive(Clone, Debug, PartialEq)]
pub enum BootChoice {
    /// A test kernel of the kit, by its id.
    Kit(String),
    File(PathBuf),
    /// A path the person types.
    Ask,
}

fn boot_choices(ctx: &Ctx) -> Vec<(BootChoice, Choice)> {
    let mut opts = Vec::new();
    for e in ctx.kit.boot_images() {
        let ok = ctx.kit.check(&e);
        let missing = if ok { "" } else { L!(" — file mancante o diverso", " — file missing or changed") };
        let badge = match e.get("status") {
            "verified" => L!("provato", "tested"),
            "untested" => L!("non provato", "untested"),
            _ => "",
        };
        opts.push((
            BootChoice::Kit(e.id().to_string()),
            Choice::new(e.title(), format!("{}{missing}", e.note())).disabled(!ok).badge(badge),
        ));
    }
    let folder = ctx.path(&["boot"]);
    let mut names: Vec<String> =
        std::fs::read_dir(&folder).into_iter().flatten().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
    names.sort();
    for name in names.into_iter().filter(|n| n.to_lowercase().ends_with(".img")) {
        opts.push((BootChoice::File(folder.join(&name)), Choice::new(name, L!("dalla cartella work/boot", "from the work/boot folder"))));
    }
    opts.push((
        BootChoice::Ask,
        Choice::new(
            L!("Altro file…", "Other file…"),
            L!("percorso di un boot.img (per esempio quello della build)", "path to a boot.img (for example from the build)"),
        ),
    ));
    opts
}

fn ask_path(ui: &dyn Ui, title: &str, label: &str) -> Result<PathBuf> {
    let r = ui.form(title, "", &[Field::new("path", FieldKind::Text(String::new()), label, "")], L!("avanti", "next"))?;
    match r.map(|r| r.text("path")) {
        Some(text) if !text.trim().is_empty() => Ok(typed_path(&text)),
        _ => Err(Error::Cancelled),
    }
}

pub fn act_boot(ctx: &mut Ctx, choice: Option<BootChoice>) -> Result<()> {
    let ui = ctx.ui.clone();
    ui.step(L!("Avvio in RAM (fastboot boot)", "Boot in RAM (fastboot boot)"));
    let choice = match choice {
        Some(choice) => choice,
        None => {
            let mut all = boot_choices(ctx);
            let options: Vec<Choice> = all.iter().map(|(_, c)| c.clone()).collect();
            let picked = ui.choose(
                L!("Cosa avviare?", "What to boot?"),
                L!(
                    "Niente viene scritto sul telefono: al prossimo riavvio torna lk1st.",
                    "Nothing is written to the phone: the next restart goes back to lk1st."
                ),
                &options,
            )?;
            match picked {
                Some(i) if i < all.len() => all.swap_remove(i).0,
                _ => return Err(Error::Cancelled),
            }
        }
    };
    let mut entry = None;
    let path = match choice {
        BootChoice::Kit(id) => {
            let Some(e) = ctx.kit.boot_images().into_iter().find(|e| e.id() == id) else {
                abort!("{}", Lf!("Il kit non contiene {id}.", "The kit does not hold {id}."));
            };
            let path = ctx.kit.path(e.path());
            entry = Some(e);
            path
        }
        BootChoice::Ask => ask_path(&*ui, L!("File da avviare", "File to boot"), L!("Percorso del boot.img", "Path of the boot.img"))?,
        BootChoice::File(path) => path,
    };
    let shown = util::show(&path);
    if !path.is_file() {
        abort!("{}", Lf!("File non trovato: {shown}", "File not found: {shown}"));
    }
    let bi = images::BootImage::open(&path).map_err(Error::Abort)?;
    let digest = file_hash(&path)?;
    let mut info = bi.lines();
    info.push(format!("sha256   {digest}"));
    ui.show(&util::base_name(&path), &info);
    let product = wait_fastboot(
        ctx,
        300.0,
        Some(lines(&[L!(
            "Porta il telefono in lk1st (fastboot): basta accenderlo con la catena installata.",
            "Bring the phone to lk1st (fastboot): just power it on with the chain installed."
        )])),
    )?;
    ui.info(&format!("fastboot: {product}"));
    let sure = ui.confirm(
        L!("Avviare questa immagine?", "Boot this image?"),
        L!(
            "Il telefono la carica in RAM e la avvia. Se si blocca: accensione tenuta 12 s (la RAM resta, i log si recuperano da lk1st).",
            "The phone loads it into RAM and starts it. If it hangs: hold power for 12 s (RAM is kept, logs can be read from lk1st)."
        ),
        L!("avvia", "boot"),
        Some(L!("annulla", "cancel")),
        None,
        false,
    )?;
    if !sure {
        return Err(Error::Cancelled);
    }
    let (rc, out) = ctx.phone.fastboot(&["boot", &shown], 180.0);
    if rc != 0 {
        abort!("{}{}", L!("fastboot boot non riuscito:\n", "fastboot boot failed:\n"), tail(out.trim(), 600));
    }
    ui.ok(L!("Immagine inviata e avviata", "Image sent and started"));
    let log_dir = ctx.path(&["logs", &format!("boot-{}", stamp())]);
    std::fs::create_dir(&log_dir).map_err(io_at(&log_dir))?;
    write_text(&log_dir.join("image.txt"), &format!("{shown}\nsha256 {digest}\n{}\n", bi.lines().join("\n")))?;
    let result = watch_after_boot(ctx, &log_dir, entry.as_ref())?;
    ctx.give_back(&log_dir);
    ctx.state.mark("boot", json!({"image": util::base_name(&path), "sha256": digest, "result": result, "log": util::show(&log_dir)}));
    Ok(())
}

/// Watches the USB side for 3 minutes; captures the K1 serial log on Linux and macOS.
pub fn watch_after_boot(ctx: &Ctx, log_dir: &Path, entry: Option<&Entry>) -> Result<String> {
    let ui = &*ctx.ui;
    let serial = entry.map(|e| e.get("serial").to_string()).filter(|s| !s.is_empty());
    let mut seen: Vec<&'static str> = Vec::new();
    ui.info(L!("Osservo il telefono (3 minuti, «stop» per finire prima)…", "Watching the phone (3 minutes, \"stop\" to end early)…"));
    let watched = wait(ui, Some(180.0), 1.5, || {
        let s = ctx.phone.snapshot();
        if !seen.contains(&s.mode) {
            seen.push(s.mode);
            ui.info(&format!("{}{}", L!("visto: ", "seen: "), mode_text(s.mode)));
        }
        if serial.as_ref().is_some_and(|serial| s.usb.iter().any(|u| u.id() == *serial)) {
            return Ok(Some("serial"));
        }
        if ["adb", "recovery", "unauthorized", "edl"].contains(&s.mode) {
            return Ok(Some(s.mode));
        }
        if s.mode == "fastboot" && seen.contains(&"none") {
            return Ok(Some("fastboot-again"));
        }
        ui.status(&format!("{}{}", L!("ora: ", "now: "), mode_text(s.mode)));
        Ok(None)
    });
    let r = match watched {
        Ok(r) => r,
        Err(Error::Cancelled) => return Ok(format!("stopped:{}", seen.join(","))),
        Err(e) => return Err(e),
    };
    match r {
        Some("serial") => {
            ui.ok(L!("Il kernel si è presentato sulla seriale USB: è vivo.", "The kernel showed up on USB serial: it is alive."));
            capture_serial(ctx, log_dir)?;
        }
        Some("adb" | "recovery") => {
            ui.ok(L!("Android risponde su adb.", "Android answers on adb."));
            let (_rc, out) = ctx.phone.adb(&["shell", "dmesg"], 30.0);
            write_text(&log_dir.join("dmesg.txt"), &out)?;
            let shown = util::show(log_dir);
            ui.info(&Lf!("dmesg salvato in {shown}", "dmesg saved in {shown}"));
        }
        Some("fastboot-again") => ui.warn(L!(
            "Il telefono è tornato in lk1st: il kernel si è riavviato. Usa «Log del boot precedente».",
            "The phone went back to lk1st: the kernel restarted. Use \"Previous boot log\"."
        )),
        Some("edl") => ui.error(L!(
            "Qualcomm 9008 dopo l'avvio: accensione + volume giù 10 s per uscirne.",
            "Qualcomm 9008 after booting: power + volume down for 10 s to leave it."
        )),
        _ => ui.warn(L!(
            "Nessun segno dal telefono via USB. Guarda lo schermo; se è bloccato, accensione 12 s e poi «Log del boot precedente».",
            "No sign from the phone over USB. Look at the screen; if it is stuck, hold power 12 s, then \"Previous boot log\"."
        )),
    }
    Ok(r.unwrap_or("no-usb").to_string())
}

#[cfg(not(unix))]
pub fn capture_serial(ctx: &Ctx, _log_dir: &Path) -> Result<()> {
    ctx.ui.info(L!(
        "Su Windows apri la porta COM del telefono (Gestione dispositivi) con PuTTY o simili per leggere il log.",
        "On Windows open the phone's COM port (Device Manager) with PuTTY or similar to read the log."
    ));
    Ok(())
}

/// How the serial port of the phone starts its name in /dev.
#[cfg(unix)]
const SERIAL_PORT: &str = if cfg!(target_os = "macos") { "cu.usbmodem" } else { "ttyACM" };

#[cfg(unix)]
pub fn capture_serial(ctx: &Ctx, log_dir: &Path) -> Result<()> {
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::OpenOptionsExt;
    let ui = &*ctx.ui;
    let ports = || {
        let mut found: Vec<PathBuf> = std::fs::read_dir("/dev")
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with(SERIAL_PORT))
            .map(|e| e.path())
            .collect();
        found.sort();
        found.pop()
    };
    let deadline = Instant::now() + std::time::Duration::from_secs(15);
    let mut port = ports();
    while port.is_none() && Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(500));
        port = ports();
    }
    let Some(port) = port else {
        ui.warn(&Lf!("Nessuna /dev/{SERIAL_PORT}*", "No /dev/{SERIAL_PORT}*"));
        return Ok(());
    };
    let out = log_dir.join("serial.log");
    let (port_text, out_text) = (util::show(&port), util::show(&out));
    ui.info(&Lf!("Cattura di {port_text} in {out_text} — «stop» per finire", "Capturing {port_text} into {out_text} — \"stop\" to end"));
    let mut tty = match std::fs::OpenOptions::new().read(true).custom_flags(libc::O_NOCTTY | libc::O_NONBLOCK).open(&port) {
        Ok(tty) => tty,
        Err(e) => {
            ui.warn(&format!("{port_text}: {e}"));
            return Ok(());
        }
    };
    let mut log = std::fs::OpenOptions::new().create(true).append(true).open(&out).map_err(io_at(&out))?;
    let mut count = 0u64;
    let mut buf: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 4096];
    while !ui.cancelled() {
        let mut pfd = libc::pollfd { fd: tty.as_raw_fd(), events: libc::POLLIN, revents: 0 };
        // SAFETY: poll() reads and writes the one pollfd it is given, for at most 300 ms.
        if unsafe { libc::poll(&mut pfd, 1, 300) } <= 0 {
            continue;
        }
        let n = match tty.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock || e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        };
        log.write_all(&chunk[..n]).map_err(io_at(&out))?;
        let _ = log.flush();
        buf.extend_from_slice(&chunk[..n]);
        while let Some(end) = buf.iter().position(|b| *b == b'\n') {
            let line: Vec<u8> = buf.drain(..=end).collect();
            count += 1;
            ui.detail(String::from_utf8_lossy(&line[..end]).trim_end_matches('\r'));
        }
    }
    ui.ok(&Lf!("{count} righe salvate in {out_text}", "{count} lines saved in {out_text}"));
    Ok(())
}

fn lk1st_help() -> Option<Vec<String>> {
    Some(lines(&[L!("Porta il telefono in lk1st (fastboot).", "Bring the phone to lk1st (fastboot).")]))
}

pub fn act_ramoops(ctx: &mut Ctx) -> Result<()> {
    let ui = ctx.ui.clone();
    ui.step(L!("Log del boot precedente", "Previous boot log"));
    wait_fastboot(ctx, 120.0, lk1st_help())?;
    let out = ctx.path(&["logs", &format!("ramoops-{}", stamp())]);
    std::fs::create_dir(&out).map_err(io_at(&out))?;
    let mut got = Vec::new();
    for (name, cmd) in [("ramoops-console.txt", ["oem", "ramoops", "console"].as_slice()), ("lk1st.log", ["oem", "log"].as_slice())] {
        if ctx.phone.fastboot(cmd, 30.0).0 == 0 {
            let file = out.join(name);
            if ctx.phone.fastboot(&["get_staged", &util::show(&file)], 30.0).0 == 0 && file.is_file() {
                got.push(name);
            }
        }
    }
    ctx.give_back(&out);
    let Some(first) = got.first() else {
        abort!("{}", L!("lk1st non ha restituito log.", "lk1st returned no logs."));
    };
    let file = out.join(first);
    let text = String::from_utf8_lossy(&std::fs::read(&file).map_err(io_at(&file))?).into_owned();
    let all: Vec<String> = text.lines().map(str::to_string).collect();
    ui.show(first, &all[all.len().saturating_sub(25)..]);
    let shown = util::show(&out);
    ui.ok(&Lf!("Log in {shown}", "Logs in {shown}"));
    Ok(())
}

// ---------------------------------------------------------------------------
// write a partition (fastboot flash)
// ---------------------------------------------------------------------------

pub fn act_flash(ctx: &mut Ctx) -> Result<()> {
    let ui = ctx.ui.clone();
    ui.step(L!("Scrittura di una partizione Android", "Write an Android partition"));
    wait_fastboot(ctx, 120.0, lk1st_help())?;
    let mut parts: Vec<(&str, u64)> = Vec::new();
    for name in FLASHABLE {
        let size = ctx.phone.getvar(&format!("partition-size:{name}")).unwrap_or_default().to_lowercase();
        if let Some(size) = size.strip_prefix("0x").and_then(|hex| u64::from_str_radix(hex.trim(), 16).ok()) {
            parts.push((name, size));
        }
    }
    if parts.is_empty() {
        ui.show(
            L!("Partizioni Android", "Android partitions"),
            &lines(L!(
                &[
                    "Il telefono non ha ancora partizioni Android (boot, system, …).",
                    "Le crea l'installazione completa (fase 2). Intanto puoi usare «Avvio in RAM»."
                ],
                &[
                    "The phone has no Android partitions yet (boot, system, …).",
                    "The Full install creates them (phase 2). Meanwhile you can use \"Boot in RAM\"."
                ]
            )),
        );
        return Ok(());
    }
    let options: Vec<Choice> = parts.iter().map(|(n, s)| Choice::new(*n, human_size(*s))).collect();
    let picked = ui.choose(L!("Quale partizione?", "Which partition?"), "", &options)?;
    let Some((name, size)) = picked.and_then(|i| parts.get(i).copied()) else { return Err(Error::Cancelled) };
    let path = ask_path(&*ui, &Lf!("Immagine per {name}", "Image for {name}"), L!("Percorso del file .img", "Path of the .img file"))?;
    let shown = util::show(&path);
    if !path.is_file() {
        abort!("{}", Lf!("File non trovato: {shown}", "File not found: {shown}"));
    }
    let fsize = std::fs::metadata(&path).map_err(io_at(&path))?.len();
    let mut magic = [0u8; 4];
    let sparse = std::fs::File::open(&path).and_then(|mut f| read_full(&mut f, &mut magic)).map_err(io_at(&path))? == 4
        && magic == [0x3a, 0xff, 0x26, 0xed];
    let (file_text, part_text) = (human_size(fsize), human_size(size));
    if fsize > size && !sparse {
        abort!(
            "{}",
            Lf!(
                "Il file ({file_text}) è più grande della partizione ({part_text}).",
                "The file ({file_text}) is larger than the partition ({part_text})."
            )
        );
    }
    if name == "boot" {
        images::BootImage::open(&path).map_err(Error::Abort)?;
    }
    ui.show(
        &util::base_name(&path),
        &[format!("{file_text}{} -> {name} ({part_text})", if sparse { " (sparse)" } else { "" }), format!("sha256 {}", file_hash(&path)?)],
    );
    let sure = ui.confirm(
        &Lf!("Scrivere {name}?", "Write {name}?"),
        L!("Il contenuto attuale della partizione viene sostituito.", "The partition's current content is replaced."),
        L!("scrivi", "write"),
        Some(L!("annulla", "cancel")),
        Some(L!("SCRIVI", "WRITE")),
        true,
    )?;
    if !sure {
        return Err(Error::Cancelled);
    }
    let (rc, out) = ctx.phone.fastboot(&["flash", name, &shown], 900.0);
    if rc != 0 {
        abort!("{}{}", L!("fastboot flash non riuscito:\n", "fastboot flash failed:\n"), tail(out.trim(), 600));
    }
    ctx.state.mark(&format!("flash-{name}"), json!({"image": util::base_name(&path)}));
    ui.ok(&Lf!("{name} scritta", "{name} written"));
    Ok(())
}

// ---------------------------------------------------------------------------
// restore EFIESP
// ---------------------------------------------------------------------------

fn read_info(folder: &Path) -> Option<Value> {
    if let Ok(text) = std::fs::read_to_string(folder.join("info.json")) {
        return serde_json::from_str(&text).ok().filter(Value::is_object);
    }
    // backups made by kit/scripts/efiesp-prep.sh
    let text = std::fs::read_to_string(folder.join("INFO")).ok()?;
    let mut info = serde_json::Map::new();
    for line in text.lines() {
        if let Some((k, v)) = line.trim().split_once('=') {
            info.insert(k.to_string(), Value::String(v.to_string()));
        }
    }
    for k in ["had_bootshim", "had_lk"] {
        let had = info.get(k).and_then(Value::as_str) == Some("1");
        info.insert(k.to_string(), Value::Bool(had));
    }
    if !info.contains_key("date") {
        let date = info.get("data").cloned().unwrap_or_else(|| Value::String(String::new()));
        info.insert("date".to_string(), date);
    }
    Some(Value::Object(info))
}

pub fn efiesp_backups(ctx: &Ctx, extra_dirs: &[PathBuf]) -> Vec<(PathBuf, Value)> {
    let mut found = Vec::new();
    for base in std::iter::once(ctx.path(&["backups"])).chain(extra_dirs.iter().cloned()) {
        let mut names: Vec<String> =
            std::fs::read_dir(&base).into_iter().flatten().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        names.sort();
        for name in names.into_iter().rev() {
            let folder = base.join(&name);
            if name.starts_with("efiesp-") && folder.join("EFIESP").is_dir() {
                if let Some(info) = read_info(&folder) {
                    found.push((folder, info));
                }
            }
        }
    }
    found
}

fn info_text<'a>(info: &'a Value, key: &str) -> &'a str {
    info.get(key).and_then(Value::as_str).unwrap_or("")
}

fn info_flag(info: &Value, key: &str) -> bool {
    info.get(key).and_then(Value::as_bool).unwrap_or(false)
}

fn restore_image(ctx: &Ctx, d: &Disk, part: &gpt::Partition, folder: &Path) -> Result<()> {
    let ui = &*ctx.ui;
    let img = folder.join("efiesp-partition.img");
    if std::fs::metadata(&img).map_err(io_at(&img))?.len() != part.size() {
        abort!("{}", L!("La dimensione dell'immagine non coincide con EFIESP.", "The image size does not match EFIESP."));
    }
    let image_hash = file_hash(&img)?;
    if let Ok(text) = std::fs::read_to_string(folder.join("efiesp-partition.img.sha256")) {
        if text.split_whitespace().next().unwrap_or("") != image_hash {
            abort!("{}", L!("Hash dell'immagine errato.", "Image hash mismatch."));
        }
    }
    let busy = ctx.system.unmount_all(d).join(", ");
    if !busy.is_empty() {
        abort!("{}", Lf!("Partizioni ancora montate: {busy}", "Partitions still mounted: {busy}"));
    }
    // written through the whole disk at the partition offset, the same bytes the
    // backup read (so it also works where the OS has no node for the partition)
    {
        let mut src = std::fs::File::open(&img).map_err(io_at(&img))?;
        let mut dst = ctx.system.open_raw(d, true).map_err(io_at(&d.raw))?;
        dst.seek(SeekFrom::Start(part.offset())).map_err(io_at(&d.raw))?;
        let mut buf = vec![0u8; CHUNK];
        let mut done = 0u64;
        loop {
            let n = read_full(&mut src, &mut buf).map_err(io_at(&img))?;
            if n == 0 {
                break;
            }
            dst.write_all(&buf[..n]).map_err(io_at(&d.raw))?;
            done += n as u64;
            ui.progress("EFIESP", done, Some(part.size()));
        }
        ctx.system.sync_raw(&dst).map_err(io_at(&d.raw))?;
    }
    let mut raw = ctx.system.open_raw(d, false).map_err(io_at(&d.raw))?;
    let mut h = Sha256::new();
    read_range(ui, &mut raw, part.offset(), part.size(), &mut std::io::sink(), L!("controllo EFIESP", "EFIESP check"), Some(&mut h))?;
    if util::hex(&h.finalize()) != image_hash {
        abort!(
            "{}",
            L!(
                "EFIESP riletta non corrisponde all'immagine: riprova il ripristino.",
                "EFIESP read back does not match the image: run the restore again."
            )
        );
    }
    let ident = &d.ident;
    ui.ok(&Lf!("Immagine riscritta su EFIESP di {ident} e riletta", "Image written to EFIESP of {ident} and read back"));
    Ok(())
}

fn restore_files(ui: &dyn Ui, root: &Path, folder: &Path, info: &Value) -> Result<()> {
    let src_root = folder.join("EFIESP");
    let or =
        |key: &str, default: &str| if info_text(info, key).is_empty() { default.to_string() } else { info_text(info, key).to_string() };
    let (bcd_rel, boot_rel) = (or("bcd", "EFI/Microsoft/Boot/BCD"), or("bootdir", "Windows/System32/Boot"));
    let in_backup =
        |rel: &str| ci_find(&src_root, rel).ok_or_else(|| Error::Abort(Lf!("{rel} manca nel backup.", "{rel} is missing in the backup.")));
    let on_phone = |rel: &str| ci_find(root, rel).ok_or_else(|| Error::Abort(Lf!("{rel} manca su EFIESP.", "{rel} is missing on EFIESP.")));
    let dst_bcd = on_phone(&bcd_rel)?;
    copy_data(&in_backup(&bcd_rel)?, &dst_bcd)?;
    fsync_file(&dst_bcd);
    let shim_rel = format!("{boot_rel}/bootshim.efi");
    let shim_dst = ci_find(root, &shim_rel);
    if info_flag(info, "had_bootshim") {
        let dst = match shim_dst {
            Some(dst) => dst,
            None => on_phone(&boot_rel)?.join("bootshim.efi"),
        };
        copy_data(&in_backup(&shim_rel)?, &dst)?;
        fsync_file(&dst);
    } else if let Some(dst) = shim_dst {
        std::fs::remove_file(&dst).map_err(io_at(&dst))?;
    }
    let lk_dst = ci_find(root, "emmc_appsboot.mbn");
    if info_flag(info, "had_lk") {
        let dst = lk_dst.unwrap_or_else(|| root.join("emmc_appsboot.mbn"));
        copy_data(&in_backup("emmc_appsboot.mbn")?, &dst)?;
        fsync_file(&dst);
    } else if let Some(dst) = lk_dst {
        std::fs::remove_file(&dst).map_err(io_at(&dst))?;
    }
    if let Some(stage2) = ci_find(root, "Stage2.efi") {
        if ci_find(&src_root, "Stage2.efi").is_none() {
            std::fs::remove_file(&stage2).map_err(io_at(&stage2))?;
        }
    }
    flush_all();
    let manifest = folder.join("EFIESP.sha256");
    if manifest.is_file() {
        let bad = check_manifest(root, &manifest)?;
        if bad.is_empty() {
            ui.ok(L!("EFIESP identica al backup", "EFIESP matches the backup"));
        } else {
            let some = bad.iter().take(10).cloned().collect::<Vec<_>>().join(", ");
            ui.warn(&format!("{}{some}", L!("File diversi dal backup: ", "Files different from the backup: ")));
        }
    }
    Ok(())
}

pub fn act_restore(ctx: &mut Ctx) -> Result<()> {
    let ui = ctx.ui.clone();
    ui.step(L!("Ripristino di EFIESP", "EFIESP restore"));
    let proj_backups = ctx.root.parent().unwrap_or(Path::new("")).join("backups");
    let mut backups = efiesp_backups(ctx, &[proj_backups]);
    if backups.is_empty() {
        abort!("{}", L!("Nessun backup di EFIESP trovato.", "No EFIESP backup found."));
    }
    let options: Vec<Choice> = backups
        .iter()
        .map(|(f, info)| {
            let variant = if info_text(info, "variant").is_empty() { "?" } else { info_text(info, "variant") };
            let kind =
                if f.join("efiesp-partition.img").is_file() { L!("con immagine", "with image") } else { L!("solo file", "files only") };
            Choice::new(util::base_name(f), format!("{variant} · {kind}"))
        })
        .collect();
    let choice = ui.choose(
        L!("Quale backup?", "Which backup?"),
        L!("Ogni backup è lo stato di EFIESP prima di un'installazione.", "Each backup is EFIESP as it was before an install."),
        &options,
    )?;
    let (folder, info) = match choice {
        Some(i) if i < backups.len() => backups.swap_remove(i),
        _ => return Err(Error::Cancelled),
    };
    let name = util::base_name(&folder);
    let d = select_disk(ctx, false)?;
    let (theirs, ours) = (info_text(&info, "disk_guid"), d.gpt.as_ref().map(|g| g.disk_guid.clone()).unwrap_or_default());
    if !theirs.is_empty() && theirs.to_uppercase() != ours.to_uppercase() {
        abort!(
            "{}",
            Lf!(
                "Il backup {name} è di un altro telefono (disco {theirs}, collegato {ours}): il suo BCD non vale per questo.",
                "The backup {name} is from another phone (disk {theirs}, connected {ours}): its BCD does not fit this one."
            )
        );
    }
    let part = need_part(&d, "EFIESP")?;
    let has_img = folder.join("efiesp-partition.img").is_file();
    let modes = [
        Choice::new(
            L!("File (BCD, BootShim, lk1st)", "Files (BCD, BootShim, lk1st)"),
            L!(
                "rimette i file cambiati dall'installer e li confronta col backup",
                "puts back the files the installer changed and checks them"
            ),
        ),
        Choice::new(
            L!("Immagine intera della partizione", "Whole partition image"),
            if sysdeps::IS_WINDOWS {
                L!("su Windows usa Win32DiskImager con efiesp-partition.img", "on Windows use Win32DiskImager with efiesp-partition.img")
            } else {
                L!("riscrive EFIESP byte per byte", "rewrites EFIESP byte for byte")
            },
        )
        .disabled(!has_img || sysdeps::IS_WINDOWS),
    ];
    let mode = match ui.choose(L!("Come ripristinare?", "How to restore?"), &util::show(&folder), &modes)? {
        Some(0) => "files",
        Some(1) => "image",
        _ => return Err(Error::Cancelled),
    };
    let sure = ui.confirm(
        L!("Ripristinare EFIESP?", "Restore EFIESP?"),
        &Lf!("EFIESP del telefono torna come in {name}.", "The phone's EFIESP goes back to {name}."),
        L!("ripristina", "restore"),
        Some(L!("annulla", "cancel")),
        Some(L!("RIPRISTINA", "RESTORE")),
        true,
    )?;
    if !sure {
        return Err(Error::Cancelled);
    }
    if mode == "image" {
        restore_image(ctx, &d, &part, &folder)?;
    } else {
        let system = ctx.system.clone();
        with_mounted(&*system, &d, &part, "vfat", true, |root| restore_files(&*ui, root, &folder, &info))?;
    }
    ctx.state.mark("restore", json!({"backup": util::show(&folder), "mode": mode}));
    ui.ok(L!("Ripristino completato. Riavvia il telefono.", "Restore done. Restart the phone."));
    Ok(())
}

// ---------------------------------------------------------------------------
// diagnostics
// ---------------------------------------------------------------------------

pub fn act_diag(ctx: &mut Ctx) -> Result<()> {
    let ui = ctx.ui.clone();
    ui.step(L!("Diagnostica", "Diagnostics"));
    let s = ctx.phone.snapshot();
    let mut shown = vec![format!("{}{}", L!("stato: ", "mode: "), s.text())];
    for u in &s.usb {
        // only phone-related devices (Microsoft, Nokia, Google, Qualcomm)
        if ["045e", "0421", "18d1", "05c6"].contains(&u.vid.as_str()) {
            let status = if sysdeps::IS_WINDOWS { u.status.as_str() } else { "" };
            shown.push(format!("USB {}  {}  {status}", u.id(), u.name).trim_end().to_string());
        }
    }
    ui.show(L!("Collegamenti", "Connections"), &shown);
    if s.mode == "fastboot" {
        let (_rc, out) = ctx.phone.fastboot(&["getvar", "all"], 30.0);
        let rows: Vec<String> = out.lines().map(|l| l.replace("(bootloader)", "").trim().to_string()).collect();
        let keep = ["product:", "version-bootloader:", "version:", "unlocked:", "hw-revision:", "secure:", "max-download-size:"];
        let mut parts: Vec<&str> = rows.iter().filter(|r| r.starts_with("partition-size:")).filter_map(|r| r.split(':').nth(1)).collect();
        parts.sort();
        parts.dedup();
        let android: Vec<&str> = parts.iter().copied().filter(|p| FLASHABLE.contains(p)).collect();
        let count = parts.len();
        let (it, en) = (
            if android.is_empty() { "nessuna".to_string() } else { android.join(", ") },
            if android.is_empty() { "none".to_string() } else { android.join(", ") },
        );
        let mut shown: Vec<String> = rows.iter().filter(|r| keep.iter().any(|k| r.starts_with(k))).cloned().collect();
        shown.push(Lf!("{count} partizioni; Android: {it}", "{count} partitions; Android: {en}"));
        ui.show("fastboot", &shown);
    }
    if s.mode == "mass" && ctx.system.is_admin() {
        for d in find_lumia_disks(ctx)? {
            let rows: Vec<String> = d
                .gpt
                .iter()
                .flat_map(|g| &g.partitions)
                .map(|p| format!("{:>2} {:<18} {}", p.index, p.name, human_size(p.size())))
                .collect();
            ui.show(&d.ident, &rows);
        }
    }
    show_requirements(ctx);
    Ok(())
}

// ---------------------------------------------------------------------------
// install modes (as in the Lumia 950 XL installer: Full, Clean, Update)
// ---------------------------------------------------------------------------

/// Phase 2 (Android partitions) and the ROM install are available.
pub const PHASE2_READY: bool = true;

pub struct Mode {
    pub key: &'static str,
    pub title: (&'static str, &'static str),
    pub before: (&'static str, &'static str),
    pub does: (&'static str, &'static str),
    pub data: (&'static str, &'static str),
    pub ready: bool,
}

pub static MODES: [Mode; 3] = [
    Mode {
        key: "full",
        title: ("Completa", "Full"),
        before: (
            "Windows 10 Mobile o 8.1, già sbloccato e in mass storage (preparazione con WPinternals, fuori dall'installer)",
            "Windows 10 Mobile or 8.1, already unlocked and in mass storage mode (preparation with WPinternals, outside the installer)",
        ),
        does: (
            "backup, firmware da Windows, BootShim + lk1st su EFIESP, verifica di lk1st, partizioni Android \
             (Windows cancellato), TWRP in RAM, formattazione dei dati, ROM, app Google (facoltative)",
            "backup, firmware from Windows, BootShim + lk1st on EFIESP, lk1st check, Android partitions \
             (Windows erased), TWRP in RAM, format data, ROM, Google apps (optional)",
        ),
        data: (
            "Windows e tutti i suoi dati cancellati (prima un backup sul PC)",
            "Windows and all its data erased (after a backup on the PC)",
        ),
        ready: PHASE2_READY,
    },
    Mode {
        key: "clean",
        title: ("Pulita", "Clean"),
        before: ("lk1st e partizioni Android già presenti", "lk1st and Android partitions already in place"),
        does: (
            "TWRP in RAM, formattazione dei dati, ROM, app Google (facoltative)",
            "TWRP in RAM, format data, ROM, Google apps (optional)",
        ),
        data: ("tutti i dati Android cancellati, memoria interna compresa", "all Android data erased, internal storage included"),
        ready: PHASE2_READY,
    },
    Mode {
        key: "update",
        title: ("Aggiornamento", "Update"),
        before: ("questa ROM già installata", "this ROM already installed"),
        does: ("TWRP in RAM, ROM; le app Google già sul telefono restano", "TWRP in RAM, ROM; the Google apps already on the phone stay"),
        data: ("conservati", "kept"),
        ready: PHASE2_READY,
    },
];

pub fn mode(key: &str) -> Option<&'static Mode> {
    MODES.iter().find(|m| m.key == key)
}

pub fn mode_ready(key: &str, device: &Device) -> bool {
    ready_for(key, device, devices::untested_allowed())
}

/// A mode can start when the installer has it and the phone is ready for it, or when the run was
/// started with `--allow-untested`.
fn ready_for(key: &str, device: &Device, allow_untested: bool) -> bool {
    mode(key).is_some_and(|m| m.ready) && (device.ready.get(key) || allow_untested)
}

/// True for a mode that is offered only because of `--allow-untested`: it has not run end to end on this phone.
pub fn mode_untested(key: &str, device: &Device) -> bool {
    mode_ready(key, device) && !device.ready.get(key)
}

/// What the installer says about such a mode, wherever it is offered or started.
pub fn untested_text() -> &'static str {
    L!(
        "Non ancora eseguita per intero su questo telefono: è una prova (--allow-untested).",
        "Not yet run end to end on this phone: this is a test (--allow-untested)."
    )
}

/// Menu entries for the three modes, for this phone.
pub fn mode_options(device: &Device) -> Vec<(&'static str, Choice)> {
    let name = device.name;
    MODES
        .iter()
        .map(|m| {
            let mut sub = Lf!("prima: {}. Dati: {}.", "before: {}. Data: {}.", L!(m.before.0, m.before.1), L!(m.data.0, m.data.1));
            let ready = mode_ready(m.key, device);
            if !ready {
                sub.push_str(&Lf!(" Non ancora disponibile per il {name}.", " Not available yet for the {name}."));
            } else if mode_untested(m.key, device) {
                sub.push_str(&format!(" {}", untested_text()));
            }
            (m.key, Choice::new(L!(m.title.0, m.title.1), sub).disabled(!ready))
        })
        .collect()
}

/// Modes not ready for this phone stop before touching anything.
fn need_mode(ctx: &Ctx, key: &str) -> Result<()> {
    if !mode_ready(key, ctx.device) {
        let title = mode(key).map(|m| L!(m.title.0, m.title.1)).unwrap_or(key);
        let (device, note) = (ctx.device.title(), ctx.device.note());
        abort!(
            "{}{note}{}",
            Lf!(
                "La modalità {title} non è ancora disponibile per il {device}. ",
                "The {title} mode is not available yet for the {device}. "
            ),
            L!(" I singoli passi sono negli strumenti avanzati.", " The single steps are in the advanced tools.")
        );
    }
    if mode_untested(key, ctx.device) {
        ctx.ui.warn(untested_text());
    }
    Ok(())
}

fn intro(ctx: &Ctx, key: &str, extra: &[&str]) {
    let Some(m) = mode(key) else { return };
    let mut shown = vec![
        format!("{}{}", L!("Telefono: ", "Phone: "), L!(m.before.0, m.before.1)),
        format!("{}{}", L!("Passi: ", "Steps: "), L!(m.does.0, m.does.1)),
        format!("{}{}", L!("Dati: ", "Data: "), L!(m.data.0, m.data.1)),
    ];
    shown.extend(extra.iter().map(|s| s.to_string()));
    ctx.ui.show(L!("Cosa fa", "What it does"), &shown);
}

fn need_tools(ctx: &mut Ctx) -> Result<()> {
    let both = |ctx: &Ctx| ctx.phone.fastboot_exe().is_some() && ctx.phone.adb_exe().is_some();
    if !both(ctx) || !ctx.phone.outdated_tools().is_empty() {
        act_tools(ctx)?;
    }
    if !both(ctx) {
        abort!("{}", L!("Servono adb e fastboot.", "adb and fastboot are needed."));
    }
    let old = ctx.phone.outdated_tools();
    if !old.is_empty() {
        let (it, en) = (old.join(" e "), old.join(" and "));
        abort!(
            "{}",
            Lf!(
                "{it} troppo vecchi: servono i Platform Tools attuali di Google.",
                "{en} too old: current Google Platform Tools are needed."
            )
        );
    }
    for line in ctx.phone.tool_versions() {
        ctx.phone.log(&line);
    }
    Ok(())
}

/// TWRP, the ROM and the Google apps package are checked before anything touches the phone.
///
/// `offer_gapps`: the modes that format data ask whether to install Google apps; the Update mode
/// only takes a package that is already there.
fn resolve_files(ctx: &mut Ctx, offer_gapps: bool) -> Result<()> {
    android::resolve_twrp(ctx)?;
    android::resolve_rom(ctx)?;
    android::resolve_gapps(ctx, offer_gapps)?;
    Ok(())
}

/// (image, label) of the recovery used for phase 2: the pinned TWRP unless --phase2-recovery.
pub fn phase2_recovery(ctx: &Ctx) -> Result<(PathBuf, &'static str)> {
    let Some(given) = &ctx.opts.phase2_recovery else {
        return match &ctx.twrp {
            Some(twrp) => Ok((twrp.clone(), "TWRP")),
            None => Err(Error::Other("the TWRP image has not been checked yet".into())),
        };
    };
    let path = given_path(given);
    let shown = util::show(&path);
    if !path.is_file() {
        abort!("{}", Lf!("Recovery per la fase 2 non trovata: {shown}", "Phase 2 recovery not found: {shown}"));
    }
    if let Err(e) = images::BootImage::open(&path) {
        abort!("{shown}: {e}");
    }
    let digest = file_hash(&path)?;
    ctx.ui.warn(&Lf!(
        "Fase 2 con una recovery non verificata dall'installer: {shown} (sha256 {digest})",
        "Phase 2 with a recovery the installer does not pin: {shown} (sha256 {digest})"
    ));
    Ok((path, "recovery"))
}

/// Phase 2 alone (advanced tools): Android partitions, Windows erased. No ROM.
pub fn act_phase2(ctx: &mut Ctx) -> Result<()> {
    ctx.ui.step(L!("Partizioni Android (fase 2)", "Android partitions (phase 2)"));
    need_tools(ctx)?;
    if ctx.twrp.is_none() {
        android::resolve_twrp(ctx)?;
    }
    let (image, label) = phase2_recovery(ctx)?;
    phase2::run_phase2(ctx, &image, label)
}

fn done_time(done: &Value) -> String {
    done.get("time").and_then(Value::as_str).unwrap_or("").replace('T', " ")
}

/// Backup, firmware and boot chain in mass storage, then the lk1st check.
fn full_mass_storage_part(ctx: &mut Ctx) -> Result<()> {
    let ui = ctx.ui.clone();
    let plan: [(&str, &str, Action); 3] = [
        ("backup", "Backup", |c| act_backup(c, None)),
        ("firmware", L!("Firmware da Windows", "Firmware from Windows"), act_firmware),
        ("chain", L!("Catena di avvio", "Boot chain"), |c| act_chain(c, true)),
    ];
    for (key, title, run) in plan {
        if ctx.disk.is_none() {
            select_disk(ctx, false)?;
        }
        if let Some(done) = ctx.state.done(key) {
            let when = done_time(&done);
            let picked = ui.choose(
                title,
                &Lf!("Già fatto il {when}.", "Already done on {when}."),
                &[
                    Choice::new(L!("Salta", "Skip"), L!("usa quello esistente", "use the existing one")),
                    Choice::new(L!("Rifai", "Do it again"), ""),
                ],
            )?;
            match picked {
                Some(0) => continue,
                Some(_) => {}
                None => return Err(Error::Cancelled),
            }
        }
        run(ctx)?;
    }
    if ctx.state.done("lk1st").is_none() {
        act_verify_lk1st(ctx, 300.0)?;
    }
    Ok(())
}

pub fn act_full(ctx: &mut Ctx) -> Result<()> {
    let ui = ctx.ui.clone();
    let st = ctx.state.clone();
    ui.step(L!("Installazione completa", "Full install"));
    need_mode(ctx, "full")?;
    intro(
        ctx,
        "full",
        &[
            L!(
                "Riprende da dove si era fermata: i passi fatti sono salvati in work/state.json.",
                "It resumes where it stopped: the steps done are saved in work/state.json."
            ),
            L!(
                "Windows viene cancellato solo dopo il backup del provisioning e la parola di conferma.",
                "Windows is erased only after the provisioning backup and the confirmation words."
            ),
        ],
    );
    need_tools(ctx)?;
    let snap = ctx.phone.snapshot();
    let lk_seen = snap.mode == "fastboot" && is_lk(&snap.detail);
    let chain_ready = st.done("chain").is_some() || st.done("lk1st").is_some() || st.done("phase2").is_some() || lk_seen;
    let need_mass = snap.mode == "mass" || !chain_ready;
    if need_mass {
        // preparation first: the phone must arrive unlocked (WPinternals, outside the
        // installer); checked before anything else is asked or written
        ctx.require_unlocked = true;
        select_disk(ctx, false)?;
        ui.ok(L!("Preparazione fatta: telefono sbloccato e in mass storage", "Preparation done: phone unlocked and in mass storage"));
    }
    resolve_files(ctx, true)?;
    if need_mass {
        full_mass_storage_part(ctx)?;
    } else if st.done("lk1st").is_none() && st.done("phase2").is_none() {
        if snap.mode == "fastboot" {
            act_verify_lk1st(ctx, 300.0)?;
        } else {
            ui.info(L!("Catena di avvio già installata.", "Boot chain already installed."));
        }
    } else {
        ui.ok(L!("Catena di avvio installata e lk1st verificato.", "Boot chain installed and lk1st checked."));
    }
    match st.done("phase2") {
        None => {
            let (image, label) = phase2_recovery(ctx)?;
            phase2::run_phase2(ctx, &image, label)?;
        }
        Some(done) => {
            let when = done_time(&done);
            ui.ok(&Lf!("Fase 2 già fatta il {when}.", "Phase 2 already done on {when}."));
            if let Some(rom) = st.done("rom") {
                let when = done_time(&rom);
                let picked = ui.choose(
                    L!("Installazione già completata", "Install already finished"),
                    &Lf!("ROM installata il {when}.", "ROM installed on {when}."),
                    &[Choice::new(
                        L!("Reinstalla la ROM (pulita)", "Install the ROM again (clean)"),
                        L!("formatta i dati", "formats data"),
                    )],
                )?;
                if picked.is_none() {
                    return Err(Error::Cancelled);
                }
            }
        }
    }
    // TWRP is (re)started so that it sees the new partitions (data, cache)
    ui.step("ROM");
    android::install_rom(ctx, true, None, false)?;
    ui.ok(L!("Installazione completa terminata.", "Full install finished."));
    Ok(())
}

fn confirm_clean(ctx: &mut Ctx) -> Result<()> {
    let sure = ctx.ui.confirm(
        L!(
            "Installazione pulita: TUTTI i dati del telefono vengono cancellati, memoria interna compresa.",
            "Clean install: ALL data on the phone is erased, internal storage included."
        ),
        L!(
            "Foto, app e file su Android spariscono. Niente è stato ancora scritto: il telefono è nella TWRP.",
            "Photos, apps and files in Android disappear. Nothing has been written yet: the phone is in TWRP."
        ),
        L!("cancella", "erase"),
        Some(L!("annulla", "cancel")),
        Some(L!("CANCELLA", "ERASE")),
        true,
    )?;
    if sure {
        Ok(())
    } else {
        Err(Error::Cancelled)
    }
}

pub fn act_clean(ctx: &mut Ctx) -> Result<()> {
    ctx.ui.step(L!("Installazione pulita", "Clean install"));
    need_mode(ctx, "clean")?;
    intro(ctx, "clean", &[]);
    need_tools(ctx)?;
    resolve_files(ctx, true)?;
    android::install_rom(ctx, true, Some(confirm_clean), false)
}

pub fn act_update(ctx: &mut Ctx) -> Result<()> {
    ctx.ui.step(L!("Aggiornamento", "Update"));
    need_mode(ctx, "update")?;
    intro(ctx, "update", &[]);
    need_tools(ctx)?;
    resolve_files(ctx, false)?;
    android::install_rom(ctx, false, Some(android::check_update_target), false)
}

pub type Action = fn(&mut Ctx) -> Result<()>;

/// The tasks by name, as `--mode` and `--action` take them.
pub const ACTIONS: [(&str, Action); 15] = [
    ("full", act_full),
    ("clean", act_clean),
    ("update", act_update),
    ("wizard", act_full), // old name of the full mode
    ("backup", |c| act_backup(c, None)),
    ("firmware", act_firmware),
    ("chain", |c| act_chain(c, false)),
    ("verify", |c| act_verify_lk1st(c, 300.0)),
    ("phase2", act_phase2),
    ("boot", |c| act_boot(c, None)),
    ("ramoops", act_ramoops),
    ("flash", act_flash),
    ("restore", act_restore),
    ("diag", act_diag),
    ("tools", act_tools),
];

pub fn action(name: &str) -> Option<Action> {
    ACTIONS.iter().find(|(key, _)| *key == name).map(|(_, run)| *run)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn firmware_files_are_recognised() {
        for name in ["modem.mbn", "Audio.ACDB", "wcnss.mdt", "qcwlan_nv.bin", "WCNSS_qcom_cfg.ini", "modem.b07", "adsp.B12"] {
            assert!(is_fw(name), "{name}");
        }
        for name in ["ntoskrnl.exe", "a.b", "x.b1", "readme.bxx", "driver.sys", ".b00"] {
            assert!(!is_fw(name), "{name}");
        }
    }

    #[test]
    fn manifests_are_written_and_checked() {
        let dir = util::temp_dir("bandit-steps-test-").unwrap();
        std::fs::create_dir_all(dir.join("EFI/Microsoft/Boot")).unwrap();
        std::fs::write(dir.join("EFI/Microsoft/Boot/BCD"), b"bcd").unwrap();
        std::fs::write(dir.join("emmc_appsboot.mbn"), b"lk").unwrap();
        write_manifest(&dir, "SHA256SUMS").unwrap();
        let text = std::fs::read_to_string(dir.join("SHA256SUMS")).unwrap();
        assert_eq!(
            text,
            format!("{}  ./EFI/Microsoft/Boot/BCD\n{}  ./emmc_appsboot.mbn\n", util::sha256_hex(b"bcd"), util::sha256_hex(b"lk"))
        );
        assert!(check_manifest(&dir, &dir.join("SHA256SUMS")).unwrap().is_empty());
        // FAT keeps any case: the lookup must not care
        assert_eq!(ci_find(&dir, "efi/MICROSOFT/boot/bcd").unwrap(), dir.join("EFI/Microsoft/Boot/BCD"));
        assert!(ci_find(&dir, "efi/none").is_none());
        std::fs::write(dir.join("emmc_appsboot.mbn"), b"other").unwrap();
        std::fs::remove_file(dir.join("EFI/Microsoft/Boot/BCD")).unwrap();
        assert_eq!(check_manifest(&dir, &dir.join("SHA256SUMS")).unwrap(), ["EFI/Microsoft/Boot/BCD", "emmc_appsboot.mbn"]);
        let copy = dir.join("copy");
        copy_tree(&dir.join("EFI"), &copy).unwrap();
        assert!(copy.join("Microsoft/Boot").is_dir());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn ranges_are_copied_and_hashed_and_compressed() {
        struct Quiet(crate::core::UiBase);
        impl Ui for Quiet {
            fn base(&self) -> &crate::core::UiBase {
                &self.0
            }
            fn emit(&self, _: crate::core::Kind, _: &str) {}
            fn emit_block(&self, _: &str, _: &[String]) {}
            fn confirm(&self, _: &str, _: &str, _: &str, _: Option<&str>, _: Option<&str>, _: bool) -> Result<bool> {
                Ok(false)
            }
            fn choose(&self, _: &str, _: &str, _: &[Choice]) -> Result<Option<usize>> {
                Ok(None)
            }
            fn form(&self, _: &str, _: &str, _: &[Field], _: &str) -> Result<Option<crate::core::Answers>> {
                Ok(None)
            }
            fn progress(&self, _: &str, _: u64, _: Option<u64>) {}
            fn status(&self, _: &str) {}
        }
        let ui = Quiet(crate::core::UiBase::new(None));
        let dir = util::temp_dir("bandit-steps-test-").unwrap();
        let data: Vec<u8> = (0..300_000u32).flat_map(|i| i.to_le_bytes()).collect();
        std::fs::write(dir.join("disk.img"), &data).unwrap();
        let mut f = std::fs::File::open(dir.join("disk.img")).unwrap();
        let (mut out, mut h) = (Vec::new(), Sha256::new());
        read_range(&ui, &mut f, 4096, 1_000_000, &mut out, "x", Some(&mut h)).unwrap();
        assert_eq!(out, data[4096..1_004_096]);
        assert_eq!(util::hex(&h.finalize()), util::sha256_hex(&data[4096..1_004_096]));
        let short = read_range(&ui, &mut f, 1_199_000, 2000, &mut std::io::sink(), "x", None);
        assert!(matches!(short, Err(Error::Abort(text)) if text.contains("1000 of 2000")));

        let mut c = Compressed::new(&dir.join("full.img")).unwrap();
        read_range(&ui, &mut f, 0, data.len() as u64, &mut c, "x", None).unwrap();
        let path = c.path.clone();
        c.close().unwrap();
        assert_eq!(util::base_name(&path), "full.img.zst");
        assert_eq!(zstd::stream::decode_all(std::fs::File::open(&path).unwrap()).unwrap(), data);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn typed_paths_lose_quotes_and_modes_have_actions() {
        assert_eq!(typed_path("  \"C:\\x y\\boot.img\" "), PathBuf::from("C:\\x y\\boot.img"));
        assert_eq!(expand_user("plain/file"), PathBuf::from("plain/file"));
        assert!(expand_user("~/rom.zip").ends_with("rom.zip"));
        for m in &MODES {
            assert!(action(m.key).is_some());
            assert!(mode_ready(m.key, &devices::BANDIT));
        }
        assert!(action("wizard").is_some() && action("nothing").is_none());
        let options = mode_options(&devices::BANDIT);
        assert_eq!(options.iter().map(|(k, _)| *k).collect::<Vec<_>>(), ["full", "clean", "update"]);
        assert_eq!(tail("abcdef", 3), "def");
    }

    #[test]
    fn a_locked_mode_opens_only_for_testers() {
        // the 930's Full mode is locked; --allow-untested opens it and nothing else changes
        assert!(!ready_for("full", &devices::MARTINI, false));
        assert!(ready_for("full", &devices::MARTINI, true));
        assert!(ready_for("clean", &devices::MARTINI, false) && ready_for("full", &devices::BANDIT, false));
        assert!(!ready_for("nothing", &devices::MARTINI, true), "only the modes the installer has");
    }
}
