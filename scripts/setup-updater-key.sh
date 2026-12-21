#!/usr/bin/env bash
# Makes MailSave's release signing key and wires it up, once, in one go.
# Run it on the owner's own computer, from a clean checkout of main:
#
#   scripts/setup-updater-key.sh
#
# It is docs/developing.md, "The updater key", steps 1 to 6 as one command:
#
#   1. makes the key pair with Tauri's own tool, outside the repository
#      (~/.tauri/mailsave.key)
#   2. puts the public half in src-tauri/tauri.conf.json (desktop app) and
#      crates/mailsave-update/src/signature.rs (`mailsave update`)
#   3. checks the two agree, exactly as the Release workflow will
#   4. gives the private half to the Release workflow as a repository
#      secret, through `gh`, from the file (never pasted, never printed)
#   5. commits the public half, and offers to push
#
# It never replaces an existing key: if a key file or a real public key is
# already there, it stops and changes nothing. A lost key cannot be made
# again (installed copies would refuse every later update), so back up the
# file it names at the end before doing anything else.
#
# The key has no password. A password typed here would have to be passed to
# Tauri's tool as an argument (secrets never go in arguments) or be kept in
# a file beside the key, which protects nothing. What protects the key is
# where it lives: this user's home folder, a password manager, and GitHub's
# secret store. TAURI_SIGNING_PRIVATE_KEY_PASSWORD is therefore left unset,
# and the Release workflow passes the empty password that results.
#
# Needs: Node (for `npx tauri`, after `npm ci`), the GitHub CLI signed in
# with access to the repository's secrets, and git. Works in Git Bash.
#
# For the tests of this script only: MAILSAVE_KEY_DIR chooses another folder
# for the key files and MAILSAVE_REPOSITORY another repository.

set -euo pipefail

key_dir="${MAILSAVE_KEY_DIR:-$HOME/.tauri}"
repository="${MAILSAVE_REPOSITORY:-markcastle/mailsave}"
key="$key_dir/mailsave.key"
config=src-tauri/tauri.conf.json
signature=crates/mailsave-update/src/signature.rs
changelog=CHANGELOG.md

stop() {
  echo "$1" >&2
  exit 1
}

cd "$(git rev-parse --show-toplevel)"

# Everything that could make this fail is checked before the key exists, so
# a failure never leaves a key behind that nothing knows about.
for tool in npx gh git base64; do
  command -v "$tool" >/dev/null || stop "This needs \`$tool\`, which was not found."
done
[ -e "$key" ] && stop "$key already exists. This script never replaces a key. If that key is MailSave's, follow docs/developing.md, \"The updater key\", from step 3 by hand."
grep -q '"pubkey": "PLACEHOLDER-NOT-A-KEY' "$config" \
  || stop "$config already holds a public key. MailSave has its key; nothing to do."
grep -q '^pub const RELEASE_PUBLIC_KEY: &str = PLACEHOLDER;$' "$signature" \
  || stop "$signature already holds a public key. MailSave has its key; nothing to do."
[ -z "$(git status --porcelain)" ] || stop "There are uncommitted changes. Commit or stash them first, so the key's commit holds only the key."
npx --no-install tauri --version >/dev/null 2>&1 || stop "Tauri's command line is not installed here. Run \`npm ci\` first."
gh secret list --repo "$repository" >/dev/null \
  || stop "The GitHub CLI cannot reach the secrets of $repository. Run \`gh auth login\` as someone who may change them."

# 1. The key pair, readable by this user only.
mkdir -p "$key_dir"
chmod 700 "$key_dir"
(
  umask 077
  npx --no-install tauri signer generate --ci -w "$key" >/dev/null
)
chmod 600 "$key"

# 2. The public half, in the two forms the two programs want: the desktop
# updater takes the whole file (one line of base64), `mailsave update` the
# plain minisign line inside it, which starts RW.
app_key=$(tr -d '\r\n' < "$key.pub")
cli_key=$(printf '%s' "$app_key" | base64 -d | sed -n 2p | tr -d '\r')
case "$cli_key" in
  RW*) ;;
  *) stop "The public key Tauri wrote does not look like a minisign key. Nothing in the repository was changed; the key files are in $key_dir." ;;
esac

sed -i.bak "s|\"pubkey\": \"PLACEHOLDER-NOT-A-KEY[^\"]*\"|\"pubkey\": \"$app_key\"|" "$config"
sed -i.bak "s|^pub const RELEASE_PUBLIC_KEY: &str = PLACEHOLDER;\$|pub const RELEASE_PUBLIC_KEY: \&str = \"$cli_key\";|" "$signature"
# The release notes must not say the key is missing once it is not.
sed -i.bak "s| Until MailSave's release signing key exists, \`mailsave update\` refuses to install and says why\.||" "$changelog"
rm -f "$config.bak" "$signature.bak" "$changelog.bak"

# 3. The same check the Release workflow makes before it cuts anything.
seen_cli=$(sed -n 's/^pub const RELEASE_PUBLIC_KEY: &str = "\(RW[A-Za-z0-9+/=]*\)";$/\1/p' "$signature")
seen_app=$(sed -n 's/.*"pubkey": "\([^"]*\)".*/\1/p' "$config" | base64 -d | sed -n 2p | tr -d '\r')
if [ -z "$seen_cli" ] || [ "$seen_cli" != "$seen_app" ]; then
  git checkout -- "$config" "$signature" "$changelog"
  stop "The public key did not land in both files, so they were put back as they were. The key files are in $key_dir; no secret was set."
fi

# 4. The private half, to the Release workflow only. From the file, because
# pasting into the web form drops a line break and breaks signing.
gh secret set TAURI_SIGNING_PRIVATE_KEY --repo "$repository" < "$key"

# 5. The commit.
git add "$config" "$signature" "$changelog"
git commit -q -m "Set MailSave's release signing key (public half)"

cat <<EOF

MailSave's release key is set: $seen_cli

Back this file up now, somewhere that is not this computer and not the
repository, such as a password manager. Without it no installed copy can
ever be updated again:

  $key

The public half is committed. Next: push it, wait for CI to pass on main,
then open Actions, Release, Run workflow.
EOF

branch=$(git rev-parse --abbrev-ref HEAD)
if [ -t 0 ]; then
  printf '\nPush this commit to origin/%s now? [y/N] ' "$branch"
  read -r answer
  case "$answer" in
    y | Y | yes) git push origin "HEAD:$branch" ;;
    *) echo "Not pushed. When you are ready: git push origin $branch" ;;
  esac
fi
