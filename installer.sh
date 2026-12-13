#!/bin/sh
# Android installer for the Nokia Lumia 1520 (bandit) and 930 (martini), Linux launcher.
# Options are passed through, for example: ./installer.sh --lang it --text
cd "$(dirname "$0")" || exit 1
# the release package has the program next to this file; a source checkout builds it
for exe in ./bandit-installer ./target/release/bandit-installer; do
    [ -x "$exe" ] && exec "$exe" "$@"
done
command -v cargo >/dev/null 2>&1 || {
    echo "The bandit-installer program is not here and there is no cargo to build it."
    echo "Download the Linux package from the releases page, or install Rust: https://rustup.rs"
    exit 1
}
cargo build --release --bin bandit-installer || exit 1
exec ./target/release/bandit-installer "$@"
