#!/usr/bin/env bash
# Generate throwaway certificates for the legacy TLS spike.
#
# Usage: scripts/gen-certs.sh DIR
#
# Everything is created fresh in DIR (a temp directory). Nothing here is ever
# committed: the keys are useless outside this spike, but AGENTS.md says no
# keys in source control, so they never touch the repository.
set -euo pipefail

dir=${1:?usage: gen-certs.sh DIR}
mkdir -p "$dir"
cd "$dir"

subj() { printf '/CN=%s/O=MailSave spike' "$1"; }

# A CA we tell the probe to trust (stands in for the OS trust store).
openssl req -x509 -newkey rsa:2048 -nodes -keyout ca.key -out ca.pem -days 30 \
  -subj "$(subj 'Spike Trusted CA')" -addext basicConstraints=critical,CA:TRUE \
  -addext keyUsage=critical,keyCertSign,cRLSign 2>/dev/null

# A second CA nobody trusts, for the "unknown issuer" case.
openssl req -x509 -newkey rsa:2048 -nodes -keyout rogue-ca.key -out rogue-ca.pem -days 30 \
  -subj "$(subj 'Spike Untrusted CA')" -addext basicConstraints=critical,CA:TRUE \
  -addext keyUsage=critical,keyCertSign,cRLSign 2>/dev/null

# Minimal `openssl ca` setup so we can set explicit validity dates.
mkdir -p ca-db
: > ca-db/index.txt
echo 1000 > ca-db/serial
cat > ca.cnf <<'EOF'
[ ca ]
default_ca = spike
[ spike ]
dir = .
database = ca-db/index.txt
serial = ca-db/serial
new_certs_dir = ca-db
default_md = sha256
policy = anything
unique_subject = no
copy_extensions = copy
[ anything ]
commonName = supplied
organizationName = optional
EOF

# leaf NAME CN SAN CA_PREFIX [extra openssl ca args...]
leaf() {
  local name=$1 cn=$2 san=$3 ca=$4
  shift 4
  openssl req -newkey "${KEYSPEC:-rsa:2048}" -nodes -keyout "$name.key" -out "$name.csr" \
    -subj "$(subj "$cn")" -addext "subjectAltName=$san" \
    -addext extendedKeyUsage=serverAuth -addext basicConstraints=CA:FALSE 2>/dev/null
  openssl ca -batch -config ca.cnf -cert "$ca.pem" -keyfile "$ca.key" -in "$name.csr" \
    -out "$name.pem" -notext "$@" 2>/dev/null
}

leaf good localhost 'DNS:localhost,IP:127.0.0.1' ca -days 30
leaf wrongname mail.wrong.example 'DNS:mail.wrong.example' ca -days 30
leaf expired localhost 'DNS:localhost,IP:127.0.0.1' ca \
  -startdate 20200101000000Z -enddate 20210101000000Z
leaf unknownissuer localhost 'DNS:localhost,IP:127.0.0.1' rogue-ca -days 30
# What a 2008-era server looks like: RSA 1024 key, SHA-1 signature.
KEYSPEC=rsa:1024 leaf old1024sha1 localhost 'DNS:localhost,IP:127.0.0.1' ca -days 30 -md sha1

# Self-signed, no CA at all.
openssl req -x509 -newkey rsa:2048 -nodes -keyout selfsigned.key -out selfsigned.pem -days 30 \
  -subj "$(subj localhost)" -addext 'subjectAltName=DNS:localhost,IP:127.0.0.1' 2>/dev/null

# Small DH groups for DHE suites (1024 is what old Dovecot/Postfix shipped).
openssl dhparam -out dh1024.pem 1024 2>/dev/null
openssl dhparam -out dh512.pem 512 2>/dev/null || echo "dh512: system openssl refused" >&2

# Pins: lowercase hex SHA-256 of the leaf DER, the value the app would store.
for c in good wrongname expired unknownissuer old1024sha1 selfsigned; do
  openssl x509 -in "$c.pem" -outform DER | sha256sum | cut -d' ' -f1 > "$c.sha256"
done
echo "certificates written to $dir"
