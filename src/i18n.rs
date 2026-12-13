//! Two languages: English (default) and Italian, written side by side in the code.
//!
//! `L!("testo", "text")` gives the string for the current language, and
//! `Lf!("{n} file", "{n} files")` formats the one for the current language.

use std::sync::atomic::{AtomicBool, Ordering};

static ITALIAN: AtomicBool = AtomicBool::new(false);

/// English by default; Italian only when asked (`--lang it`, `BANDIT_LANG=it` or the settings page).
pub fn detect() -> &'static str {
    let env = std::env::var("BANDIT_LANG").unwrap_or_default().to_lowercase();
    if env.starts_with("it") {
        "it"
    } else {
        "en"
    }
}

pub fn set_lang(lang: &str) {
    ITALIAN.store(lang == "it", Ordering::Relaxed);
}

pub fn get_lang() -> &'static str {
    if is_it() {
        "it"
    } else {
        "en"
    }
}

pub fn is_it() -> bool {
    ITALIAN.load(Ordering::Relaxed)
}

/// The Italian or the English value, whichever the current language asks for.
#[macro_export]
macro_rules! L {
    ($it:expr, $en:expr $(,)?) => {
        if $crate::i18n::is_it() {
            $it
        } else {
            $en
        }
    };
}

/// `format!` of the Italian or the English text. Both get the same arguments.
#[macro_export]
macro_rules! Lf {
    ($it:literal, $en:literal $(, $($arg:tt)*)?) => {
        if $crate::i18n::is_it() {
            format!($it $(, $($arg)*)?)
        } else {
            format!($en $(, $($arg)*)?)
        }
    };
}
