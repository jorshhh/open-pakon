#!/bin/bash
# The release build: reports set from release.env (see release.env.example), then signed, notarized DMG.
#   ./tool/release.sh            build + notarize (tool/notarize.sh)
#   NOTARIZE=0 ./tool/release.sh build only
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd)
cd "$here"
define=()
if [ -f release.env ]; then
    set -a; . ./release.env; set +a
    if [ -n "${PAKON_RYBBIT_URL:-}" ] && [ -n "${PAKON_RYBBIT_SITE_ID:-}" ] && [ -n "${PAKON_RYBBIT_DOMAIN:-}" ]; then
        echo "reports: on (opt-in) to $PAKON_RYBBIT_URL, site $PAKON_RYBBIT_DOMAIN"
        define=(--dart-define="PAKON_RYBBIT_URL=$PAKON_RYBBIT_URL" --dart-define="PAKON_RYBBIT_SITE_ID=$PAKON_RYBBIT_SITE_ID" --dart-define="PAKON_RYBBIT_DOMAIN=$PAKON_RYBBIT_DOMAIN")
    fi
fi
[ ${#define[@]} -gt 0 ] || echo "reports: off (no release.env with PAKON_RYBBIT_URL / _SITE_ID / _DOMAIN)"
# the version: INVERT_VERSION (the release workflow, from the tag), else pubspec.yaml's. Sparkle compares the
# feed's version with CFBundleVersion, so that is the version too, not pubspec's build number
version="${INVERT_VERSION:-$(sed -n 's/^version: *//p' pubspec.yaml)}"
version="${version%%+*}"
echo "version: $version"
# a stale bundle keeps its old signature parts: start the app from scratch
rm -rf "build/macos/Build/Products/Release/Pakon Invert.app"
flutter build macos --release --build-name "$version" --build-number "$version" ${define[@]+"${define[@]}"}
[ "${NOTARIZE:-1}" = 0 ] || ./tool/notarize.sh
