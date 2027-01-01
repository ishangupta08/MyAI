#!/bin/bash
# Builds dist/MyAI-Mac.dmg for Macs with Apple Silicon. Needs Rust and Apple's command line tools.
set -euo pipefail
cd "$(dirname "$0")/.."
export MACOSX_DEPLOYMENT_TARGET=14.0
cargo build --release --bins

# The app is a folder with a fixed layout.
app=target/mac/MyAI.app
rm -rf target/mac
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources" dist
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
sed "s/VERSION/$version/" package/Info.plist > "$app/Contents/Info.plist"
cp target/release/myai-window "$app/Contents/MacOS/MyAI"
cp LICENSE data/NOTICE.md "$app/Contents/Resources/"
# The list of models: a fresh one from `myai build`, or the one in the project.
if [ -f catalogue.json ]; then cp catalogue.json "$app/Contents/Resources/"; else gunzip -c data/catalogue.json.gz > "$app/Contents/Resources/catalogue.json"; fi

# The icon in every size a Mac asks for.
icons=target/mac/MyAI.iconset
mkdir "$icons"
for n in 16 32 128 256 512; do
  sips -z $n $n package/icon.png --out "$icons/icon_${n}x$n.png" > /dev/null
  sips -z $((n * 2)) $((n * 2)) package/icon.png --out "$icons/icon_${n}x$n@2x.png" > /dev/null
done
iconutil -c icns "$icons" -o "$app/Contents/Resources/MyAI.icns"

# Signed without an Apple account: it runs, but the first start needs the user's OK in System Settings.
codesign --force --sign - "$app"
codesign --verify --strict "$app"

# The disk image: drag MyAI to Applications.
mkdir target/mac/image
cp -R "$app" target/mac/image/
ln -s /Applications target/mac/image/Applications
hdiutil create -quiet -volname MyAI -srcfolder target/mac/image -format UDZO -ov dist/MyAI-Mac.dmg
echo "Ready: dist/MyAI-Mac.dmg ($(du -h dist/MyAI-Mac.dmg | cut -f1))"
