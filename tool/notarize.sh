#!/bin/bash
# Sign the release build with Developer ID (hardened runtime), wrap it in a DMG, notarize and staple it.
#   flutter build macos --release && ./tool/notarize.sh
# Needs a "Developer ID Application" certificate and a notarytool profile
# (xcrun notarytool store-credentials pakon-notary --apple-id ... --team-id ...).
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd)
profile="${NOTARY_PROFILE:-pakon-notary}"
identity="${SIGN_IDENTITY:-$(security find-identity -v -p codesigning | awk -F'"' '/Developer ID Application/{print $2; exit}')}"
[ -n "$identity" ] || { echo "no Developer ID Application certificate in the keychain" >&2; exit 1; }
built="$here/build/macos/Build/Products/Release/Pakon Invert.app"
out="$here/dist"
dmg="$out/Pakon Invert.dmg"
ent="$here/tool/notarize.entitlements"
mkdir -p "$out"

# sign a copy: signing the build's own app breaks its signature on the next incremental flutter build
stage=$(mktemp -d)
app="$stage/Pakon Invert.app"
ditto "$built" "$app"
ln -s /Applications "$stage/Applications"

sign=(codesign --force --options runtime --timestamp --sign "$identity")
echo "identity: $identity"
# inside out: each framework, then the app (with the JIT entitlements the colour engine's emulator needs)
for fw in "$app"/Contents/Frameworks/*.framework; do "${sign[@]}" "$fw"; done
"${sign[@]}" --entitlements "$ent" "$app"
codesign --verify --deep --strict --verbose=2 "$app"

hdiutil create -quiet -volname "Pakon Invert" -srcfolder "$stage" -fs HFS+ -format UDZO -ov "$dmg"
rm -rf "$stage"
codesign --force --timestamp --sign "$identity" "$dmg"

xcrun notarytool submit "$dmg" --keychain-profile "$profile" --wait
xcrun stapler staple "$dmg"
spctl --assess --type open --context context:primary-signature -v "$dmg"
echo "ready: $dmg"
