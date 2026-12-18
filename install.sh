#!/bin/sh
# Installs or updates MailSave on macOS or Linux from the latest GitHub Release.
#
#   curl -fsSL https://raw.githubusercontent.com/markcastle/mailsave/main/install.sh | sh
#
# By default it installs the desktop app:
#
#   macOS  the universal app, copied into /Applications (or ~/Applications
#          when /Applications cannot be written to), then opened.
#   Linux  the AppImage, saved as ~/Applications/MailSave.AppImage with a
#          menu entry, then started. On Debian or Ubuntu you can install the
#          .deb from the release page instead; it is then updated by
#          installing the next .deb.
#
# To install the `mailsave` command line instead, into ~/.local/bin:
#
#   curl -fsSL https://raw.githubusercontent.com/markcastle/mailsave/main/install.sh | sh -s -- --cli
#
# Every download is checked against the release's SHA256SUMS and nothing is
# installed if it does not match. Nothing needs an administrator password.
# Running it again updates to the newest version. Set GITHUB_TOKEN to a
# token that can read the repository if it is ever private.
#
# Settings (all optional):
#   MAILSAVE_INSTALL=cli        same as --cli
#   MAILSAVE_INSTALL_DIR=<dir>  where the command line goes (default ~/.local/bin)

set -eu

REPO="markcastle/mailsave"
APP="MailSave"
# Only the tests point this somewhere else.
API="${MAILSAVE_API:-https://api.github.com}"

what="${MAILSAVE_INSTALL:-app}"
for arg in "$@"; do
  case "$arg" in
    --cli) what="cli" ;;
    --app) what="app" ;;
    *)
      echo "Unknown option: $arg. Use --cli for the command line, or nothing for the desktop app." >&2
      exit 1
      ;;
  esac
done

os=$(uname -s)
case "$os" in
  Darwin)
    platform="macos-universal"
    ;;
  Linux)
    case "$(uname -m)" in
      x86_64 | amd64) platform="linux-x64" ;;
      *)
        echo "There is no MailSave build for Linux on $(uname -m) yet, only for x86_64." >&2
        exit 1
        ;;
    esac
    ;;
  *)
    echo "This installer is for macOS and Linux. On Windows, run this in PowerShell:" >&2
    echo "  irm https://raw.githubusercontent.com/$REPO/main/install.ps1 | iex" >&2
    exit 1
    ;;
esac

# Release files carry no version in their names, and are matched by how
# they end (the build tools have been known to change the start).
case "$what:$os" in
  cli:*) ending="mailsave-$platform" ;;
  app:Darwin) ending="-$platform.dmg" ;;
  app:Linux) ending="-$platform.AppImage" ;;
  *)
    echo "MAILSAVE_INSTALL must be app or cli, not $what." >&2
    exit 1
    ;;
esac

# fetch <url> <accept> [output file]: a GET, with the token when there is one.
fetch() {
  if [ -n "${GITHUB_TOKEN:-}" ]; then
    curl -fsSL -H "Authorization: Bearer $GITHUB_TOKEN" -H "Accept: $2" ${3:+-o "$3"} "$1"
  else
    curl -fsSL -H "Accept: $2" ${3:+-o "$3"} "$1"
  fi
}

echo "Looking up the latest $APP release..."
json=$(fetch "$API/repos/$REPO/releases/latest" "application/vnd.github+json") || {
  echo "Could not read the latest release of $REPO. Check your internet connection and try again." >&2
  exit 1
}
tag=$(printf '%s' "$json" | sed -n 's/.*"tag_name": *"\([^"]*\)".*/\1/p' | head -1)

# Each file on a release is listed as {"url": ".../releases/assets/N", ...,
# "name": "..."}. Print "<name> <url>" for each, one to a line.
assets() {
  printf '%s' "$json" | tr -d '\n' |
    grep -o '"url": *"[^"]*/releases/assets/[0-9]*"[^{}]*"name": *"[^"]*"' |
    sed 's/^"url": *"\([^"]*\)".*"name": *"\([^"]*\)"$/\2 \1/'
}
# The name and address of the file whose name ends with $1.
line=$(assets | while read -r name url; do
  case "$name" in *"$ending") echo "$name $url" ;; esac
done | head -1)
# shellcheck disable=SC2086 # split "<name> <url>" into two words on purpose
set -- $line
asset="${1:-}"
url="${2:-}"
sums_url=$(assets | sed -n 's/^SHA256SUMS //p' | head -1)
if [ -z "$asset" ] || [ -z "$url" ] || [ -z "$sums_url" ]; then
  echo "Release $tag has no $APP build for this computer (a file ending $ending), or no SHA256SUMS." >&2
  exit 1
fi

tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
echo "Downloading $asset ($tag)..."
fetch "$url" "application/octet-stream" "$tmp/$asset"
fetch "$sums_url" "application/octet-stream" "$tmp/SHA256SUMS"

