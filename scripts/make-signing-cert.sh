#!/usr/bin/env bash
# Create a local, self-signed code-signing identity for development builds.
#
# macOS ties Screen Recording / Accessibility / Microphone permissions to an
# app's signature. Ad-hoc signatures change on every build, so permissions
# stop applying after each rebuild. Signing with this stable identity keeps
# them. It is only trusted on this Mac and is not for distribution.
#
# Remove it any time with:
#   security delete-identity -c "Open Skydive Local Signing"
set -euo pipefail
NAME="Open Skydive Local Signing"
KEYCHAIN="$HOME/Library/Keychains/login.keychain-db"

if security find-certificate -c "$NAME" "$KEYCHAIN" >/dev/null 2>&1; then
  echo "$NAME already exists"
  exit 0
fi

TMP="$(mktemp -d)"
trap 'rm -rf -- "$TMP"' EXIT
cat > "$TMP/req.cnf" <<CNF
[req]
distinguished_name = dn
x509_extensions = ext
prompt = no
[dn]
CN = $NAME
[ext]
keyUsage = critical, digitalSignature
extendedKeyUsage = critical, codeSigning
basicConstraints = critical, CA:false
CNF
/usr/bin/openssl req -x509 -newkey rsa:2048 -nodes -days 3650 \
  -keyout "$TMP/key.pem" -out "$TMP/cert.pem" -config "$TMP/req.cnf" 2>/dev/null
/usr/bin/openssl pkcs12 -export -inkey "$TMP/key.pem" -in "$TMP/cert.pem" \
  -name "$NAME" -out "$TMP/id.p12" -passout pass:open-skydive 2>/dev/null
security import "$TMP/id.p12" -k "$KEYCHAIN" -P open-skydive -T /usr/bin/codesign >/dev/null
echo "Created $NAME"
