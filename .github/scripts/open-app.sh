#!/usr/bin/env bash
# Opens the built app with a test book, checks that it's still running after a while and saves a picture of the screen.
set -euo pipefail

picture=$1
release=src-tauri/target/release
book=$PWD/src-tauri/tests/data/book.m4b

case $RUNNER_OS in
  Windows) app=$release/poolreads.exe ;;
  macOS) app=$release/bundle/macos/PoolReads.app/Contents/MacOS/poolreads ;;
  Linux)
    app=$release/poolreads
    export DISPLAY=:99
    Xvfb :99 -screen 0 1280x900x24 &
    sleep 2
    ;;
esac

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
