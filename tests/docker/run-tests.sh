#!/usr/bin/env bash
# Runs the whole test suite in a Debian container that has every disk tool the tests use,
# so that none of them is skipped.
#   tests/docker/run-tests.sh [cargo test arguments]
# LUMIA_TEST_BCD=<phone BCD> also runs the tests on a real BCD (the file is mounted
# read-only, never copied into the repository).
set -euo pipefail
here=$(cd -- "$(dirname -- "$0")" && pwd)
repo=$(cd -- "$here/../.." && pwd)
docker build -q -t lumia-installer-tests "$here" >/dev/null
# the sources are read-only; what is built stays in a volume between runs
args=(-v "$repo:/src:ro" -v lumia-installer-target:/target -e CARGO_TARGET_DIR=/target)
if [ -n "${LUMIA_TEST_BCD:-}" ]; then
    args+=(-v "$(realpath "$LUMIA_TEST_BCD"):/bcd/BCD:ro" -e LUMIA_TEST_BCD=/bcd/BCD)
fi
exec docker run --rm "${args[@]}" --name "lumia-installer-tests-$$" lumia-installer-tests \
    cargo test --locked "$@"
