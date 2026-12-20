#!/usr/bin/env bash
# Stop the Dovecot started by start.sh.   tests/servers/dovecot/stop.sh [rundir]
set -euo pipefail
RUNDIR="${1:-/tmp/mailsave-test-dovecot}"
if [ -f "$RUNDIR/dovecot.conf" ]; then
  doveadm -c "$RUNDIR/dovecot.conf" stop || true
fi
