#!/usr/bin/env bash
# No GUI or daemon. Exercise the installed launcher with an isolated home.
set -eu
cd "$(dirname "$0")/.."
tmp=$(mktemp -d)
trap 'rm -rf -- "$tmp"' EXIT
export HOME="$tmp/home dir"
mkdir -p "$HOME/bin"
export PATH="$HOME/bin:$PATH"
ln -s /bin/true "$HOME/bin/notify-send"
export SOMEWHERE_DESKTOP_STORE="$HOME/test store/db"
bash scripts/install-linux.sh --binary /usr/bin/true --version 0.2.0
launch="$HOME/.local/share/somewhere-desktop/launch.sh"
grep -Fq "Exec=/bin/bash \"$launch\" " "$HOME/.local/share/applications/somewhere-desktop.desktop"
bash "$launch" touch "$tmp/first"
test -f "$tmp/first"

# A direct launch owns the database, or an earlier click is still starting.
for lock in "$SOMEWHERE_DESKTOP_STORE.lock" "$SOMEWHERE_DESKTOP_STORE.launch.lock"; do
  exec 7>>"$lock"
  flock -xn 7
  bash "$launch" touch "$tmp/duplicate"
  test ! -e "$tmp/duplicate"
  exec 7>&-
done

# Stale files without a lock must not block a restart.
bash "$launch" touch "$tmp/new"
test -f "$tmp/new"
