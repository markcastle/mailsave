#!/usr/bin/env bash
set -euo pipefail
RUNDIR="${1:-/tmp/mailsave-spike-dovecot}"
doveadm -c "$RUNDIR/dovecot.conf" stop || true
