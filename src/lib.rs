//! Android installer for the MSM8974 Nokia Lumias: 1520 (bandit) and 930 (martini).
//!
//! The boot chain it sets up: UEFI Nokia → bootmgr → BCD entry "Android (lk1st)" →
//! BootShim → lk1st (fastboot) → Android. TWRP is only ever booted in RAM.
//!
//! [`steps`], [`phase2`] and [`android`] are what the installer does; they talk to the
//! person through [`core::Ui`] and to the computer through [`sysdeps::System`], so the
//! same code runs from the window, from the terminal and against the test fakes.

#[macro_use]
pub mod i18n;
#[macro_use]
pub mod core;

pub mod android;
pub mod app;
pub mod bcd;
pub mod devices;
pub mod fat;
pub mod gpt;
pub mod gui;
pub mod images;
pub mod layout;
pub mod phase2;
pub mod phone;
pub mod regf;
pub mod regfw;
pub mod steps;
pub mod sysdeps;
#[doc(hidden)]
pub mod testkit;
pub mod util;
