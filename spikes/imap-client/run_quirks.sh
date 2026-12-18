#!/usr/bin/env bash
# Replay every transcript in tests/fixtures/quirks against both libraries.
# Usage: ./run_quirks.sh [extra cargo args, e.g. --features next-utf8]
set -uo pipefail
HERE="$(cd "$(dirname "$0")" && pwd)"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-/home/user/.targets/spike-imap}"
cargo build -q --release --bin quirk "$@" || exit 1
for f in "$HERE"/../../tests/fixtures/quirks/*.imap; do
  for lib in async-imap imap-next; do
    timeout 20 "$CARGO_TARGET_DIR/release/quirk" "$lib" "$f" 2>/dev/null || echo "  (exit status $?)"
  done
  echo
done
