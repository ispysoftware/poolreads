#!/usr/bin/env bash
# Packs the source of the app and of every library in it, and adds it to a release.
set -euo pipefail

tag=$1
name=PoolReads-${tag#v}-source-with-libraries
mkdir -p "pack/$name"
git archive HEAD | tar -x -C "pack/$name"
cd "pack/$name"
(cd src-tauri && mkdir .cargo && cargo vendor --locked --versioned-dirs vendor > .cargo/config.toml)
npm ci --omit=dev --ignore-scripts
cd ..
tar -c "$name" | xz -T0 > "$name.tar.xz"
gh release upload "$tag" --repo "$GITHUB_REPOSITORY" "$name.tar.xz"
