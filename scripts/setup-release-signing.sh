#!/usr/bin/env bash
set -euo pipefail

# One-time setup for release signing. Creates (or reuses) under
# ~/.captr-signing/:
#   * a self-signed Code Signing certificate (stable identity across releases,
#     so macOS Screen Recording / Accessibility grants survive updates), and
#   * the Ed25519 private key that authenticates in-app update packages
#     (the matching public key is committed in crates/platform/update_public_key.hex).
#
# Then uploads them as GitHub Actions secrets with the `gh` CLI:
#   CAPTR_SIGN_CERT_P12_BASE64, CAPTR_SIGN_CERT_PASSWORD, CAPTR_UPDATE_PRIVATE_KEY
#
# KEEP ~/.captr-signing BACKED UP. Losing the certificate resets users' macOS
# permissions once; losing the update key means existing installs can no longer
# auto-update (they must reinstall manually).
#
# Usage: scripts/setup-release-signing.sh [--no-upload]

ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
DIR="${CAPTR_SIGNING_DIR:-$HOME/.captr-signing}"
CERT_CN="Captr Self-Signed Code Signing"
REPO="${CAPTR_REPO:-hengistchan/captr}"
UPLOAD=1
[ "${1:-}" = "--no-upload" ] && UPLOAD=0

# macOS `security import` cannot read PKCS#12 files from OpenSSL 3 defaults, so
# use the system LibreSSL (always present on macOS).
OPENSSL=/usr/bin/openssl

umask 077
mkdir -p "$DIR"

if [ ! -f "$DIR/signing.p12" ]; then
    echo "==> Generating self-signed code signing certificate (valid 30 years)..."
    PASSWORD="$($OPENSSL rand -hex 16)"
    cat > "$DIR/openssl.cnf" <<EOF
[req]
distinguished_name = dn
x509_extensions = ext
prompt = no
[dn]
CN = ${CERT_CN}
[ext]
basicConstraints = critical,CA:false
keyUsage = critical,digitalSignature
extendedKeyUsage = critical,codeSigning
EOF
    $OPENSSL req -x509 -newkey rsa:2048 -nodes -days 10950 \
        -keyout "$DIR/signing.key" -out "$DIR/signing.crt" -config "$DIR/openssl.cnf"
    $OPENSSL pkcs12 -export -inkey "$DIR/signing.key" -in "$DIR/signing.crt" \
        -name "$CERT_CN" -out "$DIR/signing.p12" -passout "pass:${PASSWORD}"
    printf '%s' "$PASSWORD" > "$DIR/signing.p12.password"
    rm -f "$DIR/signing.key" "$DIR/openssl.cnf"
else
    echo "==> Reusing existing certificate in $DIR"
fi

if [ ! -f "$DIR/update_private_key.hex" ]; then
    echo "==> Generating Ed25519 update signing key..."
    PUB="$(cargo run -q --manifest-path "$ROOT_DIR/Cargo.toml" -p captr-platform \
        --example update_sign -- keygen "$DIR/update_private_key.hex")"
    echo "$PUB" > "$ROOT_DIR/crates/platform/update_public_key.hex"
    echo "    New public key written to crates/platform/update_public_key.hex — commit it."
fi

if [ "$UPLOAD" = "1" ]; then
    echo "==> Uploading GitHub Actions secrets to ${REPO}..."
    base64 < "$DIR/signing.p12" | tr -d '\n' | gh secret set CAPTR_SIGN_CERT_P12_BASE64 --repo "$REPO"
    gh secret set CAPTR_SIGN_CERT_PASSWORD --repo "$REPO" < "$DIR/signing.p12.password"
    gh secret set CAPTR_UPDATE_PRIVATE_KEY --repo "$REPO" < "$DIR/update_private_key.hex"
    echo "==> Done."
else
    echo "==> Skipped upload (--no-upload). Files are in $DIR"
fi
