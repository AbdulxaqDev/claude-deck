#!/bin/sh
# Create a certificate for Dev builds only, so macOS keeps their permissions between builds.
# It has nothing to do with the release certificate.
set -e
umask 077
d="$HOME/.claude-deck-dev-signing"
[ -e "$d" ] && { echo "$d already exists."; exit 0; }
mkdir -p "$d"
cd "$d"
openssl rand -hex 24 | tr -d '\n' > keychain-password.txt
pw="$(cat keychain-password.txt)"
cat > cert.cnf <<'CNF'
[req]
distinguished_name=dn
x509_extensions=ext
prompt=no
[dn]
CN=Claude Deck Dev Signing
[ext]
basicConstraints=critical,CA:false
keyUsage=critical,digitalSignature
extendedKeyUsage=critical,codeSigning
CNF
/usr/bin/openssl req -x509 -newkey rsa:3072 -nodes -keyout key.pem -out cert.pem -days 3650 -config cert.cnf 2>/dev/null
/usr/bin/openssl pkcs12 -export -inkey key.pem -in cert.pem -name "Claude Deck Dev Signing" -out dev.p12 -passout file:keychain-password.txt
security create-keychain -p "$pw" "$d/deck.keychain-db"
security set-keychain-settings "$d/deck.keychain-db"
security unlock-keychain -p "$pw" "$d/deck.keychain-db"
security import dev.p12 -k "$d/deck.keychain-db" -P "$pw" -T /usr/bin/codesign >/dev/null
security set-key-partition-list -S apple-tool:,apple: -k "$pw" "$d/deck.keychain-db" >/dev/null
rm -f key.pem dev.p12 cert.cnf
echo "Created the dev certificate in $d."
