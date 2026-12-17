#!/bin/sh
# Builds the release package for the system this runs on, from the committed tree (HEAD):
#   Linux                 dist/bandit-installer-<version>-linux.tar.gz
#   Windows (Git Bash)    dist/bandit-installer-<version>-windows.zip
#   macOS                 dist/bandit-installer-<version>-macos.tar.gz
# and adds it to dist/SHA256SUMS. Run it on each system for its package; the release
# workflow (.github/workflows/release.yml) does that for a tag.
#
# The macOS program is one file for both processors (Apple silicon and Intel): both Rust
# targets must be installed (rustup target add aarch64-apple-darwin x86_64-apple-darwin), and
# the Swift compiler of Xcode or of the Command Line Tools, which compiles the window.
#
# Usage: scripts/build-release.sh [tree]
#   tree   a commit or tree to package instead of HEAD (the check for uncommitted changes
#          is skipped then)
# RELEASE_TARGET=<triple> cross-compiles (the Rust target and its linker must be installed),
# for example x86_64-pc-windows-gnu on Linux.
set -eu

cd "$(dirname "$0")/.."
REPO=$PWD
TREE="${1:-HEAD}"
if [ "$TREE" = HEAD ] && [ -n "$(git status --porcelain --untracked-files=no)" ]; then
    echo "Commit your changes first: the packages are built from HEAD."; exit 1
fi

case "${RELEASE_TARGET:-$(rustc -vV | sed -n 's/^host: //p')}" in
    *windows*) SYSTEM=windows; EXE=bandit-installer.exe ;;
    *linux*)   SYSTEM=linux;   EXE=bandit-installer ;;
    *darwin*)  SYSTEM=macos;   EXE=bandit-installer ;;
    *) echo "No package is made for this system."; exit 1 ;;
esac

STAGE=$(mktemp -d)
trap 'rm -rf "$STAGE"' EXIT
mkdir -p dist

# the sources as committed, with the .gitattributes line endings (installer.bat in CRLF)
mkdir "$STAGE/src"
git archive --format=tar "$TREE" | tar -x -C "$STAGE/src"
VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' "$STAGE/src/Cargo.toml" | head -n 1)
[ -n "$VERSION" ] || { echo "version not found in Cargo.toml"; exit 1; }
NAME="bandit-installer-$VERSION"

# the program, built from those sources; the build folder is kept in the checkout between runs
export CARGO_TARGET_DIR="$REPO/target/package-$SYSTEM"
build() {
    (cd "$STAGE/src" && cargo build --release --locked --bin bandit-installer "$@")
}
if [ -n "${RELEASE_TARGET:-}" ]; then
    build --target "$RELEASE_TARGET"
    BUILT="$CARGO_TARGET_DIR/$RELEASE_TARGET/release/$EXE"
elif [ "$SYSTEM" = macos ]; then
    # (the oldest macOS the program starts on is set in .cargo/config.toml, for Rust and Swift alike)
    build --target aarch64-apple-darwin
    build --target x86_64-apple-darwin
    BUILT="$STAGE/$EXE"
    lipo -create -output "$BUILT" \
        "$CARGO_TARGET_DIR/aarch64-apple-darwin/release/$EXE" "$CARGO_TARGET_DIR/x86_64-apple-darwin/release/$EXE"
    # not the signature of a registered developer (there is none): the one made on the spot,
    # without which an Apple silicon Mac starts no program at all
    codesign --force --sign - "$BUILT"
    codesign --verify --strict "$BUILT"
    lipo -info "$BUILT"
else
    build
    BUILT="$CARGO_TARGET_DIR/release/$EXE"
fi

# the package: the program, the kit, the launcher and the documents.
# rom/, twrp/ and gapps/ keep only their README.txt: the ROM, TWRP and Google apps are downloaded separately
PACK="$STAGE/$NAME"
mkdir "$PACK"
for item in README.md checksums.sha256 docs payload rom twrp gapps; do
    cp -R "$STAGE/src/$item" "$PACK/$item"
done
cp "$BUILT" "$PACK/$EXE"

if [ "$SYSTEM" = windows ]; then
    cp "$STAGE/src/installer.bat" "$PACK/installer.bat"
    FILE="$NAME-windows.zip"
    rm -f "dist/$FILE"
    if command -v zip >/dev/null 2>&1; then
        (cd "$STAGE" && zip -qrX9 "$REPO/dist/$FILE" "$NAME")
    else
        # Git Bash has no zip: Windows' own tar writes one
        "$(cygpath -u "$SYSTEMROOT")/System32/tar.exe" -a -c -f "$(cygpath -w "$REPO/dist/$FILE")" -C "$(cygpath -w "$STAGE")" "$NAME"
    fi
else
    cp "$STAGE/src/installer.sh" "$PACK/installer.sh"
    chmod 755 "$PACK/installer.sh" "$PACK/$EXE"
    FILE="$NAME-$SYSTEM.tar.gz"
    if [ "$SYSTEM" = macos ]; then
        # the tar of macOS: no file of its own beside each one (._name), and root as the owner
        COPYFILE_DISABLE=1 tar -C "$STAGE" --uid 0 --gid 0 -czf "dist/$FILE" "$NAME"
    else
        tar -C "$STAGE" --owner=0 --group=0 --sort=name -czf "dist/$FILE" "$NAME"
    fi
fi

# one line per package in SHA256SUMS, also when another system's package is already there
cd dist
sha256() {
    if command -v sha256sum >/dev/null 2>&1; then sha256sum "$1"; else shasum -a 256 "$1"; fi
}
# (Git Bash marks binary mode with an asterisk: the list has the plain form everywhere)
{ [ -f SHA256SUMS ] && grep -v "[ *]$FILE\$" SHA256SUMS || true; sha256 "$FILE" | sed 's/ \*/  /'; } | sort -k 2 > SHA256SUMS.new
mv SHA256SUMS.new SHA256SUMS
cat SHA256SUMS
