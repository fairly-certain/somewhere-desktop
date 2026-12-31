#!/usr/bin/env bash
# Sign a Linux release artifact for the desktop self-updater.
#
# Usage: scripts/sign-linux-artifact.sh <artifact> <ed25519-private-key.pem>
#
# Writes <artifact>.sig: a raw 64-byte Ed25519 signature over the domain-separated message
# that crates/sw-desktop-updater/src/verify.rs (`signed_message`) checks:
#   "fairlycertain.somewhere-desktop.linux-artifact.v1\n<artifact sha256 hex>\n"
# then verifies it with the key's public half before returning.

set -euo pipefail

artifact="${1:?usage: sign-linux-artifact.sh <artifact> <private-key.pem>}"
key="${2:?usage: sign-linux-artifact.sh <artifact> <private-key.pem>}"

work="$(mktemp -d)"
trap 'rm -rf -- "$work"' EXIT

sha="$(sha256sum "$artifact" | cut -d' ' -f1)"
printf 'fairlycertain.somewhere-desktop.linux-artifact.v1\n%s\n' "$sha" >"$work/msg"
openssl pkeyutl -sign -inkey "$key" -rawin -in "$work/msg" -out "$artifact.sig"
openssl pkey -in "$key" -pubout -out "$work/pub.pem"
openssl pkeyutl -verify -pubin -inkey "$work/pub.pem" -rawin -in "$work/msg" -sigfile "$artifact.sig" >/dev/null
if [[ "$(wc -c <"$artifact.sig" | tr -d ' ')" != "64" ]]; then
  echo "unexpected signature length for $artifact.sig" >&2
  exit 1
fi
echo "signed $artifact ($sha)"
