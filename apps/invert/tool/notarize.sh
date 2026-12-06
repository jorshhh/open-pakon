#!/bin/bash
# Sign the release build with Developer ID (hardened runtime), wrap it in a DMG, notarize and staple it.
#   flutter build macos --release && ./tool/notarize.sh        (tool/release.sh does both)
# Needs a "Developer ID Application" certificate and a notarytool profile
# (xcrun notarytool store-credentials pakon-notary --apple-id ... --team-id ...).
#
# In-place updates (Sparkle, as open-pakon's Mac app): the app gets Sparkle.framework (the repository's
# packaging/macos/sparkle.sh, pinned) and, in Info.plist, the feed and the EdDSA key it checks updates with:
# packaging/macos/sparkle-public-key, the key open-pakon's feeds are signed with. The feed is the releases
# repository's latest appcast.xml (INVERT_SPARKLE_FEED replaces it, INVERT_SPARKLE_PUBLIC_KEY the key: a test).
#
# SIGN_IDENTITY=- signs ad hoc (a check build without the certificate); NOTARY_PROFILE=none skips notarizing.
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd)
root=$(cd "$here/../.." && pwd)
profile="${NOTARY_PROFILE:-pakon-notary}"
identity="${SIGN_IDENTITY:-$(security find-identity -v -p codesigning | awk -F'"' '/Developer ID Application/{print $2; exit}')}"
[ -n "$identity" ] || { echo "no Developer ID Application certificate in the keychain (SIGN_IDENTITY=- for ad hoc)" >&2; exit 1; }
built="$here/build/macos/Build/Products/Release/Pakon Invert.app"
out="$here/dist"
dmg="$out/Pakon-Invert.dmg"
ent="$here/tool/notarize.entitlements"
feed="${INVERT_SPARKLE_FEED:-https://github.com/jorshhh/open-pakon-invert/releases/latest/download/appcast.xml}"
key="$(echo "${INVERT_SPARKLE_PUBLIC_KEY:-$(cat "$root/packaging/macos/sparkle-public-key")}" | tr -d '[:space:]')"
mkdir -p "$out"

# sign a copy: signing the build's own app breaks its signature on the next incremental flutter build
stage=$(mktemp -d)
app="$stage/Pakon Invert.app"
ditto "$built" "$app"
ln -s /Applications "$stage/Applications"

echo "updates: Sparkle, $feed"
sparkle="$("$root/packaging/macos/sparkle.sh")"
fw="$app/Contents/Frameworks/Sparkle.framework"
ditto "$sparkle/Sparkle.framework" "$fw"
# the XPC services are for sandboxed apps; this one is not
rm -rf "$fw/XPCServices" "$fw/Versions/B/XPCServices"
plist="$app/Contents/Info.plist"
for k in SUFeedURL SUPublicEDKey SUEnableAutomaticChecks; do /usr/libexec/PlistBuddy -c "Delete :$k" "$plist" 2>/dev/null || true; done
/usr/libexec/PlistBuddy -c "Add :SUFeedURL string $feed" -c "Add :SUPublicEDKey string $key" \
    -c "Add :SUEnableAutomaticChecks bool true" "$plist"

if [ "$identity" = - ]; then
    # no hardened runtime: its library validation wants every framework from the app's Team ID, and an ad hoc
    # signature has none (the app would not start)
    sign=(codesign --force --timestamp=none --sign -)
else
    sign=(codesign --force --options runtime --timestamp --sign "$identity")
fi
echo "identity: $identity"
# inside out: Sparkle's helpers, each framework, then the app (with the JIT entitlements the colour engine's
# emulator needs)
"${sign[@]}" "$fw/Versions/B/Autoupdate"
"${sign[@]}" "$fw/Versions/B/Updater.app"
for f in "$app"/Contents/Frameworks/*.framework; do "${sign[@]}" "$f"; done
"${sign[@]}" --entitlements "$ent" "$app"
codesign --verify --deep --strict --verbose=2 "$app"

hdiutil create -quiet -volname "Pakon Invert" -srcfolder "$stage" -fs HFS+ -format UDZO -ov "$dmg"
rm -rf "$stage"
if [ "$identity" = - ]; then
    echo "signed ad hoc, not notarized: $dmg"
    exit 0
fi
codesign --force --timestamp --sign "$identity" "$dmg"

if [ "$profile" = none ]; then
    echo "not notarized (NOTARY_PROFILE=none): $dmg"
    exit 0
fi
xcrun notarytool submit "$dmg" --keychain-profile "$profile" --wait
xcrun stapler staple "$dmg"
spctl --assess --type open --context context:primary-signature -v "$dmg"
echo "ready: $dmg"
