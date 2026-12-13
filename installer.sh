#!/bin/sh
# Android installer for the Nokia Lumia 1520 (bandit) and 930 (martini), launcher for Linux and macOS.
# Options are passed through, for example: ./installer.sh --lang it --text
cd "$(dirname "$0")" || exit 1
SYSTEM=Linux
if [ "$(uname -s)" = Darwin ]; then
    SYSTEM=macOS
    # macOS marks what a browser downloaded, and does not start a marked program that has no
    # signature of a registered developer. Taking the mark off is for the person to decide
    if [ -f ./bandit-installer ] && xattr -p com.apple.quarantine ./bandit-installer >/dev/null 2>&1; then
        echo "macOS marked this download (quarantine) and will not start the installer, which is not"
        echo "signed by a registered developer. If you trust this package, take the mark off and"
        echo "start it again:"
        echo "    xattr -dr com.apple.quarantine \"$PWD\""
        exit 1
    fi
fi
# the release package has the program next to this file; a source checkout builds it
for exe in ./bandit-installer ./target/release/bandit-installer; do
    [ -x "$exe" ] && exec "$exe" "$@"
done
command -v cargo >/dev/null 2>&1 || {
    echo "The bandit-installer program is not here and there is no cargo to build it."
    echo "Download the $SYSTEM package from the releases page, or install Rust: https://rustup.rs"
    exit 1
}
cargo build --release --bin bandit-installer || exit 1
exec ./target/release/bandit-installer "$@"
