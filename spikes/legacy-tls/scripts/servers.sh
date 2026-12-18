#!/usr/bin/env bash
# Start (or stop) the local test servers for the legacy TLS spike.
#
# Usage: scripts/servers.sh start CERT_DIR
#        scripts/servers.sh stop  CERT_DIR
#
# Every server listens on 127.0.0.1 only. Implicit-TLS servers use the system
# `openssl s_server` (an independent OpenSSL build from the one we vendor) in
# `-rev` mode: each line sent is echoed back reversed, which proves bytes flow
# both ways after the handshake. The 3DES/RC4 and STARTTLS servers need things
# the distro OpenSSL cannot do (it is built without weak suites, and s_server
# has no IMAP STARTTLS server mode), so they use our own `fake-imapd` binary
# linked against the vendored OpenSSL built with weak-crypto.
set -euo pipefail

cmd=${1:?usage: servers.sh start|stop CERT_DIR}
dir=${2:?usage: servers.sh start|stop CERT_DIR}
pids="$dir/servers.pids"
logs="$dir/logs"

if [[ $cmd == stop ]]; then
  [[ -f $pids ]] && xargs -r kill <"$pids" 2>/dev/null || true
  rm -f "$pids"
  exit 0
fi

mkdir -p "$logs"
: >"$pids"
here=$(cd "$(dirname "$0")/.." && pwd)
fake="${CARGO_TARGET_DIR:-$here/target}/release/fake-imapd"

# s_srv PORT NAME CERT extra-args...
s_srv() {
  local port=$1 name=$2 cert=$3
  shift 3
  openssl s_server -accept "127.0.0.1:$port" -cert "$dir/$cert.pem" -key "$dir/$cert.key" \
    -rev -quiet "$@" >"$logs/$name.log" 2>&1 &
  echo $! >>"$pids"
}

s_srv 19001 modern good
s_srv 19002 tls10 good -tls1 -cipher 'ALL:@SECLEVEL=0'
s_srv 19003 tls11 good -tls1_1 -cipher 'ALL:@SECLEVEL=0'
s_srv 19004 tls12-rsa-cbc-sha1 good -tls1_2 -cipher 'AES128-SHA:@SECLEVEL=0'
s_srv 19005 tls12-dhe1024 good -tls1_2 -cipher 'DHE-RSA-AES128-SHA:@SECLEVEL=0' -dhparam "$dir/dh1024.pem"
# 19006 (DHE-512) is served by fake-imapd below: s_server applies the DH
# group before its -cipher @SECLEVEL=0 and refuses 512 bits ("dh key too small").
s_srv 19007 selfsigned selfsigned
s_srv 19008 expired expired
s_srv 19009 wrongname wrongname
s_srv 19010 unknownissuer unknownissuer
s_srv 19011 tls10-old-cert old1024sha1 -tls1 -cipher 'ALL:@SECLEVEL=0'

# fake PORT NAME args...
fake() {
  local port=$1 name=$2
  shift 2
  "$fake" --port "$port" --dir "$dir" "$@" >"$logs/$name.log" 2>&1 &
  echo $! >>"$pids"
}

fake 19020 tls10-3des --mode implicit --tls tls1 --cipher 'DES-CBC3-SHA:@SECLEVEL=0'
fake 19006 tls10-dhe512 --mode implicit --tls tls1 --cipher 'DHE-RSA-AES128-SHA:@SECLEVEL=0' --dh dh512
fake 19021 tls10-rc4 --mode implicit --tls tls1 --cipher 'RC4-SHA:RC4-MD5:@SECLEVEL=0'
fake 19022 starttls-modern --mode starttls --tls modern
fake 19023 no-starttls --mode nostarttls
fake 19024 starttls-tls10 --mode starttls --tls tls1 --cipher 'AES128-SHA:@SECLEVEL=0'
fake 19025 starttls-inject --mode inject --tls modern
fake 19026 starttls-selfsigned --mode starttls --tls modern --cert selfsigned

# Server without RFC 5746 renegotiation_info. Needs tlslite-ng; run.sh
# makes a throwaway venv and sets TLSLITE_PY.
if [[ -n ${TLSLITE_PY:-} ]]; then
  "$TLSLITE_PY" "$here/scripts/no-ri-server.py" 19030 "$dir/good.pem" "$dir/good.key" >"$logs/no-ri.log" 2>&1 &
  echo $! >>"$pids"
  # Impostor: presents good.pem (the pinned certificate) but holds a
  # different private key, so it cannot produce valid handshake signatures.
  # OpenSSL refuses to load a mismatched pair; tlslite-ng does not check.
  "$TLSLITE_PY" "$here/scripts/no-ri-server.py" 19031 "$dir/good.pem" "$dir/selfsigned.key" >"$logs/impostor.log" 2>&1 &
  echo $! >>"$pids"
fi

sleep 1
echo "servers started; pids in $pids, logs in $logs"
