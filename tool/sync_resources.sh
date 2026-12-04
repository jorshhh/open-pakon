#!/bin/sh
# Copy the colour engine's resources (oem/, profiles/) from ../pakon-macos into assets/pakon/, which the app
# bundles. Run it once after cloning and again when they change there.
set -e
here=$(cd "$(dirname "$0")/.." && pwd)
lib="$here/../pakon-macos"
rm -rf "$here/assets/pakon"
mkdir -p "$here/assets/pakon"
cp -R "$lib/oem" "$lib/profiles" "$here/assets/pakon/"
# pubspec.yaml lists every folder (Flutter assets are not recursive): say if one is missing there
missing=$(cd "$here/assets" && find pakon -mindepth 1 -type d | sort | while read -r d; do grep -q "assets/$d/$" "$here/pubspec.yaml" || echo "$d"; done)
if [ -n "$missing" ]; then
  echo "add to pubspec.yaml under flutter: assets:"; echo "$missing" | sed 's|^|    - assets/|; s|$|/|'; exit 1
fi
echo "resources copied: $(du -sh "$here/assets/pakon" | cut -f1)"
