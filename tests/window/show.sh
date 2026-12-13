#!/bin/sh
# Runs the installer with its window and one of the scripts of this folder in the place of
# the person, as the workflow does on a Mac (.github/workflows/build.yml).
#
# Usage: tests/window/show.sh <script> <folder for the pictures> <program> [its arguments…]
#
# It fails when the program does not end by itself with 0, or when a picture that the script
# asks for is not there. The program is stopped after three minutes.
set -eu

script=$1
shots=$2
shift 2
mkdir -p "$shots"
played="$shots/$(basename "$script")"
sed "s|@SHOTS@|$shots|g" "$script" > "$played"

BANDIT_UI_SCRIPT="$played" "$@" < /dev/null &
pid=$!
# (with sudo in front, the program belongs to root)
( sleep 180; kill -9 "$pid" || sudo -n pkill -9 -x bandit-installer ) > /dev/null 2>&1 &
watch=$!
# the screen as a person sees it, where the system lets a program look at it: not needed, and
# not checked
( sleep 5; screencapture -x "$shots/screen-early.png"; sleep 18; screencapture -x "$shots/screen-late.png" ) > /dev/null 2>&1 &

rc=0
wait "$pid" || rc=$?
kill "$watch" 2> /dev/null || true
echo "the program ended with $rc"
ls -l "$shots"
[ "$rc" -eq 0 ] || exit 1
missing=$(sed -n 's|.*"snapshot","path":"\([^"]*\)".*|\1|p' "$played" | while read -r picture; do
    [ -s "$picture" ] || echo "$picture"
done)
[ -z "$missing" ] || { echo "the window did not save: $missing"; exit 1; }
