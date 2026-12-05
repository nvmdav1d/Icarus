#!/bin/sh
# Build the Mac Steamworks pieces (universal arm64 + x86_64) and put them where the runner looks:
#   ~/Library/Application Support/steamac/bridge/mac/{steamclient.dylib,steamac-ipcd}
# Not under ~/Desktop etc. on purpose: those folders are privacy-protected, and a process started
# outside the app (or a game) can block reading them.
# Needs: rustup target add x86_64-apple-darwin
set -e
root="$(cd "$(dirname "$0")/.." && pwd)"
out="${STEAMAC_BRIDGE_MAC_DIR:-$HOME/Library/Application Support/steamac/bridge/mac}"
mkdir -p "$out"
cd "$root"
for t in aarch64-apple-darwin x86_64-apple-darwin; do
  cargo build -q --release -p bridge-mac -p ipcd --target "$t"
done
lipo -create -output "$out/steamclient.dylib" \
  target/aarch64-apple-darwin/release/libsteamclient.dylib target/x86_64-apple-darwin/release/libsteamclient.dylib
lipo -create -output "$out/steamac-ipcd" \
  target/aarch64-apple-darwin/release/steamac-ipcd target/x86_64-apple-darwin/release/steamac-ipcd
# lipo drops the linker's ad-hoc signatures; arm64 refuses unsigned code.
codesign -s - -f "$out/steamclient.dylib" "$out/steamac-ipcd" 2>/dev/null
echo "installed to $out"
