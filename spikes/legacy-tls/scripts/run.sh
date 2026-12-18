#!/usr/bin/env bash
# One command to rerun the whole spike: certificates, servers, probe, cleanup.
#
# Usage: scripts/run.sh            (prints the evidence tables)
# Needs: cargo, openssl CLI, python3 (with venv, for the tlslite-ng fixture).
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd)
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-/home/user/.targets/spike-tls}
work=$(mktemp -d)
trap '"$here/scripts/servers.sh" stop "$work/certs" || true; rm -rf "$work"' EXIT

echo "## Environment"
echo
echo "- date: $(date -u +%Y-%m-%dT%H:%MZ)"
echo "- $(rustc --version)"
echo "- system $(openssl version)"
echo

"$here/scripts/gen-certs.sh" "$work/certs" >/dev/null
# tlslite-ng fixture (no RFC 5746 server, impostor key). Optional: without
# it the R* and P11/P12 cases fail with "connection refused".
"${PYTHON:-python3}" -m venv "$work/venv" >/dev/null
vpy="$work/venv/bin/python3"
[[ -x $vpy ]] || vpy="$work/venv/Scripts/python.exe" # Windows layout
"$vpy" -m pip install -q tlslite-ng==0.8.2 >/dev/null 2>&1 && export TLSLITE_PY="$vpy"

(cd "$here" && cargo build --release --quiet)
# PROBE can point at another build of the probe (for example the x86_64 half
# of a macOS universal build run under Rosetta).
probe=${PROBE:-$CARGO_TARGET_DIR/release/probe}
"$here/scripts/servers.sh" start "$work/certs" >/dev/null
sleep 2

echo "## Probe matrix (legacy provider loaded)"
echo
# The probe trusts only the spike CA. On Linux rustls-native-certs (inside
# rustls-platform-verifier) reads SSL_CERT_FILE.
status=0
# TRUST_MODE=extra-root passes the CA to the OS verifier as an extra anchor
# instead (what the Windows and macOS CI jobs use).
if [[ ${TRUST_MODE:-env} == extra-root ]]; then
  export SPIKE_EXTRA_ROOT="$work/certs/ca.pem"
else
  export SSL_CERT_FILE="$work/certs/ca.pem"
fi
"$probe" "$work/certs" || status=$?
echo
echo "## Same legacy cases without loading the legacy provider (expect RC4 to fail)"
echo
"$probe" "$work/certs" \
  --no-legacy-provider --filter "L" || true
echo
echo "## SSLv3"
echo
echo '```text'
openssl s_server -ssl3 -accept 127.0.0.1:19099 2>&1 | head -1 || true
grep -E 'define OPENSSL_NO_SSL3(_METHOD)?$' \
  "$CARGO_TARGET_DIR"/release/build/openssl-sys-*/out/openssl-build/install/include/openssl/configuration.h || true
echo '```'
echo
echo "## Server-side log lines (start-up and per-connection errors)"
echo
echo '```text'
grep -H -iE 'error|refused|too small' "$work/certs/logs/"*.log | cut -c1-200 || true
echo '```'
exit $status
