#!/bin/bash
# Sparkle's EdDSA signatures without Sparkle's sign_update (a macOS tool), with OpenSSL 3, so the update
# feeds can be written on Linux. The same output as sign_update, byte for byte (Ed25519 is deterministic):
#
#   SPARKLE_ED_PRIVATE_KEY=... packaging/ed_sign.sh FILE         prints sparkle:edSignature="..." length="..."
#   SPARKLE_ED_PRIVATE_KEY=... packaging/ed_sign.sh --feed FEED  appends the feed's signature to it
#
# The key is Sparkle's exported private key (generate_keys -x): the base64 of the 32-byte Ed25519 seed.
# OPENSSL picks the openssl (default: openssl; macOS's LibreSSL cannot do this, use Homebrew's openssl@3).
set -euo pipefail
FEED=0
[ "${1:-}" = --feed ] && { FEED=1; shift; }
[ $# -eq 1 ] && [ -f "$1" ] || { echo "usage: ed_sign.sh [--feed] FILE" >&2; exit 1; }
[ -n "${SPARKLE_ED_PRIVATE_KEY:-}" ] || { echo "SPARKLE_ED_PRIVATE_KEY is not set" >&2; exit 1; }
FILE="$1"
SSL="${OPENSSL:-openssl}"
TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT
chmod 700 "$TMP"
printf '%s' "$SPARKLE_ED_PRIVATE_KEY" | tr -d ' \n\r' | base64 -d > "$TMP/seed" 2>/dev/null || { echo "the key is not base64" >&2; exit 1; }
[ "$(wc -c < "$TMP/seed" | tr -d ' ')" = 32 ] || { echo "the key is not a 32-byte Ed25519 seed (generate_keys -x)" >&2; exit 1; }
# PKCS#8 DER for an Ed25519 private key: a fixed 16-byte header, then the seed
{ printf '\x30\x2e\x02\x01\x00\x30\x05\x06\x03\x2b\x65\x70\x04\x22\x04\x20'; cat "$TMP/seed"; } > "$TMP/key.der"
sign() { "$SSL" pkeyutl -sign -inkey "$TMP/key.der" -keyform DER -rawin -in "$1" | base64 | tr -d '\n'; }
LEN="$(wc -c < "$FILE" | tr -d ' ')"
SIG="$(sign "$FILE")"
[ ${#SIG} -eq 88 ] || { echo "signing failed" >&2; exit 1; }
if [ $FEED = 1 ]; then
    printf '<!-- sparkle-signatures:\nedSignature: %s\nlength: %s\n-->\n' "$SIG" "$LEN" >> "$FILE"
else
    printf 'sparkle:edSignature="%s" length="%s"\n' "$SIG" "$LEN"
fi
