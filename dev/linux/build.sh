#!/bin/sh
# Runs inside the container. Works on a copy, so Windows and Linux builds don't mix.
set -e
cd /src
tar -c --exclude=./node_modules --exclude=./target --exclude=./dist --exclude=./.git --exclude=./dev/tls . | tar -x -C /work
cd /work
npm ci --no-audit --no-fund
rm -rf target/release/bundle
npx tauri build --bundles deb,rpm,appimage
mkdir -p /src/target/linux
rm -f /src/target/linux/*
cp target/release/bundle/deb/*.deb target/release/bundle/rpm/*.rpm target/release/bundle/appimage/*.AppImage /src/target/linux/
ls -lh /src/target/linux
