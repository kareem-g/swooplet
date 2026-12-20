#!/bin/bash
# Makes Swooplet.app on a Mac.   ./mac_app.sh [--release]
# SIGN: the name or number of a certificate in your keychain. With one, macOS remembers the permissions after the next build; without, they have to be given again.
# KEYCHAIN: the keychain to take that certificate from, when it is in more than one.
# ENGINE: a folder with llama-server (llama.cpp b13368 or newer) to put into the app. Without it, choose the engine in Swooplet's settings.
# MODEL: a folder with the two model files to put into the app, in the same way.
set -e
cd "$(dirname "$0")/.."; kind=debug; [ "$1" = --release ] && kind=release
cargo build -p swooplet -j "${JOBS:-4}" $([ $kind = release ] && echo --release)
A="target/$kind/Swooplet.app"; rm -rf "$A"; mkdir -p "$A/Contents/MacOS" "$A/Contents/Resources"
cp "target/$kind/swooplet" "$A/Contents/MacOS/"; cp desktop/icons/icon.icns "$A/Contents/Resources/"; cp -R desktop/voice "$A/Contents/Resources/"
[ -z "$ENGINE" ] || cp -R "$ENGINE" "$A/Contents/Resources/engine"
[ -z "$MODEL" ] || cp -R "$MODEL" "$A/Contents/Resources/models"
V=$(sed -n 's/^  "version": "\(.*\)",/\1/p' desktop/tauri.conf.json)
cat > "$A/Contents/Info.plist" <<P
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>app.swooplet.desktop</string>
<key>CFBundleName</key><string>Swooplet</string>
<key>CFBundleExecutable</key><string>swooplet</string>
<key>CFBundleIconFile</key><string>icon.icns</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleShortVersionString</key><string>$V</string>
<key>CFBundleVersion</key><string>$V</string>
<key>LSMinimumSystemVersion</key><string>13.3</string>
<key>LSUIElement</key><true/>
<key>NSHighResolutionCapable</key><true/>
<key>NSMicrophoneUsageDescription</key><string>Swooplet listens while you hold its key, so that you can say what to do. The sound stays on this Mac.</string>
<key>NSAppleEventsUsageDescription</key><string>Swooplet opens the apps you ask for.</string>
</dict></plist>
P
if [ -d "$A/Contents/Resources/engine" ]; then find "$A/Contents/Resources/engine" -type f \( -name "*.dylib" -o -perm +111 \) -exec codesign --force --sign "${SIGN:--}" ${KEYCHAIN:+--keychain "$KEYCHAIN"} {} + ; fi
codesign --force --sign "${SIGN:--}" ${KEYCHAIN:+--keychain "$KEYCHAIN"} --identifier app.swooplet.desktop "$A"
codesign --verify --strict "$A" && echo "ready: $PWD/$A"
