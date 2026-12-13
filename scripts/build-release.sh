#!/bin/sh
# Builds the release package for the system this runs on, from the committed tree (HEAD):
#   Linux                 dist/bandit-installer-<version>-linux.tar.gz
#   Windows (Git Bash)    dist/bandit-installer-<version>-windows.zip
# and adds it to dist/SHA256SUMS. Run it on both systems for both packages.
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
if [ -n "${RELEASE_TARGET:-}" ]; then
    (cd "$STAGE/src" && cargo build --release --locked --bin bandit-installer --target "$RELEASE_TARGET")
    BUILT="$CARGO_TARGET_DIR/$RELEASE_TARGET/release/$EXE"
else
    (cd "$STAGE/src" && cargo build --release --locked --bin bandit-installer)
    BUILT="$CARGO_TARGET_DIR/release/$EXE"
fi

# the package: the program, the kit, the launcher and the documents.
# rom/ and twrp/ keep only their README.txt: the ROM and TWRP are downloaded separately
PACK="$STAGE/$NAME"
mkdir "$PACK"
for item in README.md checksums.sha256 docs payload rom twrp; do
    cp -R "$STAGE/src/$item" "$PACK/$item"
done
cp "$BUILT" "$PACK/$EXE"

if [ "$SYSTEM" = linux ]; then
    cp "$STAGE/src/installer.sh" "$PACK/installer.sh"
    chmod 755 "$PACK/installer.sh" "$PACK/$EXE"
    FILE="$NAME-linux.tar.gz"
    tar -C "$STAGE" --owner=0 --group=0 --sort=name -czf "dist/$FILE" "$NAME"
else
    cp "$STAGE/src/installer.bat" "$PACK/installer.bat"
    FILE="$NAME-windows.zip"
    rm -f "dist/$FILE"
    if command -v zip >/dev/null 2>&1; then
        (cd "$STAGE" && zip -qrX9 "$REPO/dist/$FILE" "$NAME")
    else
        # Git Bash has no zip: Windows' own tar writes one
        "$(cygpath -u "$SYSTEMROOT")/System32/tar.exe" -a -c -f "$(cygpath -w "$REPO/dist/$FILE")" -C "$(cygpath -w "$STAGE")" "$NAME"
    fi
fi

# one line per package in SHA256SUMS, also when the other system's package is already there
cd dist
# (Git Bash marks binary mode with an asterisk: the list has the plain form everywhere)
{ [ -f SHA256SUMS ] && grep -v "[ *]$FILE\$" SHA256SUMS || true; sha256sum "$FILE" | sed 's/ \*/  /'; } | sort -k 2 > SHA256SUMS.new
mv SHA256SUMS.new SHA256SUMS
cat SHA256SUMS
