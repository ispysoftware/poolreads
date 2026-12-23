#!/bin/bash
# Installs the newest PoolReads on a Mac, or updates it:
#   curl -fsSL https://raw.githubusercontent.com/ispysoftware/poolreads/main/install-mac.sh | bash
# It downloads the .dmg for this Mac from the Releases page, puts PoolReads in Applications and opens it.
# Set POOLREADS_DMG to install a .dmg you already have, and POOLREADS_NO_OPEN=1 to leave the app closed.
set -euo pipefail

releases=https://github.com/ispysoftware/poolreads/releases

fail() {
  echo "PoolReads wasn't installed: $1" >&2
  exit 1
}

# In a function, so that nothing runs unless the whole script arrived.
main() {
  [ "$(uname -s)" = Darwin ] || fail "this is only for Macs. Other downloads are at $releases"
  [ "$(sw_vers -productVersion | cut -d. -f1)" -ge 13 ] || fail "it needs macOS 13 or later."
  if pgrep -xq poolreads; then fail "it's open. Quit PoolReads and try again."; fi

  work=$(mktemp -d)
  trap 'hdiutil detach -quiet "$work/disk" 2>/dev/null || true; rm -rf "$work"' EXIT

  dmg=${POOLREADS_DMG:-}
  if [ -z "$dmg" ]; then
    # uname says Intel when Terminal is running under Rosetta, so ask about the chip itself.
    if [ "$(sysctl -n hw.optional.arm64 2>/dev/null)" = 1 ]; then kind=aarch64; else kind=x64; fi
    # The address of the latest release ends in its version.
    latest=$(curl -fsSL -o /dev/null -w '%{url_effective}' "$releases/latest") || fail "couldn't reach GitHub."
    tag=${latest##*/}
    case $tag in v[0-9]*) ;; *) fail "there's no release to download yet." ;; esac
    dmg=$work/PoolReads.dmg
    echo "Downloading PoolReads ${tag#v}..."
    curl -fL --progress-bar -o "$dmg" "$releases/download/$tag/PoolReads_${tag#v}_$kind.dmg" \
      || fail "the download didn't work."
  fi

  mkdir "$work/disk"
  hdiutil attach -quiet -nobrowse -readonly -mountpoint "$work/disk" "$dmg" || fail "the download couldn't be opened."
  codesign --verify --deep --strict "$work/disk/PoolReads.app" || fail "the download is damaged. Try again."

  folder=/Applications
  if [ ! -w "$folder" ]; then
    folder=$HOME/Applications
    mkdir -p "$folder"
  fi
  app=$folder/PoolReads.app
  if [ -e "$app" ]; then rm -rf "$app" || fail "couldn't replace the copy in $folder."; fi
  ditto "$work/disk/PoolReads.app" "$app" || fail "couldn't copy it to $folder."

  echo "PoolReads is in $folder."
  if [ -z "${POOLREADS_NO_OPEN:-}" ]; then open "$app"; fi
}

main
