#!/usr/bin/env bash
# Installs the app from the installer that was just built and opens it with a test book. Checks that it's still
# running after a while and saves a picture of the screen.
set -euo pipefail

picture=$1
bundle=src-tauri/target/release/bundle
book=$PWD/src-tauri/tests/data/book.m4b

case $RUNNER_OS in
  Windows)
    powershell -NoProfile -Command "Start-Process -Wait (Get-Item $bundle/nsis/*-setup.exe).FullName /S"
    folder=$(cygpath "$LOCALAPPDATA")/PoolReads
    app=$folder/poolreads.exe
    ;;
  macOS)
    hdiutil attach -nobrowse -mountpoint /tmp/poolreads "$bundle"/dmg/*.dmg
    cp -R /tmp/poolreads/PoolReads.app /Applications/
    hdiutil detach /tmp/poolreads
    codesign --verify --deep --strict --verbose=2 /Applications/PoolReads.app
    folder=/Applications/PoolReads.app/Contents/Resources
    app=/Applications/PoolReads.app/Contents/MacOS/poolreads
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

"$app" "$book" &
pid=$!
sleep 30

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
  Linux) import -window root "$picture" ;;
esac

if ! kill -0 "$pid" 2>/dev/null; then
  wait "$pid" && code=0 || code=$?
  echo "::error::The app closed by itself (exit code $code)"
  exit 1
fi
echo "The app is still open"
kill "$pid"
