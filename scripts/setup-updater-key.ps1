# Makes MailSave's release signing key and wires it up, once, in one go.
# The Windows twin of scripts/setup-updater-key.sh: same steps, same checks,
# same result. Run it on the owner's own computer, from a clean checkout of
# main, in PowerShell (the one that comes with Windows is enough):
#
#   powershell -ExecutionPolicy Bypass -File scripts\setup-updater-key.ps1
#
# It is docs/developing.md, "The updater key", steps 1 to 6 as one command:
#
#   1. makes the key pair with Tauri's own tool, outside the repository
#      (%USERPROFILE%\.tauri\mailsave.key)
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
# The key has no password, for the reason the shell script gives: it would
# have to travel as a command-line argument or sit in a file beside the key.
# TAURI_SIGNING_PRIVATE_KEY_PASSWORD is therefore left unset.
#
# Needs: Node (for `npx tauri`, after `npm ci`), the GitHub CLI signed in
# with access to the repository's secrets, and git.
#
# For the tests of this script only: MAILSAVE_KEY_DIR chooses another folder
# for the key files and MAILSAVE_REPOSITORY another repository.

$ErrorActionPreference = 'Stop'

function Stop-Setup([string]$Message) {
    [Console]::Error.WriteLine($Message)
    exit 1
}

# Files are read and written as UTF-8 without a byte order mark and with
# their line endings untouched, so the commit changes three lines and
# nothing else. PowerShell's own Get-Content and Set-Content promise neither.
$utf8 = New-Object System.Text.UTF8Encoding($false)
function Read-Text([string]$Path) { [System.IO.File]::ReadAllText($Path, $utf8) }
function Write-Text([string]$Path, [string]$Text) { [System.IO.File]::WriteAllText($Path, $Text, $utf8) }

# The minisign line (it starts RW) inside Tauri's base64 public key file.
function Get-MinisignLine([string]$Base64) {
    try {
        $decoded = [System.Text.Encoding]::UTF8.GetString([System.Convert]::FromBase64String($Base64))
    } catch {
        return ''
    }
    $lines = $decoded -split "`r?`n"
    if ($lines.Count -lt 2) { return '' }
    return $lines[1].Trim()
}

# Windows only, because step 4 relies on how Windows hands a file to a
# program. Everywhere else the shell script does the same job.
if ($env:OS -ne 'Windows_NT') {
    Stop-Setup 'This is the Windows script. Here, run scripts/setup-updater-key.sh instead.'
}

foreach ($tool in 'npx', 'gh', 'git') {
    if (-not (Get-Command $tool -ErrorAction SilentlyContinue)) {
        Stop-Setup "This needs ``$tool``, which was not found."
    }
}

$root = (& git rev-parse --show-toplevel)
if ($LASTEXITCODE -ne 0) { Stop-Setup 'Run this from inside a checkout of MailSave.' }
Set-Location $root

$keyDir = if ($env:MAILSAVE_KEY_DIR) { $env:MAILSAVE_KEY_DIR } else { Join-Path $HOME '.tauri' }
$repository = if ($env:MAILSAVE_REPOSITORY) { $env:MAILSAVE_REPOSITORY } else { 'markcastle/mailsave' }
$key = Join-Path $keyDir 'mailsave.key'
$config = Join-Path $root 'src-tauri/tauri.conf.json'
$signature = Join-Path $root 'crates/mailsave-update/src/signature.rs'
$changelog = Join-Path $root 'CHANGELOG.md'

$configPlaceholder = '"pubkey": "PLACEHOLDER-NOT-A-KEY[^"]*"'
$signaturePlaceholder = 'pub const RELEASE_PUBLIC_KEY: &str = PLACEHOLDER;'
$changelogSentence = ' Until MailSave''s release signing key exists, `mailsave update` refuses to install and says why.'

# Everything that could make this fail is checked before the key exists, so
# a failure never leaves a key behind that nothing knows about.
if (Test-Path $key) {
    Stop-Setup "$key already exists. This script never replaces a key. If that key is MailSave's, follow docs/developing.md, `"The updater key`", from step 3 by hand."
}
$configText = Read-Text $config
$signatureText = Read-Text $signature
if ($configText -notmatch $configPlaceholder) {
    Stop-Setup 'src-tauri/tauri.conf.json already holds a public key. MailSave has its key; nothing to do.'
}
if (-not $signatureText.Contains("`n$signaturePlaceholder")) {
    Stop-Setup 'crates/mailsave-update/src/signature.rs already holds a public key. MailSave has its key; nothing to do.'
}
if (& git status --porcelain) {
    Stop-Setup "There are uncommitted changes. Commit or stash them first, so the key's commit holds only the key."
}
& npx --no-install tauri --version | Out-Null
if ($LASTEXITCODE -ne 0) { Stop-Setup "Tauri's command line is not installed here. Run ``npm ci`` first." }
& gh secret list --repo $repository | Out-Null
if ($LASTEXITCODE -ne 0) {
    Stop-Setup "The GitHub CLI cannot reach the secrets of $repository. Run ``gh auth login`` as someone who may change them."
}

