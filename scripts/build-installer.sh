#!/usr/bin/env bash
# Builds the desktop app's installers for the computer this runs on and puts
# them in installers/ under names that carry no version, so "the latest
# Windows installer" is always the same address on a release (spec PF-4).
#
#   scripts/build-installer.sh                                  on Windows or Linux
#   scripts/build-installer.sh --target universal-apple-darwin  on macOS: Apple silicon and Intel in one
#
# What it makes:
#
#   Windows  MailSave-windows-x64-setup.exe       NSIS, installs per user, no administrator
#   macOS    MailSave-macos-universal.dmg
#            MailSave-macos-universal.app.tar.gz  what the in-app updater downloads
#   Linux    MailSave-linux-x64.AppImage          also what the in-app updater downloads
#            MailSave-linux-x64.deb
#
# The in-app updater only installs an update signed with MailSave's updater
# key. When TAURI_SIGNING_PRIVATE_KEY (and _PASSWORD) are set, `tauri build`
# signs each update file and this script copies its .sig beside it; the
# publish job turns those into latest.json (cargo xtask latest-json).
#
# Used by both the CI workflow (to prove the installers build, with no key,
# so updater signing is switched off) and the Release workflow (with the
# key), so the two cannot build differently. Set MAILSAVE_VERSION to have the
# script refuse an installer that says it is any other version, and refuse
# to build without the signing key: a release must be updatable.

set -euo pipefail

target_dir="${CARGO_TARGET_DIR:-target}"
version="${MAILSAVE_VERSION:-}"

case "$(uname -s)" in
  MINGW* | MSYS* | CYGWIN*) os=windows; bundles=nsis ;;
  Darwin) os=macos; bundles=app,dmg ;;
  Linux) os=linux; bundles=appimage,deb ;;
  *)
    echo "No installer is made for $(uname -s); MailSave runs there from source." >&2
    exit 1
    ;;
esac

config=()
if [ -n "${TAURI_SIGNING_PRIVATE_KEY:-}" ]; then
  signed=true
elif [ -n "$version" ]; then
  echo "TAURI_SIGNING_PRIVATE_KEY is not set, so the update files cannot be signed and installed copies could not update to $version. See docs/developing.md, \"The updater key\"." >&2
  exit 1
else
  # A build to try, not to release: there is no key here, and Tauri refuses
  # to make update files it cannot sign, so it is asked not to make them.
  signed=false
  config=(--config '{"bundle":{"createUpdaterArtifacts":false}}')
  echo "No signing key, so this build has no update files. That is expected outside a release."
fi

# Installers left from an earlier build must not be mistaken for this one.
find "$target_dir" -type d -name bundle -path '*/release/bundle' -prune -exec rm -rf {} + 2>/dev/null || true

# The odd expansion keeps an empty list from tripping `set -u` in the old
# bash that macOS ships.
npx tauri build --bundles "$bundles" ${config[@]+"${config[@]}"} "$@"

mkdir -p installers

# copy <pattern under target> <name in installers/> [sig]: the newest file
# the build made matching the pattern, and with "sig" its signature too.
copy() {
  local built
  built=$(find "$target_dir" -path "$1" -type f | head -1)
  if [ -z "$built" ]; then
    echo "The build finished but nothing matching $1 was found under $target_dir/." >&2
    exit 1
  fi
  # Tauri puts the version in the installer's name, which is the surest
  # sign of what is inside. The macOS update archive carries no version.
  if [ -n "$version" ] && [[ "$2" != *.app.tar.gz ]] && [[ "$(basename "$built")" != *"_${version}_"* ]]; then
    echo "Expected an installer for $version but built $(basename "$built")." >&2
    exit 1
  fi
  cp "$built" "installers/$2"
  echo "Built $(basename "$built") -> installers/$2"
  if [ "${3:-}" = sig ] && [ "$signed" = true ]; then
    if [ ! -s "$built.sig" ]; then
      echo "$(basename "$built") has no signature beside it, so installed copies would refuse it. Check the updater settings in src-tauri/tauri.conf.json." >&2
      exit 1
    fi
    cp "$built.sig" "installers/$2.sig"
    echo "Signed  $(basename "$built").sig -> installers/$2.sig"
  fi
}

case "$os" in
  windows)
    copy '*/release/bundle/nsis/*-setup.exe' MailSave-windows-x64-setup.exe sig
    ;;
  macos)
    copy '*/release/bundle/dmg/*.dmg' MailSave-macos-universal.dmg
    # The update archive only exists when the build could sign it.
    if [ "$signed" = true ]; then
      copy '*/release/bundle/macos/*.app.tar.gz' MailSave-macos-universal.app.tar.gz sig
    fi
    ;;
  linux)
    copy '*/release/bundle/appimage/*.AppImage' MailSave-linux-x64.AppImage sig
    copy '*/release/bundle/deb/*.deb' MailSave-linux-x64.deb
    ;;
esac
ls -la installers
