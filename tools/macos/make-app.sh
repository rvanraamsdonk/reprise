#!/bin/sh
# Builds Reprise.app (Apple silicon and Intel in one) and a disk image.
# Run on a Mac from the repository root: tools/macos/make-app.sh
# Needs Rust with the aarch64-apple-darwin and x86_64-apple-darwin targets,
# and the Xcode command line tools.
set -eu

VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
OUT=target/macos
APP=$OUT/Reprise.app

for target in aarch64-apple-darwin x86_64-apple-darwin; do
  MACOSX_DEPLOYMENT_TARGET=11.0 cargo build --release --target "$target" -p reprise-app -p reprise-cli
done

rm -rf "$OUT"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
for bin in reprise-app reprise; do
  lipo -create -output "$APP/Contents/MacOS/$bin" \
    "target/aarch64-apple-darwin/release/$bin" "target/x86_64-apple-darwin/release/$bin"
done
sed "s/__VERSION__/$VERSION/g" tools/macos/Info.plist > "$APP/Contents/Info.plist"

# Icon from the 256 px picture the Windows installer uses.
ICONSET=$OUT/Reprise.iconset
mkdir -p "$ICONSET"
for size in 16 32 128 256; do
  sips -z $size $size installer/reprise.png --out "$ICONSET/icon_${size}x${size}.png" >/dev/null
  double=$((size * 2))
  if [ $double -le 256 ]; then
    sips -z $double $double installer/reprise.png --out "$ICONSET/icon_${size}x${size}@2x.png" >/dev/null
  fi
done
iconutil -c icns "$ICONSET" -o "$APP/Contents/Resources/Reprise.icns"
rm -rf "$ICONSET"

cp LICENSE "$APP/Contents/Resources/"
cp crates/reprise-app/ui/fonts/*.txt "$APP/Contents/Resources/"

# Ad-hoc signature: enough for Apple silicon to run it. Not notarized.
codesign --force --deep --sign - "$APP"

STAGE=$OUT/dmg
mkdir -p "$STAGE"
cp -R "$APP" "$STAGE/"
ln -s /Applications "$STAGE/Applications"
hdiutil create -volname "Reprise $VERSION" -srcfolder "$STAGE" -ov -format UDZO \
  "$OUT/Reprise-$VERSION-macOS.dmg" >/dev/null
rm -rf "$STAGE"
echo "$OUT/Reprise-$VERSION-macOS.dmg"
