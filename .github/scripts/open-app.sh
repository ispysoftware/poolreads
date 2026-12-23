#!/usr/bin/env bash
# Installs the app from the installer that was just built and opens it with a test book. Checks that it's still
# running after a while and saves a picture of the screen.
set -euo pipefail

picture=$1
bundle=src-tauri/target/release/bundle
book=$PWD/src-tauri/tests/data/book.m4b

case $RUNNER_OS in
  Windows)
    # Twice, because the second time it has a copy to replace.
    for _ in 1 2; do
      POOLREADS_SETUP=$(cygpath -wa "$bundle"/nsis/*-setup.exe) POOLREADS_NO_OPEN=1 \
        powershell -NoProfile -Command "Get-Content -Raw install-windows.ps1 | iex"
    done
    folder=$(cygpath "$LOCALAPPDATA")/PoolReads
    app=$folder/poolreads.exe
    ;;
  macOS)
    # Twice, because the second time it has a copy to replace.
    for _ in 1 2; do
      POOLREADS_DMG=$(echo "$bundle"/dmg/*.dmg) POOLREADS_NO_OPEN=1 bash < install-mac.sh
    done
    codesign --verify --deep --strict --verbose=2 /Applications/PoolReads.app
    if xattr -r /Applications/PoolReads.app | grep quarantine; then exit 1; fi
    folder=/Applications/PoolReads.app/Contents/Resources
    ;;
  Linux)
    sudo apt-get install -y ./"$bundle"/deb/*.deb
    folder=/usr/lib/PoolReads
    app=/usr/bin/poolreads
    export DISPLAY=:99
    Xvfb :99 -screen 0 1280x900x24 &
    sleep 2
    ;;
esac

ls -l "$folder/licences"
for file in LICENSE.txt LICENSE-EXCEPTION.md THIRD-PARTY-NOTICES.md libraries.txt; do
  test -s "$folder/licences/$file"
done

if [ "$RUNNER_OS" = macOS ]; then
  # Through macOS, as it is from the Dock. This copy was never downloaded, so there's no warning to answer.
  open /Applications/PoolReads.app --args "$book"
  sleep 30
  pid=$(pgrep -x poolreads || true)
else
  "$app" "$book" &
  pid=$!
  sleep 30
fi

case $RUNNER_OS in
  Windows)
    powershell -NoProfile -Command "
      Add-Type -AssemblyName System.Windows.Forms, System.Drawing
      \$area = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds
      \$image = New-Object System.Drawing.Bitmap \$area.Width, \$area.Height
      [System.Drawing.Graphics]::FromImage(\$image).CopyFromScreen(0, 0, 0, 0, \$image.Size)
      \$image.Save((Join-Path (Get-Location) '$picture'))"
    ;;
  macOS) screencapture -x "$picture" ;;
  Linux)
    # The screen is plain black until the app draws something, which can take a while the first time.
    for _ in {1..30}; do
      import -window root "$picture"
      colours=$(identify -format %k "$picture")
      if [ "$colours" -gt 100 ]; then break; fi
      sleep 3
    done
    ;;
esac

if [ -z "$pid" ] || ! kill -0 "$pid" 2>/dev/null; then
  echo "::error::The app closed by itself"
  exit 1
fi
if [ "${colours:-101}" -le 100 ]; then
  echo "::error::The app is running but its window is blank"
  exit 1
fi
echo "The app is still open"
kill "$pid"
