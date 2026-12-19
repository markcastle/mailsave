#!/usr/bin/env bash
# Start a throwaway Dovecot for MailSave's IMAP adapter tests.
#
#   tests/servers/dovecot/start.sh [rundir]     default rundir: /tmp/mailsave-test-dovecot
#   PORT=11143 tests/servers/dovecot/start.sh   default port: 11143
#
# Needs the dovecot-imapd package (Ubuntu: apt-get install -y dovecot-imapd) and root,
# because Dovecot's master process drops to the unprivileged "dovenull" user itself.
# Every start wipes the run directory, so the mailboxes are always empty at first; the
# tests seed what they need. Stop it with stop.sh.
#
# Two synthetic users are created, for acceptance test A01 (two accounts on one server):
#   alice / alice-synthetic-pass
#   bob   / bob-synthetic-pass
# These are test fixtures for a loopback-only server, not secrets.
set -euo pipefail
HERE="$(cd "$(dirname "$0")" && pwd)"
RUNDIR="${1:-/tmp/mailsave-test-dovecot}"
PORT="${PORT:-11143}"

if [ -f "$RUNDIR/dovecot.conf" ]; then
  doveadm -c "$RUNDIR/dovecot.conf" stop >/dev/null 2>&1 || true
fi
rm -rf "$RUNDIR"
mkdir -p "$RUNDIR"/{run,state,mail}

# The mail is owned by the unprivileged user the package creates.
MAIL_UID="$(id -u dovenull)"
MAIL_GID="$(id -g dovenull)"
# passwd-file format: user:password:uid:gid::home
{
  printf 'alice:{PLAIN}alice-synthetic-pass:%s:%s::%s/mail/alice\n' "$MAIL_UID" "$MAIL_GID" "$RUNDIR"
  printf 'bob:{PLAIN}bob-synthetic-pass:%s:%s::%s/mail/bob\n' "$MAIL_UID" "$MAIL_GID" "$RUNDIR"
} > "$RUNDIR/users"
chown -R dovenull:dovenull "$RUNDIR/mail"
# The login processes run as dovenull and must be able to reach the sockets under run/.
chmod 755 "$RUNDIR"

sed -e "s#@RUNDIR@#$RUNDIR#g" -e "s#@PORT@#$PORT#g" "$HERE/dovecot.conf.template" > "$RUNDIR/dovecot.conf"
# The daemon must not keep this script's output open: a caller that pipes the
# script (`start.sh | tail`, or a CI step) would otherwise wait for ever.
dovecot -c "$RUNDIR/dovecot.conf" </dev/null >"$RUNDIR/start.log" 2>&1

# Wait until the listener answers, so a test started right after this script does not race it.
for _ in $(seq 1 50); do
  if (exec 3<>"/dev/tcp/127.0.0.1/$PORT") 2>/dev/null; then
    echo "dovecot $(dovecot --version) is listening on 127.0.0.1:$PORT (run directory $RUNDIR)"
    echo "run the tests with: MAILSAVE_TEST_DOVECOT=127.0.0.1:$PORT cargo test -p mailsave-core --test imap_dovecot -- --ignored"
    echo "               and: MAILSAVE_TEST_DOVECOT=127.0.0.1:$PORT cargo test -p mailsave-cli --test cli_dovecot -- --ignored"
    exit 0
  fi
  sleep 0.1
done
echo "dovecot did not start listening on 127.0.0.1:$PORT; see $RUNDIR/dovecot.log" >&2
exit 1
