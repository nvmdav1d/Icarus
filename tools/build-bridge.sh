#!/bin/sh
# Build the Windows-side pieces (pure Rust, from the Mac) and put them where the runner looks:
#   ~/Library/Application Support/steamac/bridge/{steamclient.dll,steamclient64.dll,steam.exe}
# Needs: rustup target add i686-pc-windows-msvc x86_64-pc-windows-msvc
set -e
root="$(cd "$(dirname "$0")/.." && pwd)"
out="$HOME/Library/Application Support/steamac/bridge"
mkdir -p "$out"
(cd "$root/crates/bridge" && cargo build --release)
(cd "$root/crates/helper" && cargo build --release)
cp "$root/crates/bridge/target/i686-pc-windows-msvc/release/steamclient.dll" "$out/steamclient.dll"
cp "$root/crates/bridge/target/x86_64-pc-windows-msvc/release/steamclient.dll" "$out/steamclient64.dll"
cp "$root/crates/helper/target/x86_64-pc-windows-msvc/release/steam.exe" "$out/steam.exe"
echo "installed to $out"
