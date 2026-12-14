#!/usr/bin/env bash
set -euo pipefail

# Imports the self-signed code signing certificate into a throwaway keychain
# for CI and prints `CAPTR_SIGN_IDENTITY=<common name>` to $GITHUB_ENV.
# Requires CAPTR_SIGN_CERT_P12_BASE64 and CAPTR_SIGN_CERT_PASSWORD.
# No-ops (ad-hoc signing fallback) when the secrets are absent.

CERT_CN="Captr Self-Signed Code Signing"

if [ -z "${CAPTR_SIGN_CERT_P12_BASE64:-}" ] || [ -z "${CAPTR_SIGN_CERT_PASSWORD:-}" ]; then
    echo "::warning::Signing certificate secrets are missing; falling back to ad-hoc signing (macOS permissions will reset on update)."
    exit 0
fi

TMP="${RUNNER_TEMP:-$(mktemp -d)}"
KEYCHAIN="$TMP/captr-signing.keychain-db"
KEYCHAIN_PASSWORD="$(/usr/bin/openssl rand -hex 16)"

printf '%s' "$CAPTR_SIGN_CERT_P12_BASE64" | base64 --decode > "$TMP/signing.p12"
security create-keychain -p "$KEYCHAIN_PASSWORD" "$KEYCHAIN"
security set-keychain-settings -lut 3600 "$KEYCHAIN"
security unlock-keychain -p "$KEYCHAIN_PASSWORD" "$KEYCHAIN"
security import "$TMP/signing.p12" -k "$KEYCHAIN" -P "$CAPTR_SIGN_CERT_PASSWORD" \
    -T /usr/bin/codesign -T /usr/bin/security
security set-key-partition-list -S apple-tool:,apple:,codesign: -s -k "$KEYCHAIN_PASSWORD" "$KEYCHAIN" >/dev/null
# Prepend to the search list so `codesign` can find the identity.
security list-keychains -d user -s "$KEYCHAIN" $(security list-keychains -d user | tr -d '"')
rm -f "$TMP/signing.p12"

echo "Imported signing identity: $CERT_CN"
if [ -n "${GITHUB_ENV:-}" ]; then
    echo "CAPTR_SIGN_IDENTITY=$CERT_CN" >> "$GITHUB_ENV"
fi
