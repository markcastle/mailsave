#!/usr/bin/env bash
# Rerun the whole spike from scratch: fresh Dovecot, every experiment, results in results/.
# Needs: dovecot-imapd installed (apt-get install -y dovecot-imapd), openssl, a Rust toolchain.
set -euo pipefail
HERE="$(cd "$(dirname "$0")" && pwd)"
cd "$HERE"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-/home/user/.targets/spike-imap}"
RUNDIR=/tmp/mailsave-spike-dovecot
dovecot/stop.sh "$RUNDIR" 2>/dev/null || true
sleep 1
rm -rf "$RUNDIR"
dovecot/start.sh "$RUNDIR"
mkdir -p results
cargo build -q --release --bins
B="$CARGO_TARGET_DIR/release"
{ dovecot --version; date -u; } > results/environment.txt
"$B/async_imap_dovecot" > results/async_imap_dovecot.txt 2>&1
"$B/imap_next_dovecot" > results/imap_next_dovecot.txt 2>&1
{
  "$B/large" setup 50
  "$B/large" async-imap fetch 50
  "$B/large" async-imap append 50
  "$B/large" imap-next fetch 50
  "$B/large" imap-next fetch 50 10
  "$B/large" imap-next append 50
} > results/large.txt 2>&1
{
  "$B/io_imap" dovecot 50; echo
  "$B/io_imap" mailbox
  for f in 01 10 11 13; do echo "== fake $f"; timeout 10 "$B/io_imap" fake ../../tests/fixtures/quirks/$f-*.imap 2>/dev/null || echo "(exit $?)"; done
} > results/io_imap.txt 2>&1
./run_quirks.sh --features next-utf8 > results/quirks-next-utf8.txt 2>&1
CRLF_RELAXED=1 ./run_quirks.sh > results/quirks-crlf-relaxed.txt 2>&1
./run_quirks.sh > results/quirks.txt 2>&1
cp "$RUNDIR/dovecot.log" results/dovecot.log
dovecot/stop.sh "$RUNDIR"
echo "done; see results/"
