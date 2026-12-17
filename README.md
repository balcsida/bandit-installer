# Lumia MSM8974 Android installer (bandit, martini)

An installer for the unofficial **LineageOS 18.1 (Android 11)** ports to the Nokia Lumias built on the
Qualcomm MSM8974, for **Windows, Linux and macOS**: one program, written in Rust, with a native window
(Win32 controls on Windows, GTK 4 on Linux, SwiftUI on macOS) and a terminal mode (`--text`). The interface is in English, with
Italian available in the settings or with `--lang it`.

| Phone | Codename | Models | State |
|---|---|---|---|
| Nokia Lumia 1520 | `bandit` | RM-937, RM-938, RM-939, RM-940 | all modes; ROM and TWRP released |
| Nokia Lumia 930 | `martini` | RM-1045 (RM-1087 unconfirmed) | **test builds**: every step has run on a real RM-1045 (backup, firmware, boot chain, phase 2 from the advanced tools, Clean, Update); Full locked until it has run end to end on a 930 |

The Lumia Icon / 929 (RM-927) shares the `martini` codename but has its own Windows firmware set:
it is refused. Pick the phone on the install page (or `--device bandit|martini`); the installer also
reads the model from the phone itself (`Nokia/product.dat` in DPP) before it writes anything and stops
if it does not match.

Android starts from the phone's own Windows Phone boot manager:

```text
UEFI Nokia → bootmgr → BCD entry "Android (lk1st)" → BootShim → lk1st → Android
```

The installer sets up that chain, replaces Windows with the Android partitions and installs the ROM
from TWRP, which it only starts in RAM. **Unofficial and experimental**: you do this at your own risk.

