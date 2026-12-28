#!/bin/bash
# GitHub-hosted release runner only. Never import into a developer's login keychain.
set -euo pipefail
[[ "${GITHUB_ACTIONS:-}" == true && "${RUNNER_ENVIRONMENT:-}" == github-hosted ]]
: "${APPLE_CERTIFICATE_P12_BASE64:?Provide a Developer ID Application certificate and private key}"
: "${APPLE_CERTIFICATE_PASSWORD:?Provide the certificate export password}"
: "${APPLE_API_KEY_P8_BASE64:?Provide the Apple notary API key}"
: "${APPLE_API_KEY_ID:?Provide the Apple key ID}"
: "${APPLE_API_ISSUER_ID:?Provide the Apple issuer ID}"
umask 077
temp="$(mktemp -d "$RUNNER_TEMP/pulse-signing.XXXXXXXX")"
keychain="$temp/release.keychain-db"
cleanup() {
  security delete-keychain "$keychain" >/dev/null 2>&1 || true
  rm -rf "$temp"
}
trap cleanup EXIT
password="$(openssl rand -hex 32)"
printf '%s' "$APPLE_CERTIFICATE_P12_BASE64" | base64 -D > "$temp/cert.p12"
printf '%s' "$APPLE_API_KEY_P8_BASE64" | base64 -D > "$temp/api.p8"
security create-keychain -p "$password" "$keychain"
security set-keychain-settings -lut 3600 "$keychain"
security unlock-keychain -p "$password" "$keychain"
security import "$temp/cert.p12" -P "$APPLE_CERTIFICATE_PASSWORD" -k "$keychain" -T /usr/bin/codesign
security set-key-partition-list -S apple-tool:,apple:,codesign: -s -k "$password" "$keychain" >/dev/null
security list-keychains -d user -s "$keychain"
export NOTARY_PROFILE=pulse-desktop-ci
xcrun notarytool store-credentials "$NOTARY_PROFILE" --key "$temp/api.p8" \
  --key-id "$APPLE_API_KEY_ID" --issuer "$APPLE_API_ISSUER_ID" --keychain "$keychain"
unset APPLE_CERTIFICATE_P12_BASE64 APPLE_CERTIFICATE_PASSWORD APPLE_API_KEY_P8_BASE64
export NOTARY_KEYCHAIN="$keychain"
node scripts/release/mac.mjs --notarize
