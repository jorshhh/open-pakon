#!/bin/sh
# Copy the colour engine's resources (oem/, profiles/ at the repository's root) into assets/pakon/, which the app
# bundles. Run it once after cloning and again when they change.
set -e
here=$(cd "$(dirname "$0")/.." && pwd)
lib="$here/../.."
rm -rf "$here/assets/pakon"
mkdir -p "$here/assets/pakon"
cp -R "$lib/oem" "$lib/profiles" "$here/assets/pakon/"
# oem/fdia is the Frontier engine's (pakon-fdia), which this app does not use
rm -rf "$here/assets/pakon/oem/fdia"
# the OEM DLLs are for the tests: the app runs none of them
find "$here/assets/pakon/oem" -name '*.dll' -delete
# pubspec.yaml lists every folder (Flutter assets are not recursive): say if one is missing there
missing=$(cd "$here/assets" && find pakon -mindepth 1 -type d | sort | while read -r d; do grep -q "assets/$d/$" "$here/pubspec.yaml" || echo "$d"; done)
if [ -n "$missing" ]; then
  echo "add to pubspec.yaml under flutter: assets:"; echo "$missing" | sed 's|^|    - assets/|; s|$|/|'; exit 1
fi
echo "resources copied: $(du -sh "$here/assets/pakon" | cut -f1)"
