Android installer for the Nokia Lumia 1520 (bandit) and the Nokia Lumia 930 (martini, RM-1045), for Windows, Linux and macOS.

**Experimental.** Before you start, unlock the bootloader with [WPinternals](https://github.com/ReneLergner/WPinternals), a separate tool that runs only on Windows (also if you then use the installer on Linux or macOS).

## Downloads

| System | File |
|---|---|
| Windows 10/11 (64-bit) | `bandit-installer-@VERSION@-windows.zip`: nothing to install except the driver for fastboot and adb (see the guide) |
| Linux (x86-64) | `bandit-installer-@VERSION@-linux.tar.gz`: needs util-linux and NTFS support; GTK 4 for the window |
| macOS 12 or later (Apple silicon and Intel) | `bandit-installer-@VERSION@-macos.tar.gz`: nothing to install. Unpack it with `tar -xzf` in Terminal |

The packages are built from the tag `@TAG@` by the release workflow of this repository. `SHA256SUMS` lists them, and each has a build attestation: `gh attestation verify <file> --repo @REPO@`.

The installer downloads `adb` and `fastboot` when they are missing. Put the ROM zip of your phone with its `SHA256SUMS` in `rom/`: [Lumia 1520](https://github.com/lumia-msm8974/android_device_nokia_bandit/releases/latest), [Lumia 930](https://github.com/lumia-msm8974/android_device_nokia_martini/releases/latest). The installer downloads the TWRP when it is missing, and the Google apps (MindTheGapps, optional) when you ask for them in the Full or Clean mode. Then follow the guide:
**[English](https://github.com/@REPO@/blob/@TAG@/docs/GUIDE.md)** ·
**[Italiano](https://github.com/@REPO@/blob/@TAG@/docs/GUIDA.md)**.

## Changes and tests

<!-- Before publishing: what changed since the last version, and what was run on a phone with this one. -->
