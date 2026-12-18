#!/usr/bin/env bash
# Start a throwaway Dovecot on 127.0.0.1:${PORT:-10143} with one synthetic user.
# Usage: dovecot/start.sh [rundir]   (default: /tmp/mailsave-spike-dovecot)
# Stop:  dovecot/stop.sh [rundir]
set -euo pipefail
HERE="$(cd "$(dirname "$0")" && pwd)"
RUNDIR="${1:-/tmp/mailsave-spike-dovecot}"
PORT="${PORT:-10143}"
TLSPORT="${TLSPORT:-10993}"
mkdir -p "$RUNDIR"/{run,state,mail}
# Uid/gid of the mail owner: the unprivileged 'dovenull' user the package creates.
UID_N="$(id -u dovenull)"; GID_N="$(id -g dovenull)"
# passwd-file: user:password:uid:gid::home  (synthetic test credentials only)
printf 'spike:{PLAIN}spike-pass:%s:%s::%s/mail/spike\n' "$UID_N" "$GID_N" "$RUNDIR" > "$RUNDIR/users"
# Throwaway test CA plus a localhost leaf certificate (never committed). rustls rejects a
# self-signed certificate used directly as the server certificate, hence the separate CA.
if [ ! -f "$RUNDIR/cert.pem" ]; then
  openssl req -x509 -newkey rsa:2048 -nodes -days 30 -subj "/CN=MailSave spike test CA" \
    -keyout "$RUNDIR/ca.key" -out "$RUNDIR/ca.pem" 2>/dev/null
  openssl req -newkey rsa:2048 -nodes -subj "/CN=localhost" \
    -keyout "$RUNDIR/key.pem" -out "$RUNDIR/leaf.csr" 2>/dev/null
  printf 'subjectAltName=DNS:localhost,IP:127.0.0.1\nbasicConstraints=CA:FALSE\nextendedKeyUsage=serverAuth\n' > "$RUNDIR/leaf.ext"
  openssl x509 -req -in "$RUNDIR/leaf.csr" -CA "$RUNDIR/ca.pem" -CAkey "$RUNDIR/ca.key" \
    -CAcreateserial -days 30 -extfile "$RUNDIR/leaf.ext" -out "$RUNDIR/cert.pem" 2>/dev/null
fi
chown -R dovenull:dovenull "$RUNDIR/mail"
sed -e "s#@RUNDIR@#$RUNDIR#g" -e "s#@PORT@#$PORT#g" -e "s#@TLSPORT@#$TLSPORT#g" "$HERE/dovecot.conf.template" > "$RUNDIR/dovecot.conf"
dovecot -c "$RUNDIR/dovecot.conf"
sleep 1
echo "dovecot $(dovecot --version) listening on 127.0.0.1:$PORT (plain+STARTTLS) and :$TLSPORT (TLS), rundir $RUNDIR, user spike / spike-pass"
