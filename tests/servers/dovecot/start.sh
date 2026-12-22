#!/usr/bin/env bash
# Start a throwaway Dovecot for MailSave's IMAP adapter tests.
#
#   tests/servers/dovecot/start.sh [rundir]     default rundir: /tmp/mailsave-test-dovecot
#   PORT=11143 tests/servers/dovecot/start.sh   default port: 11143
#
# Needs the dovecot-imapd package (Ubuntu: apt-get install -y dovecot-imapd) and root,
# because Dovecot's master process drops privileges itself.
# Every start wipes the run directory, so the mailboxes are always empty at first; the
# tests seed what they need. Stop it with stop.sh.
#
# Synthetic users, each with the password <name>-synthetic-pass:
#   alice, bob          two accounts on one server (acceptance test A01)
#   carol, dave, erin   the backup tests (A02, A07, A21, A22, A23), one user per test
#                       file so that they can run at the same time
#   frank, grace, heidi, ivan, judy, ken
#                       the restore and migration tests (A03, A04, A05): frank and
#                       ivan are read from, grace, heidi, judy and ken are restored into
#   laura, mike         reruns and flag sync (A06, A11, A22, A28): laura is read
#                       from, mike is restored into
#   nina, oscar, peggy  both ways to migrate, compared (A31): nina is read from,
#                       oscar gets her mail through an archive, peggy directly
# These are test fixtures for a loopback-only server, not secrets.
#
# Every IMAP session is also written out by the server itself under
# $RUNDIR/rawlog/<user>/ (one .in file with what the client sent, one .out
# file with what the server sent). The backup tests read the .in files to
# check, from the server's side, that MailSave only sent reading commands.
set -euo pipefail
HERE="$(cd "$(dirname "$0")" && pwd)"
RUNDIR="${1:-/tmp/mailsave-test-dovecot}"
PORT="${PORT:-11143}"

if [ -f "$RUNDIR/dovecot.conf" ]; then
  doveadm -c "$RUNDIR/dovecot.conf" stop >/dev/null 2>&1 || true
fi
rm -rf "$RUNDIR"
mkdir -p "$RUNDIR"/{run,state,mail,rawlog}

# The mail, and the session logs, are owned by whoever called this script
# through sudo, so that the tests (which run as that user) can read the
# session logs. Started directly as root, they belong to the unprivileged
# user the package creates.
MAIL_UID="${SUDO_UID:-$(id -u dovenull)}"
MAIL_GID="${SUDO_GID:-$(id -g dovenull)}"
# passwd-file format: user:password:uid:gid::home
for user in alice bob carol dave erin frank grace heidi ivan judy ken laura mike nina oscar peggy; do
  printf '%s:{PLAIN}%s-synthetic-pass:%s:%s::%s/mail/%s\n' "$user" "$user" "$MAIL_UID" "$MAIL_GID" "$RUNDIR" "$user"
  # The server only writes a session's log into a directory that exists.
  mkdir -p "$RUNDIR/rawlog/$user"
done > "$RUNDIR/users"
chown -R "$MAIL_UID:$MAIL_GID" "$RUNDIR/mail" "$RUNDIR/rawlog"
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
    echo "  the backup tests: MAILSAVE_TEST_DOVECOT=127.0.0.1:$PORT MAILSAVE_TEST_DOVECOT_DIR=$RUNDIR cargo test -p mailsave-core --test backup_dovecot -- --ignored"
    echo "               and: MAILSAVE_TEST_DOVECOT=127.0.0.1:$PORT MAILSAVE_TEST_DOVECOT_DIR=$RUNDIR cargo test -p mailsave-cli --test cli_backup_dovecot -- --ignored"
    echo " the restore tests: MAILSAVE_TEST_DOVECOT=127.0.0.1:$PORT MAILSAVE_TEST_DOVECOT_DIR=$RUNDIR cargo test -p mailsave-cli --test cli_restore_dovecot -- --ignored"
    exit 0
  fi
  sleep 0.1
done
echo "dovecot did not start listening on 127.0.0.1:$PORT; see $RUNDIR/dovecot.log" >&2
exit 1