**Download** the package for Windows, Linux or macOS from the
[releases page](https://github.com/lumia-msm8974/bandit-installer/releases) and follow the
**[user guide](docs/GUIDE.md)** ([guida in italiano](docs/GUIDA.md)).

![Install page](docs/screenshots/01-install.png)

| | |
|---|---|
| ![Advanced tools](docs/screenshots/02-advanced-tools.png) | ![An update in the activity page](docs/screenshots/03-activity.png) |
| ![Boot in RAM](docs/screenshots/04-boot-in-ram.png) | ![The install page on Linux](docs/screenshots/05-linux.png) |

<sub>Screenshots taken on Windows 10 and on Linux (GTK 4) with the simulated phone of the tests.</sub>

## Before you start: unlock the bootloader (Windows only)

**WPinternals is a separate tool**, by René Lergner
([github.com/ReneLergner/WPinternals](https://github.com/ReneLergner/WPinternals)). It is **not part of
this installer** and it **runs only on Windows**. The Full install needs it twice, before the installer
touches the phone:

1. **Unlock the bootloader** with WPinternals, on a Windows PC. This is always done first, on Windows,
   even if you then run the installer on Linux or macOS.
2. **Switch to mass storage mode** with WPinternals (*Switch to Mass Storage Mode*). Mass storage is
   entered only from WPinternals, so only from Windows.

On **Linux** or **macOS**: unlock and switch to mass storage on the Windows PC, then move the USB cable to
the other computer and start the installer there. The phone stays in mass storage until it restarts. If it restarts
before the boot chain step is done (for example the backup stopped and you restarted the phone), switch
it to mass storage again from WPinternals on Windows and move the cable back.

After the boot chain is installed the installer works only with fastboot and adb (on Windows, Linux or macOS):
Clean and Update never need WPinternals. WPinternals is needed again only to go back to Windows
(flashing an FFU from flash mode).

## Modes

As in the [Lumia 950 XL installer](https://github.com/giannoccarol/installer-cityman-a16), you pick one
of three modes and the installer goes through the steps in order.

| Mode | Phone before | What happens | Data |
|---|---|---|---|
| **Full** | Windows 10 Mobile (or 8.1), **already unlocked and in mass storage mode** (the preparation, done with WPinternals outside the installer; checked first) | backup, firmware from Windows, BootShim + lk1st on EFIESP, lk1st check, **Android partitions (Windows erased)**, TWRP in RAM, format data, ROM, Google apps (optional) | **Windows and all its data erased** (after a backup on the PC) |
| **Clean** | lk1st and the Android partitions already in place | TWRP in RAM, format data, wipe cache and Dalvik, ROM, Google apps (optional) | all Android data erased, internal storage included |
| **Update** | this ROM already installed | TWRP in RAM, ROM; the Google apps already on the phone stay | kept |

### Full, step by step

1. **Backup** (mass storage): GPT, every partition under 512 MiB read twice and compared, and,
   recommended, a compressed image of the whole phone.
2. **Firmware from Windows**: ADSP, Wi-Fi, modem, Venus, calibration, ACPI tables and registry, kept on
   the PC.
3. **Boot chain**: BootShim, lk1st and a new BCD entry on EFIESP, after a backup of EFIESP. In the Full
   mode Android is the default and only entry (Windows is about to be erased). You type `INSTALL`.
4. **lk1st check**: you restart the phone; the installer waits for lk1st in fastboot.
5. **Android partitions (phase 2)**: TWRP is started in RAM (`fastboot boot`). The 11 provisioning
   partitions (DPP, MODEM_FS1/FS2/FSC/FSG, SSD, DDR, DBI, UEFI_BS_NV, UEFI_RT_NV, BACKUP_BS_NV) are
   copied to the PC and checked. You type **`ERASE WINDOWS`**. The new GPT (same layout as the
   Lumia 950 XL installer) is written, read back and checked; MainOS, Data and MMOS disappear. The
   Android partitions are formatted, lk1st is copied to `aboot` (it also stays on EFIESP, where BootShim
   loads it), the modem data goes to `modemst1/2`, `fsc`, `fsg`, `ssd`, and the Wi-Fi/Bluetooth MAC
   addresses and Wi-Fi calibration from DPP go to `persist`.
6. **ROM**: TWRP is started again (so it sees the new partitions), `twrp format data`, `wipe cache`,
   `wipe dalvik`, then `adb sideload` of the ROM zip. The TWRP log must say
   `script succeeded: result was [1.000000]`, the boot partition must match `boot.img` of the zip.
7. **Google apps**, when you asked for them: a second `adb sideload`, of the package
   ([Google apps](#google-apps-optional)). Then the phone restarts into Android.

Every step is saved in `work/state.json`: run **Full** again and it continues where it stopped
(also after phase 2 was interrupted: with the Android table already written it formats and provisions
again, and never asks to erase Windows twice).

### One installer, several phones

Everything that differs between the phones is in
[`src/devices.rs`](src/devices.rs) and in the per-phone sections of
[`payload/payload.json`](payload/payload.json): model codes, ROM and TWRP names, lk1st builds and test
kernels, which modes are ready. The rest is shared, because the phones have the same Windows Phone 8.1
boot manager and the same Spec B partition set: BCD entry, phase 2 table, provisioning, TWRP over adb.

- A TWRP image is accepted only when it is pinned in `checksums.sha256` **and** its name carries the
  codename (`twrp-…-bandit.img`); the TWRP of another phone is refused by name.
- A ROM is accepted only when its OTA metadata lists the phone (`pre-device`); zips without metadata
  are refused.
- The model is read from DPP in mass storage (backup, firmware, boot chain, restore) and again in TWRP
  before phase 2, Clean or Update.
- Phase 2 refuses an EFIESP that holds the lk1st of another phone, and **Restore EFIESP** refuses a
  backup taken from another phone (different disk GUID).

### Clean and Update

1. The ROM zip and the TWRP image are checked (SHA-256) before anything touches the phone.
2. The phone is brought to lk1st fastboot: from Android with `adb reboot bootloader`, or it is already
   in fastboot.
3. `fastboot boot` of TWRP (in RAM, never flashed), wait for adb in recovery (root).
4. The Android partitions must be there (otherwise: use Full).
5. **Clean**: you type `ERASE`, then `twrp format data`, `wipe cache`, `wipe dalvik`.
   **Update**: the installed system is read from the system partition; if it is not LineageOS 18.1
   for this phone you must type `UPDATE` to go on (otherwise use Clean).
6. `adb sideload` of the ROM, TWRP log check, boot partition check.
7. Google apps ([below](#google-apps-optional)), then the restart.

### Google apps (optional)

The ROM is LineageOS alone. Play Store and Google Play services come from a separate package, which has
to be written right after the ROM and **before Android starts for the first time**; the installer does
it in the same run.

- **Full** and **Clean** ask, before anything touches the phone: download and install
  [MindTheGapps 11.0.0 for arm](https://github.com/MindTheGapps/11.0.0-arm/releases/tag/MindTheGapps-11.0.0-arm-20230922_081034)
  (about 185 MB, pinned in `checksums.sha256`, kept in `gapps/`), install a zip you put in `gapps/`, or go
  on without Google apps. `--gapps <zip>` and `--no-gapps` answer in advance.
- A package is refused before the phone is touched when it says it is not for Android 11 (SDK 30) or not
  for 32-bit ARM (`build.prop` of MindTheGapps, `g.prop` of Open GApps, or `arm64`/`x86` in its name).
  A package the installer does not pin is checked against the `SHA256SUMS` next to it; without one, its
  SHA-256 is shown with a warning.
- After the ROM is installed and checked, the installer gives the package's own installer what it looks
  for (`/dev/block/bootdevice`, a link in TWRP's RAM), reads the free space of the system partition and,
  if the package does not fit, grows the ROM's file system to the whole 3 GiB partition (`e2fsck`,
  `resize2fs`, never on a mounted file system). Then `adb sideload` of the package; the TWRP log must say
  `Updater process ended with RC=0`, and it is kept as `recovery-gapps.log`.
- If that step fails the ROM is installed and the phone **stays in TWRP**, not restarted: adding Google
  apps after the first start means formatting data again. Run the mode again with another package, or
  without.
- **Update** does not ask. Google apps on the phone are carried over by the ROM (`addon.d`), and the
  installer checks that they are still on the system partition before it restarts the phone. With a zip
  in `gapps/` (or `--gapps`) it writes them again after the ROM instead. On a phone that has none, a
  package is installed only after a yes to a question that says why Clean is the better way.

## Files you need

| File | Where | Where from |
|---|---|---|
| The installer | anywhere with a few GB free | [releases](https://github.com/lumia-msm8974/bandit-installer/releases): `bandit-installer-<version>-windows.zip`, `-linux.tar.gz` or `-macos.tar.gz` |
| ROM: `lineage-18.1-YYYYMMDD-UNOFFICIAL-<codename>.zip` **and** `SHA256SUMS` | `rom/` in the installer folder | Lumia 1520: [android_device_nokia_bandit releases](https://github.com/lumia-msm8974/android_device_nokia_bandit/releases); Lumia 930: [android_device_nokia_martini releases](https://github.com/lumia-msm8974/android_device_nokia_martini/releases) |
| TWRP: `twrp-3.7.0_9-2-bandit.img` (1520), `twrp-3.7.0_9-2-martini.img` (930) | `twrp/` in the installer folder (downloaded by the installer if missing) | [release `twrp-bandit-20261212`](https://github.com/lumia-msm8974/android_device_nokia_bandit/releases/tag/twrp-bandit-20261212); Lumia 930: [release `twrp-martini-20261212`](https://github.com/lumia-msm8974/android_device_nokia_martini/releases/tag/twrp-martini-20261212) |
| Google apps (optional): `MindTheGapps-11.0.0-arm-20230922_081034.zip`, or another package for Android 11 and 32-bit ARM | `gapps/` in the installer folder (downloaded by the installer when you ask for it) | [MindTheGapps 11.0.0 arm](https://github.com/MindTheGapps/11.0.0-arm/releases/tag/MindTheGapps-11.0.0-arm-20230922_081034) |
| Platform Tools (`adb`, `fastboot`) | `tools/` (downloaded by the installer if missing or too old) | Google |

The ROM zip is checked against `SHA256SUMS` next to it (or `--rom-sha256`); the TWRP image against
[`checksums.sha256`](checksums.sha256) (SHA-256 `c53687b5…ddabd2d` for bandit). The ROM zip must declare
the phone in its OTA metadata; it contains the phone's firmware.

## Requirements

- For **Full**: the phone **unlocked with [WPinternals](https://github.com/ReneLergner/WPinternals)**
  (needs a Windows PC), which also switches it to mass storage mode. After unlocking you may move the
  cable to a Linux PC or a Mac: the phone stays in mass storage mode until it restarts.
- Battery above 50%, a good USB cable, no USB hub.
- Nothing to install for the installer itself: it is one program, with the kit in `payload/` next to it.
- **Android Platform Tools** (`fastboot`, `adb`): the installer can download Google's copy into `tools/`. An adb older than 1.0.39 (for example a 2015 `C:\adb`) does not work with TWRP, so the installer replaces it with its own copy.
- Windows: a driver for fastboot and adb, *Google, Inc. - Android Bootloader Interface* from the optional
  driver updates of Windows Update (the downloadable
  [Google USB driver](https://developer.android.com/studio/run/win-usb) does not list lk1st's fastboot id,
  `18d1:d00d`). The BCD is written by the installer's own writer, as on Linux (Windows' `bcdedit`
  only with `LUMIA_BCD_WRITER=bcdedit`).
- Linux: `util-linux`, `ntfs3` or `ntfs-3g` for the firmware step. The BCD is written by the
  installer itself (`regfw.rs`), no extra package is needed.
- For the window on Linux: GTK 4 (`libgtk-4-1` on Debian and Ubuntu, `gtk4` on Arch and Fedora), which
  is loaded when the installer starts. Without it, or without a display, the installer works in the
  terminal as with `--text`.
- macOS 12 or later, Apple silicon or Intel: nothing to install, the window included (it is SwiftUI, a
  part of the program). The disks are read with `diskutil`, the firmware step reads NTFS with what macOS
  has, and no driver is needed for fastboot and adb. The program is not signed by a registered Apple
  developer: unpack the package in a terminal (`tar -xzf`), which leaves no download mark on it, or take
  the mark off with the command the launcher prints.

## Usage

```bash
./installer.sh            # Linux and macOS (asks for sudo)
```

```bat
bandit-installer.exe      :: Windows (asks for administrator rights); installer.bat does the same
```

| Option | Meaning |
|---|---|
| `--device bandit\|martini` | the phone (default: the one chosen last, else `bandit`) |
| `--mode full\|clean\|update` | start that mode without the menu |
| `--rom <zip>` | ROM zip (default: the `lineage-18.1-*-<codename>.zip` in `rom/`) |
| `--rom-sha256 <hash>` | expected SHA-256 of the ROM (default: `SHA256SUMS` next to the zip) |
| `--gapps <zip>` | Google apps package to install after the ROM (default: Full and Clean ask; Update takes the zip in `gapps/`) |
| `--no-gapps` | install without Google apps and do not ask about them (for scripts: `--mode clean --no-gapps`) |
| `--twrp <img>` | TWRP image (default: the phone's one in `twrp/`); it must be listed in `checksums.sha256` with the phone's codename in its name |
| `--phase2-recovery <img>` | advanced: recovery for phase 2 instead of TWRP (it needs adb root, `dd`, `mke2fs`, `blockdev`) |
| `--serial <serial>` | use only this phone when more than one device is on adb/fastboot (also `ANDROID_SERIAL`) |
| `--adb <path>`, `--fastboot <path>` | use these executables |
| `--lang en\|it` | interface language (default: English, or the one last chosen in the settings) |
| `--text` | terminal interface, for SSH or machines without a desktop |
| `--text --action <task>` | run one task and exit (`backup`, `chain`, `verify`, `phase2`, `boot`, `diag`…) |
| `--work <folder>` | backups, logs and progress (default `work/` next to the installer) |
| `--no-elevate` | do not ask for administrator/root rights (enough for Clean and Update) |
| `--allow-untested` | for testers: also offer the modes still locked for the phone (the Full mode of the Lumia 930, which has not run end to end on one yet) |

Examples: `./installer.sh --text --mode update`, `installer.bat --mode clean --lang it`.
`--no-browser` and `--port` of the versions with a web page are accepted and ignored.

The installer looks for `payload/`, `rom/`, `twrp/`, `gapps/` and `tools/` in its own folder (or in the folder
`BANDIT_ROOT` names). Closing the window ends the installer; a task that is running is asked to stop
first, as with the **Stop** button.

Everything the installer saves goes to `work/`: `backups/` (phone, EFIESP and phase 2 provisioning
copies), `private/` (firmware), `logs/` (session logs, TWRP `recovery.log` of every install) and
`state.json`. Backups and firmware contain personal and modem data and Nokia/Microsoft files:
**do not publish them**.

## Updating later

Put the new `lineage-18.1-…-<codename>.zip` and its `SHA256SUMS` in `rom/` (remove the old zip), enable
USB debugging in Android (Settings → System → Developer options) and run **Update**. Data is kept, and so
are the Google apps ([Google apps](#google-apps-optional)).

## Safety

- **Volume up at power-on always opens flash mode**, the way back with WPinternals. The installer
  refuses any BCD that would change that action.
- Windows is erased only in the **Full** mode, only after the backup of the provisioning partitions
  and only after you type `ERASE WINDOWS`. Before that it checks that lk1st is the default boot entry
  (otherwise the phone would have nothing to start).
- Every other destructive step asks for a word: `INSTALL` (EFIESP), `ERASE` (Clean), `UPDATE` (Update
  over another system), `WRITE`, `RESTORE`.
- The ROM and TWRP are checked with SHA-256 before the phone is touched. TWRP is only started in RAM,
  never flashed. TWRP's MTP is never used.
- The Google apps package the installer downloads is pinned with its SHA-256 too. The package is written
  only after the ROM is installed and its boot partition checked, and the phone is not restarted when the
  package fails.
- The new partition table is computed on the PC, checked with an independent parser before and after
  writing, and every partition outside Data, MainOS and MMOS stays byte for byte as it was.
- The BCD is never copied from another phone: the new entry takes the EFIESP device element from an
  entry already on the same partition, and the new BCD is read back and checked before it is written.
- The kit files have pinned SHA-256 hashes ([`payload/payload.json`](payload/payload.json)), and the
  entry point of each lk1st ELF must match the one written in the kit. An lk1st never tried on a phone
  is marked *untested* and the boot chain step says how to go back before writing it.
- The phone model is read from the phone (DPP) and must match the chosen phone: see
  [One installer, several phones](#one-installer-several-phones).
- With more than one Android device connected the installer stops: disconnect the others or use
  `--serial`.

## Known limitations

- `adb sideload` stops around **47%** with `Total xfer: 1.00x`: normal for this block-based ROM. The
  installer decides from the TWRP log, not from that number.
- The `twrp` command line client prints **`Segmentation fault`** after each command: the command has
  run; the installer checks the TWRP log instead of the exit code.
- Do not open the phone in a file manager or MTP tool on the PC while the installer runs: an MTP client
  makes adb lose the phone in TWRP.
- The **first start** after an install takes several minutes (longer after Clean or Full).
- Phase 2 was run on an RM-937 on 2026-11-01 with the ROM's own recovery (`kit/phase2/phase2.py`). The
  installer runs the same sequence with **TWRP**, which has adb as root and the same USB properties,
  plus `dd`, `mke2fs` and `blockdev`: this combination ran on a real Lumia 930 (2026-11-13). If TWRP lacks a tool, the installer stops before writing anything; `--phase2-recovery` then
  takes the ROM's recovery image.
- The Windows-specific parts (disk and USB detection) have been run on Windows only by testers so far.
- **Google apps: not yet run on a phone.** The step was tried on the simulated phone only. Not known yet
  from a real phone: whether MindTheGapps' installer finds the system partition in this TWRP without the
  `/dev/block/bootdevice` link, how much room the ROM's file system leaves, and whether the ROM's
  `addon.d` carries the Google apps over in an Update (the installer checks that last one on every Update,
  and stops before the restart if they are gone).

## Getting out of a boot loop

1. **If adb still answers** during the loop (`adb devices` shows the phone; USB debugging must have
   been enabled and this PC authorised): run **Update** (keeps data) or **Clean**. The installer itself
   sends `adb reboot bootloader`.
2. **If adb never comes up**, make lk1st stop in fastboot by spoiling the boot image header (Linux,
   phone in mass storage through flash mode and WPinternals; not yet tried on the phone): find the
   `boot` partition with `lsblk -o NAME,PARTLABEL`, check the name twice, then
   `sudo dd if=/dev/zero of=/dev/sdX<n> bs=4096 count=1 conv=fsync`. lk1st, finding no valid boot
   image, stays in fastboot: run **Update** or **Clean**.
3. **Last resort**: volume up at power-on (flash mode), then WPinternals or Windows Device Recovery
   Tool to flash a Windows FFU. Then start again with **Full**.

## Advanced tools

The single steps are also available on their own, for development and recovery:

| Task | Phone mode | Writes to the phone |
|---|---|---|
| **Backup** | mass storage | no: GPT, every partition under 512 MiB (read twice and compared), optional full compressed image, SHA-256 list |
| **Firmware** | mass storage | no: ADSP/WCNSS/modem/Venus firmware, audio and Wi-Fi calibration, ACPI tables and registry from Windows; `.mbn` split into `.mdt` + `.bNN` |
| **Boot chain** | mass storage | EFIESP only: BootShim, lk1st and a BCD entry, after a backup of EFIESP (files and raw image) |
| **Check lk1st** | restart → fastboot | no: waits for lk1st, explains what it sees on the way, saves `getvar all` and the lk1st log |
| **Android partitions** | fastboot → TWRP | yes: phase 2 alone (erases Windows), no ROM |
| **Boot in RAM** | fastboot | no: `fastboot boot` of the K1 test kernel or of a `boot.img` from a build |
| **Previous boot log** | fastboot | no: ram console (ramoops) and lk1st log after a hang |
| **Write partition** | fastboot | yes: `fastboot flash` of Android partitions only (`boot`, `recovery`, `system`…) |
| **Restore EFIESP** | mass storage | yes: back to a backup, by files (every system) or whole image (Linux and macOS) |
| **Diagnostics** | any | no |

## Status

The installer was written in Python up to 0.3.5, and **every run on a real phone below was made with
that Python installer**. This Rust port follows it step by step: its flow, mass storage and layout
tests were ported and pass, and its partition table, FAT, registry hive and BCD writers produce the
same bytes as the Python ones on the test data. **The Rust program itself has not yet been run on a
phone.**

| Part | State |
|---|---|
| BootShim `elf-loader-pre3` + lk1st `base-0ff` (1520) | fastboot verified on an RM-937 (2026-11-01) |
| lk1st `base-0ff-display` (1520, default) | on-screen fastboot menu, keys, Android from the menu and a normal restart verified on an RM-937 (2026-11-14) |
| lk1st `base-7cc` (930) | built from [lumia-msm8974/lk2nd](https://github.com/lumia-msm8974/lk2nd) branch `martini`; boots and runs fastboot on an RM-1045 (2026-11-13) |
| Lumia 930 install | backup, firmware, boot chain, phase 2 and Clean on an RM-1045 on Windows Phone 8.1 (2026-11-13), Update with TWRP in RAM and `adb sideload` (2026-11-14); Full never run end to end |
| Phase 2 sequence (GPT, format, provisioning) | run on an RM-937 with the ROM's recovery (2026-11-01); in the installer with TWRP on an RM-1045 (2026-11-13) |
| TWRP 3.7.0_9-1 in RAM, `adb sideload` of the ROM | verified on an RM-937 (2026-11-02) |
| Clean/Update flow of the installer | Clean on an RM-1045 (2026-11-13); Update with TWRP in RAM on an RM-1045 and an RM-937 (2026-11-14); also `tests/flows.rs` |
| Backup, firmware, boot chain, EFIESP restore | backup, firmware and boot chain on an RM-1045 (2026-11-13); EFIESP restore on a simulated phone only (`tests/mass.rs`) |
| Lumia 930 partition table | the GPT read from a real RM-1045 unlocked with WPinternals (W10M layout: `BACKUP_BS_NV` present, MainOS and Data differ from the 8.1 FFU); phase 2 layout and checks pass on it |
| BCD writer (built in, `regfw.rs`) | a port of the pure Python writer of 0.3.x, which wrote the same keys and values as hivex on a real 1520 BCD for every plan; the port writes the same bytes as the Python one on the test hives; **not yet used on a phone** |
| Windows disk/USB detection | run by testers on Windows with the Python installer; the port's Windows mass storage path has only been compiled and read, not run on a phone |
| Windows and Linux windows | every page, every kind of question, Stop and both languages tried on Windows 10 and on Linux (GTK 4.14) with the simulated phone |
| Google apps (MindTheGapps after the ROM) | new: on the simulated phone only (`tests/flows.rs`), with a made-up package; the real package was downloaded and read (SHA-256, `build.prop`, what its installer needs), **never installed on a phone** |
| macOS | new: built for Apple silicon and Intel and tested by the CI workflow on a Mac runner. A disk image attached as a disk stands for the phone (`tests/macos.rs`), and a script goes through the SwiftUI window in the place of a person (`tests/window/`), also as root and with the packaged program; **not yet run with a phone**, and nobody has used the window by hand yet |

## Tests

```bash
cargo test
```

Nothing talks to a real device. On Linux the tests use `sfdisk`, `parted`, `mkfs.fat` and mtools (on
macOS mtools, from Homebrew); a test whose tools are missing (as on Windows) passes without doing
anything. Every push runs them on Linux, Windows and macOS (`.github/workflows/`), and builds the three
packages.

- the unit tests in `src/` cover the parsers and writers (GPT, FAT, registry hive, BCD, boot images),
  the texts and the model of the window;
- `tests/layout.rs` compares the computed partition table with what `parted` produces from the
  Android4Lumia950 `partition.sh`, on the 1520 table and on the GPT of a real 930;
- `tests/flows.rs` runs the three modes in `--text` mode against a fake phone (`tests/fake/fakephone.rs`,
  built as a program and copied as `adb` and `fastboot`) whose eMMC is a sparse disk image with the
  1520's partition table; the same file covers the Google apps: the question, the package checks, the
  second sideload, a package that fails, a file system that has to grow, and the three cases of an Update;
- `tests/phone.rs` checks the detection of outdated tools and the binary reads through adb;
- `tests/mass.rs` runs the mass storage tasks (backup, firmware, boot chain, EFIESP restore) with
  `--test` on a disk image (`LUMIA_TEST_DISK`, read and written with mtools, no root): model checks,
  the wrong phone, the Lumia Icon, the 930's locked Full mode. The boot chain runs on a made-up BCD,
  or on a real one with `LUMIA_TEST_BCD=<EFI/Microsoft/Boot/BCD of a phone backup>`; none is shipped;
- `tests/bcd.rs` checks the plans and the writer on that real BCD;
- `tests/macos.rs` runs the macOS back end on a disk image attached as a disk (on a Mac only; the mounts
  as root only);
- `tests/window/` holds what the workflow does with the window of macOS: `show.sh` starts the installer
  with a script in the place of the person (`BANDIT_UI_SCRIPT`), which goes through the pages, runs the
  diagnostics and opens a question, and the window saves a picture of what it shows after each. The
  pictures are kept with the workflow run. What the installer tells the window, and what it makes of
  the answers, is tested on every system (`src/gui/remote.rs`).

`tests/docker/run-tests.sh` runs everything in a Debian container that has all those tools:

```bash
LUMIA_TEST_BCD=/path/to/BCD tests/docker/run-tests.sh
```

The same `--test` mode rehearses the mass storage steps on a copy of a real phone's full backup
(`LUMIA_TEST_DISK=copy.img`, `LUMIA_TEST_DIRS="MainOS=<folder with the Windows files>"`).

## Layout

```text
Cargo.toml, build.rs, bandit-installer.manifest   the crate; the Windows manifest (controls, DPI);
                              build.rs also compiles the Swift code on macOS
.cargo/config.toml            the oldest macOS the program starts on
installer.sh, installer.bat   launchers: run the program, or build it first in a source checkout
scripts/build-release.sh      the release package for the system it runs on
.github/workflows/            ci.yml: tests and packages on every push; release.yml: a draft release for a
                              version tag; build.yml: what both run, on Linux, Windows and macOS
checksums.sha256   pinned TWRP image(s) and the Google apps package the installer downloads
rom/, twrp/        where the ROM zip (+ SHA256SUMS) and the TWRP image go
gapps/             where a Google apps package goes (optional)
src/
  main.rs      the program: calls app.rs
  app.rs       arguments, privileges, text interface
  core.rs      what every part shares: errors, the front end contract, progress, the kit
  i18n.rs      English and Italian
  devices.rs   the phones: models, ROM/TWRP names, payload folder, modes ready
  gui/         the window: mod.rs (what it shows and does), win32.rs (Windows), gtk.rs (Linux),
               swiftui.rs and remote.rs (macOS: everything goes to the Swift code as JSON)
  steps.rs     the tasks and the three modes
  android.rs   ROM, TWRP and Google apps checks, lk1st fastboot, TWRP over adb, wipe, sideload
  phase2.rs    Android partitions: provisioning backup, GPT, format, provisioning
  layout.rs    the Android partition table (as partition.sh leaves it) and its check
  fat.rs       FAT12/16 reader and formatter (DPP, EFIESP, aboot, modem)
  bcd.rs       BCD plan, writers (built in, bcdedit) and checks
  regf.rs      read-only registry hive parser
  regfw.rs     registry hive writer (the BCD writer)
  gpt.rs       GPT parser (the phone's partitions are always read from its GPT)
  images.rs    BootShim ELF checks, boot image header, PIL firmware split
  phone.rs     phone mode from USB ids, fastboot and adb
  sysdeps/     Linux, macOS and Windows specifics, and the disk image of the tests
  testkit.rs   made-up phones for the tests
macos/         the window of macOS in SwiftUI: it draws what src/gui tells it, and is linked into the program
payload/       BootShim (shared); bandit/ and martini/: lk1st builds, test kernels; pinned hashes
tests/         layout, flow and mass storage tests, the macOS back end on a disk image, the scripts
               that go through the window of macOS, the fake adb/fastboot, Docker runner
```

Build from source with `cargo build --release` (Rust 1.87 or newer; on macOS also Xcode or its Command
Line Tools, whose Swift compiler builds the window); `installer.sh` and `installer.bat` do it when the
program is not there yet.

A release: set `version` in `Cargo.toml`, commit, then push the tag `v<version>`. The release workflow
runs the tests on the three systems, builds the three packages with `scripts/build-release.sh` and
leaves a **draft** release with them, `SHA256SUMS` and the standard text
(`.github/release-notes.md`): add what changed and what was tried on a phone, then publish it. A tag
with a hyphen (`v0.3.6-test1`) makes a pre-release.

## Credits

- **Android4Lumia950** (djokcho, EpicLPer, j0sh1x, sonic011gamer and the community): the
  [Lumia 950/950 XL installer](https://github.com/Android4Lumia950/installer) (branch `cityman-temp`):
  the modes, the partition layout of `partition.sh`, the provisioning of `provision.sh` and the BCD this
  installer takes as its model.
- **imbushuo (Bingxing Wang)**: [boot-shim](https://github.com/imbushuo/boot-shim), release
  `elf-loader-pre3` (ARM32), the UEFI application that loads lk1st. Included unmodified.
- **msm8916-mainline**: [lk2nd](https://github.com/msm8916-mainline/lk2nd), base of lk1st; Lumia ports in
  [lumia-msm8974/lk2nd](https://github.com/lumia-msm8974/lk2nd) (branches `bandit` and `martini`).
- **MindTheGapps**: the [Google apps package](https://github.com/MindTheGapps/11.0.0-arm) the installer
  offers to download. It is not part of this repository or of the release packages.
- **Mainline4Lumia** (Dominduchami): [lk2nd `martini-support`](https://github.com/Mainline4Lumia/lk2nd/tree/martini-support),
  the Lumia 930 lk1st device tree and its 0x7CC00000 load address.
- **KorelisLabs**: [lumia-1520-mainline](https://github.com/KorelisLabs/lumia-1520-mainline): 1520 boot
  chain, lk1st device tree and load address, and the PIL split format reproduced in `images.rs`.
- **René Lergner (HeathCliff)**: [WPinternals](https://github.com/ReneLergner/WPinternals), unlock and
  mass storage mode.
- **Richard W.M. Jones (Red Hat)**: [hivex](https://libguestfs.org/hivex.3.html), the first Linux BCD
  writer, whose way of changing a hive `regfw.rs` follows.
- **Joachim Metz**: the regf format notes of [libregf](https://github.com/libyal/libregf)
  (`documentation/Windows NT Registry File (REGF) format.asciidoc`), the reference for `regf.rs` and
  `regfw.rs`.
- **TeamWin**: [TWRP](https://twrp.me), the recovery the installer starts in RAM (bandit build from
  [android_device_nokia_bandit](https://github.com/lumia-msm8974/android_device_nokia_bandit/tree/twrp-9.0)).
- **Markynose (Mark Buchok)**: [lumia930-linux](https://github.com/Markynose/lumia930-linux), the
  BootShim → lk1st chain on the Lumia 930 (ELF entry 0x7cc00000).
- **zh / hao (2314372037)**: [android_device_nokia_martini](https://github.com/2314372037/android_device_nokia_martini)
  and its [installer](https://github.com/2314372037/installer) branch `martini`: the 930 model codes and
  the confirmation that the 950 XL partition scheme fits the 930.
- **LineageOS** and the `oppo_msm8974` kernel the bandit kernel is based on.
- Google for the Android Platform Tools and USB driver.
- The authors of the Rust crates the program is built with: `ureq`, `zip`, `zstd`, `sha2`, `serde_json`,
  `regex-lite`, `windows-sys`, `libc` and `embed-manifest`.

---

## In italiano

Installer per LineageOS 18.1 (Android 11) sui Lumia MSM8974: Lumia 1520 (`bandit`) e
Lumia 930 (`martini`, RM-1045: build di prova; ogni passo è stato eseguito su un RM-1045, la modalità Completa resta bloccata).
Il telefono si sceglie nella pagina di installazione o con `--device`; l'installer legge comunque il
modello dal telefono (DPP) e si ferma se non corrisponde. Per Windows, Linux e macOS: un solo programma, con
una finestra nativa (controlli Win32 su Windows, GTK 4 su Linux, SwiftUI su macOS; interfaccia in inglese, italiano
dalle impostazioni o con `--lang it`; `--text` per il terminale). Tre modalità: **Completa** (da Windows sbloccato con WPinternals: backup,
catena BootShim → lk1st, partizioni Android con **Windows cancellato**, ROM), **Pulita** (partizioni
Android già presenti: dati cancellati, ROM) e **Aggiornamento** (questa ROM già installata: dati
conservati). La TWRP viene solo avviata in RAM. Metti lo zip della ROM e il suo `SHA256SUMS` in `rom/`;
la TWRP in `twrp/` (o la scarica l'installer). Pacchetti nella
[pagina delle release](https://github.com/lumia-msm8974/bandit-installer/releases), istruzioni complete
nella **[guida in italiano](docs/GUIDA.md)**. Avvio: `./installer.sh` su Linux e macOS, `bandit-installer.exe`
(o `installer.bat`) su Windows. Il volume su all'accensione resta sempre la modalità flash per il recupero.

### Prima di cominciare: sbloccare il bootloader (solo Windows)

**WPinternals è uno strumento separato**, di René Lergner
([github.com/ReneLergner/WPinternals](https://github.com/ReneLergner/WPinternals)): **non fa parte di
questo installer** e **funziona solo su Windows**. Per la Completa serve due volte, prima che
l'installer tocchi il telefono: per **sbloccare il bootloader** e per passare in **mass storage**
(*Switch to Mass Storage Mode*), che si attiva solo da WPinternals, quindi solo da Windows. Lo sblocco si
fa sempre prima su un PC Windows, anche se poi usi l'installer su Linux o macOS: sblocca e passa in mass storage
su Windows, poi sposta il cavo USB sull'altro computer; il telefono resta in mass storage fino al riavvio. Se
si riavvia prima della catena di avvio, rimettilo in mass storage da WPinternals su Windows. Dopo la
catena di avvio l'installer usa solo fastboot e adb: Pulita e Aggiornamento non hanno bisogno di
WPinternals.
