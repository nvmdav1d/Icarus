#!/bin/sh
# End-to-end check of the Steamworks bridge, 32- and 64-bit.
# Builds the Windows pieces, then runs crates/probe through the engine as if it were the game
# (Spacewar, app 480). The probe unlocks one test achievement on the signed-in account and locks it
# again, so it needs a saved login:  STEAMAC_NO_KEYCHAIN=1 cargo run -p steam --example owned
set -e
root="$(cd "$(dirname "$0")/.." && pwd)"
cd "$root"
tools/build-bridge.sh >/dev/null
(cd crates/probe && cargo build --release 2>&1 | tail -1)
logs="$HOME/Library/Application Support/steamac/logs/480"
fail=0
for arch in i686 x86_64; do
  exe="$root/crates/probe/target/$arch-pc-windows-msvc/release/probe.exe"
  FLOW_HOLD=30 STEAMAC_DEV_EXE="$exe" STEAMAC_NO_KEYCHAIN=1 cargo run -q -p engine --example flow -- 480 >/dev/null 2>&1 || true
  log="$(ls -t "$logs"/*.log | head -1)"
  if grep -aq "ALL PASS" "$log"; then echo "$arch: ALL PASS"; else echo "$arch: FAILED"; grep -aE "FAIL" "$log" | tr -d '\r'; fail=1; fi
done
exit $fail
