#!/bin/sh
# End-to-end check of Steamworks for native Mac games, arm64 and x86_64 (Rosetta).
# Runs crates/probe-mac through runner::native (examples/macsteam) as app 480. The probe drives the
# real libsteam_api.dylib that ships inside Valve's Steam for Mac install (read only, never copied
# into the repo); without it the test is skipped. Valve's Steam must not be running (it would answer
# instead of us). Session values are test values unless STEAMAC_STEAMID / STEAMAC_PERSONA are set.
set -e
root="$(cd "$(dirname "$0")/.." && pwd)"
api="$HOME/Library/Application Support/Steam/Steam.AppBundle/Steam/Contents/MacOS/Frameworks/Steam Helper.app/Contents/MacOS/libsteam_api.dylib"
if [ ! -f "$api" ]; then echo "SKIP: no libsteam_api.dylib from Steam for Mac at $api"; exit 0; fi
if pgrep -qif 'steam_osx|Steam.AppBundle|ipcserver'; then echo "Valve's Steam is running; quit it first"; exit 1; fi
cd "$root"
tools/build-bridge-mac.sh >/dev/null
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
ln -s "$api" "$work/libsteam_api.dylib"
fail=0
for t in aarch64-apple-darwin x86_64-apple-darwin; do
  cargo build -q -p probe-mac --target "$t"
  # The previous run's ipcd answers with its (now dead) parent's pid until it notices (<= 5 s).
  i=0; while [ -x "$work/probe-mac" ] && "$work/probe-mac" ipc >/dev/null 2>&1 && [ $i -lt 20 ]; do sleep 0.5; i=$((i+1)); done
  cp "target/$t/debug/probe-mac" "$work/probe-mac"
  out="$(cargo run -q -p runner --example macsteam -- "$work" probe-mac api ./libsteam_api.dylib 2>&1 || true)"
  if echo "$out" | grep -q "ALL PASS"; then echo "$t: ALL PASS"; else echo "$t: FAILED"; echo "$out" | grep -E "FAIL|S_API|steamac|error"; fail=1; fi
done
sleep 6
if "$work/probe-mac" ipc >/dev/null 2>&1; then echo "service still registered after the game ended"; fail=1; fi
exit $fail
