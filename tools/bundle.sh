#!/bin/sh
# Build a release Steamac.app in target/ (ad-hoc signed).
#   tools/bundle.sh            build target/Steamac.app
#   tools/bundle.sh --install  also copy it to /Applications
set -eu

ROOT=$(cd "$(dirname "$0")/.." && pwd)
RES="$ROOT/crates/app/resources"
APP="$ROOT/target/Steamac.app"
INSTALL=0
for a in "$@"; do
    case "$a" in
        --install) INSTALL=1 ;;
        -h|--help) sed -n '2,4p' "$0"; exit 0 ;;
        *) echo "unknown option: $a" >&2; exit 2 ;;
    esac
done

cd "$ROOT"
cargo build --release -p app

VERSION=$(sed -n 's/^version *= *"\(.*\)"/\1/p' Cargo.toml | head -n 1)

rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp target/release/app "$APP/Contents/MacOS/steamac"
sed "s/__VERSION__/$VERSION/g" "$RES/Info.plist" > "$APP/Contents/Info.plist"
printf 'APPL????' > "$APP/Contents/PkgInfo"

# Icon: icon.png (1024x1024, rendered once from icon.svg) -> .iconset -> .icns.
PNG="$RES/icon.png"
TMP=$(mktemp -d)
trap 'rm -rf "$TMP"' EXIT
if [ ! -f "$PNG" ]; then
    qlmanage -t -s 1024 -o "$TMP" "$RES/icon.svg" >/dev/null 2>&1
    PNG="$TMP/icon.svg.png"
fi
SET="$TMP/Steamac.iconset"
mkdir "$SET"
for s in 16 32 128 256 512; do
    d=$((s * 2))
    sips -z "$s" "$s" "$PNG" --out "$SET/icon_${s}x${s}.png" >/dev/null
    sips -z "$d" "$d" "$PNG" --out "$SET/icon_${s}x${s}@2x.png" >/dev/null
done
iconutil -c icns "$SET" -o "$APP/Contents/Resources/Steamac.icns"

codesign --force --deep -s - "$APP"
codesign --verify --deep "$APP"
echo "Built $APP ($VERSION)"

if [ "$INSTALL" = 1 ]; then
    rm -rf /Applications/Steamac.app
    cp -R "$APP" /Applications/
    echo "Installed /Applications/Steamac.app"
fi