# Never install a download that does not match the release's checksum.
expected=$(awk -v name="$asset" '$2 == name || $2 == "*" name { print tolower($1); exit }' "$tmp/SHA256SUMS")
if command -v sha256sum >/dev/null 2>&1; then
  actual=$(sha256sum "$tmp/$asset" | awk '{print $1}')
else
  actual=$(shasum -a 256 "$tmp/$asset" | awk '{print $1}')
fi
if [ -z "$expected" ] || [ "$expected" != "$actual" ]; then
  echo "The download did not match the release's checksum, so nothing was installed. Try again." >&2
  exit 1
fi

# Gives an unsigned macOS program the free "ad-hoc" signature Apple silicon
# insists on, and clears the download flag. A program signed with a real
# certificate is left alone.
mac_trust() {
  xattr -dr com.apple.quarantine "$1" 2>/dev/null || true
  if ! codesign -dv "$1" 2>&1 | grep -q 'Authority='; then
    codesign --force --deep --sign - "$1" >/dev/null 2>&1 || true
  fi
}

install_cli() {
  dir="${MAILSAVE_INSTALL_DIR:-$HOME/.local/bin}"
  chmod +x "$tmp/$asset"
  if [ "$os" = "Darwin" ]; then mac_trust "$tmp/$asset"; fi
  mkdir -p "$dir"
  # Moved into place in one step, so a copy that is running is never left
  # half-written.
  mv -f "$tmp/$asset" "$dir/mailsave"
  echo "The mailsave command line $tag is installed in $dir."
  case ":$PATH:" in
    *":$dir:"*) echo "Try it:  mailsave --help" ;;
    *)
      echo "One more step: $dir is not on your PATH yet. Add this line to your shell profile, then open a new terminal:"
      echo "  export PATH=\"$dir:\$PATH\""
      echo "Until then, run it as:  $dir/mailsave --help"
      ;;
  esac
}

install_mac_app() {
  mount=$(hdiutil attach -nobrowse -readonly "$tmp/$asset" | awk -F'\t' '/\/Volumes\//{print $NF}')
  if [ -z "$mount" ]; then
    echo "Could not open the downloaded disk image." >&2
    exit 1
  fi
  src=$(find "$mount" -maxdepth 1 -name '*.app' | head -1)
  if [ -z "$src" ]; then
    echo "The disk image did not contain an app. Contents of $mount:" >&2
    ls -la "$mount" >&2
    hdiutil detach "$mount" -quiet || true
    exit 1
  fi
  # A running copy would hold the files about to be replaced.
  osascript -e "quit app \"$APP\"" >/dev/null 2>&1 || true
  sleep 1
  apps="/Applications"
  if [ ! -w "$apps" ]; then
    apps="$HOME/Applications"
    mkdir -p "$apps"
  fi
  echo "Installing into $apps..."
  rm -rf "${apps:?}/$APP.app"
  cp -R "$src" "$apps/"
  hdiutil detach "$mount" -quiet || true
  if [ ! -d "$apps/$APP.app" ]; then
    echo "Copying into $apps failed. You can drag the app there yourself from the disk image." >&2
    exit 1
  fi
  mac_trust "$apps/$APP.app"
  # By path, not by name: a just-copied app is not always in the launch
  # database yet, and "open -a" would say it cannot find it.
  if open "$apps/$APP.app"; then
    echo "$APP $tag is installed in $apps and running."
  else
    echo "$APP $tag is installed in $apps. Open it from there." >&2
    exit 1
  fi
}

install_linux_app() {
  dir="$HOME/Applications"
  dest="$dir/$APP.AppImage"
  mkdir -p "$dir"
  chmod +x "$tmp/$asset"
  # A running copy is stopped so the new one can take its place.
  pkill -f "$dest" >/dev/null 2>&1 || true
  mv -f "$tmp/$asset" "$dest"
  menu="${XDG_DATA_HOME:-$HOME/.local/share}/applications"
  mkdir -p "$menu"
  cat > "$menu/mailsave.desktop" <<EOF
[Desktop Entry]
Type=Application
Name=$APP
Comment=Back up, restore and migrate IMAP mailboxes
Exec="$dest"
Terminal=false
Categories=Network;Email;Utility;
EOF
  echo "$APP $tag is installed as $dest, with an entry in your applications menu."
  if [ -n "${DISPLAY:-}${WAYLAND_DISPLAY:-}" ]; then
    nohup "$dest" >/dev/null 2>&1 &
    echo "It is starting now."
  fi
  echo "If it does not start, your system may lack FUSE 2, which AppImages need (on Ubuntu 24.04: sudo apt install libfuse2t64). The .deb on the release page needs no FUSE."
}

case "$what:$os" in
  cli:*) install_cli ;;
  app:Darwin) install_mac_app ;;
  app:Linux) install_linux_app ;;
esac