# 1. The key pair. A folder under the user's profile is readable by that
# user (and administrators) only, which is Windows' own default.
New-Item -ItemType Directory -Force -Path $keyDir | Out-Null
& npx --no-install tauri signer generate --ci -w $key | Out-Null
if ($LASTEXITCODE -ne 0 -or -not (Test-Path $key) -or -not (Test-Path "$key.pub")) {
    Stop-Setup "Tauri did not make the key. Nothing in the repository was changed."
}

# 2. The public half, in the two forms the two programs want: the desktop
# updater takes the whole file (one line of base64), `mailsave update` the
# plain minisign line inside it, which starts RW.
$appKey = (Read-Text "$key.pub") -replace '\s', ''
$cliKey = Get-MinisignLine $appKey
if ($cliKey -notmatch '^RW[A-Za-z0-9+/=]+$') {
    Stop-Setup "The public key Tauri wrote does not look like a minisign key. Nothing in the repository was changed; the key files are in $keyDir."
}

# The key is base64, so it holds no `$` that a replacement would read as a group.
Write-Text $config ($configText -replace $configPlaceholder, "`"pubkey`": `"$appKey`"")
Write-Text $signature $signatureText.Replace("`n$signaturePlaceholder", "`npub const RELEASE_PUBLIC_KEY: &str = `"$cliKey`";")
# The release notes must not say the key is missing once it is not.
Write-Text $changelog (Read-Text $changelog).Replace($changelogSentence, '')

# 3. The same check the Release workflow makes before it cuts anything,
# read back from the files.
$seenCli = ''
if ((Read-Text $signature) -match '(?m)^pub const RELEASE_PUBLIC_KEY: &str = "(RW[A-Za-z0-9+/=]*)";\r?$') { $seenCli = $Matches[1] }
$seenApp = ''
if ((Read-Text $config) -match '"pubkey": "([^"]*)"') { $seenApp = Get-MinisignLine $Matches[1] }
if (-not $seenCli -or $seenCli -ne $seenApp) {
    & git checkout -- $config $signature $changelog
    Stop-Setup "The public key did not land in both files, so they were put back as they were. The key files are in $keyDir; no secret was set."
}

# 4. The private half, to the Release workflow only. Windows itself hands
# `gh` the key file as its input, so it arrives byte for byte. That matters:
# Tauri refuses a key with anything added to it. PowerShell's pipe adds a
# line break, .NET's own input stream can put a byte order mark in front
# (CI caught exactly that), the web form drops a line break, and secrets
# never go in arguments.
$set = Start-Process -FilePath (Get-Command gh).Source `
    -ArgumentList 'secret', 'set', 'TAURI_SIGNING_PRIVATE_KEY', '--repo', $repository `
    -RedirectStandardInput $key -NoNewWindow -PassThru
# Reading the handle now is what lets Windows PowerShell report the exit code later.
$null = $set.Handle
$set.WaitForExit()
if ($set.ExitCode -ne 0) {
    & git checkout -- $config $signature $changelog
    Stop-Setup "GitHub did not accept the secret, so the files were put back as they were. The key is in $key; keep it, and set the secret by hand as docs/developing.md says, or delete it and run this again."
}

# 5. The commit.
& git add -- $config $signature $changelog
& git commit -q -m "Set MailSave's release signing key (public half)"
if ($LASTEXITCODE -ne 0) { Stop-Setup 'The secret is set, but the commit failed. Commit the three changed files by hand.' }

Write-Host @"

MailSave's release key is set: $seenCli

Back this file up now, somewhere that is not this computer and not the
repository, such as a password manager. Without it no installed copy can
ever be updated again:

  $key

The public half is committed. Next: push it, wait for CI to pass on main,
then open Actions, Release, Run workflow.

"@

$branch = (& git rev-parse --abbrev-ref HEAD)
if ([Environment]::UserInteractive -and -not [Console]::IsInputRedirected) {
    $answer = Read-Host "Push this commit to origin/$branch now? [y/N]"
    if ($answer -match '^(y|yes)$') {
        & git push origin "HEAD:$branch"
    } else {
        Write-Host "Not pushed. When you are ready: git push origin $branch"
    }
}
