# Installs or updates MailSave on Windows from the latest GitHub Release.
#
#   irm https://raw.githubusercontent.com/markcastle/mailsave/main/install.ps1 | iex
#
# By default it installs the desktop app: it downloads the installer, checks
# it against the release's SHA256SUMS, closes a running copy, installs it
# quietly for you alone (no administrator prompt) and starts it.
#
# To install the `mailsave` command line instead, into your own Programs
# folder and onto your PATH:
#
#   $env:MAILSAVE_INSTALL = 'cli'; irm https://raw.githubusercontent.com/markcastle/mailsave/main/install.ps1 | iex
#
# Nothing is installed if a download does not match the checksum. Running it
# again updates to the newest version. Set GITHUB_TOKEN to a token that can
# read the repository if it is ever private.
#
# Settings (all optional):
#   MAILSAVE_INSTALL=cli        install the command line instead of the app
#   MAILSAVE_INSTALL_DIR=<dir>  where the command line goes

$ErrorActionPreference = 'Stop'
$repo = 'markcastle/mailsave'
# Only the tests point this somewhere else.
$api = if ($env:MAILSAVE_API) { $env:MAILSAVE_API } else { 'https://api.github.com' }
$app = 'MailSave'
$what = if ($env:MAILSAVE_INSTALL) { $env:MAILSAVE_INSTALL.ToLower() } else { 'app' }
if ($what -ne 'app' -and $what -ne 'cli') { throw "MAILSAVE_INSTALL must be app or cli, not $what." }
# Release files carry no version in their names, and are matched by how they
# end (the build tools have been known to change the start).
$ending = if ($what -eq 'cli') { 'mailsave-windows-x64.exe' } else { '-windows-x64-setup.exe' }

$headers = @{ 'User-Agent' = 'mailsave-install' }
if ($env:GITHUB_TOKEN) { $headers['Authorization'] = "Bearer $env:GITHUB_TOKEN" }

Write-Host "Looking up the latest $app release..."
try {
    $release = Invoke-RestMethod "$api/repos/$repo/releases/latest" -Headers $headers
} catch {
    throw "Could not read the latest release of $repo. Check your internet connection and try again. ($($_.Exception.Message))"
}

$asset = $release.assets | Where-Object { $_.name.EndsWith($ending) } | Select-Object -First 1
$sums = $release.assets | Where-Object { $_.name -eq 'SHA256SUMS' } | Select-Object -First 1
if (-not $asset -or -not $sums) { throw "Release $($release.tag_name) has no $app build for Windows (a file ending $ending), or no SHA256SUMS." }

# Files are fetched through the API address, which works whether or not the
# repository is private.
$download = $headers.Clone(); $download['Accept'] = 'application/octet-stream'
$tmp = Join-Path $env:TEMP "mailsave-$($release.tag_name)-$PID-$($asset.name)"
$tmpSums = "$tmp.sums"
Write-Host "Downloading $($asset.name) $($release.tag_name) ($([math]::Round($asset.size / 1MB, 1)) MB)..."
Invoke-WebRequest $asset.url -OutFile $tmp -Headers $download -UseBasicParsing
Invoke-WebRequest $sums.url -OutFile $tmpSums -Headers $download -UseBasicParsing

# Never install a download that does not match the release's checksum.
$line = Get-Content $tmpSums | Where-Object { $_ -match "\s\*?$([regex]::Escape($asset.name))$" } | Select-Object -First 1
$expected = if ($line) { ($line -split '\s+')[0].ToLower() } else { '' }
$actual = (Get-FileHash $tmp -Algorithm SHA256).Hash.ToLower()
Remove-Item $tmpSums -ErrorAction SilentlyContinue
if (-not $expected -or $expected -ne $actual) {
    Remove-Item $tmp -ErrorAction SilentlyContinue
    throw "The download did not match the release's checksum, so nothing was installed. Try again."
}
# The file came from the internet; without this Windows asks before running it.
Unblock-File $tmp

function Install-Cli {
    $installDir = if ($env:MAILSAVE_INSTALL_DIR) { $env:MAILSAVE_INSTALL_DIR } else { Join-Path $env:LOCALAPPDATA 'Programs\MailSave CLI' }
    New-Item -ItemType Directory -Force -Path $installDir | Out-Null
    $exe = Join-Path $installDir 'mailsave.exe'
    try {
        Move-Item -Force $tmp $exe
    } catch {
        Remove-Item $tmp -ErrorAction SilentlyContinue
        throw "Could not replace $exe. If mailsave is running, let it finish and run this again. ($($_.Exception.Message))"
    }
    # Put the folder on this user's PATH, once, and on this window's PATH too
    # so it works straight away.
    $userPath = [Environment]::GetEnvironmentVariable('Path', 'User')
    if (-not $userPath) { $userPath = '' }
    if (($userPath -split ';') -notcontains $installDir) {
        [Environment]::SetEnvironmentVariable('Path', ($userPath.TrimEnd(';') + ';' + $installDir).TrimStart(';'), 'User')
        Write-Host "Added $installDir to your PATH. New terminal windows will find mailsave."
    }
    if (($env:Path -split ';') -notcontains $installDir) { $env:Path = "$env:Path;$installDir" }
    Write-Host "The mailsave command line $($release.tag_name) is installed. Try it:  mailsave --help"
}

function Install-App {
    # A running copy would hold the files the installer wants to replace.
    Get-Process -Name 'MailSave', 'mailsave-app' -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue

    Write-Host 'Installing...'
    $proc = Start-Process -FilePath $tmp -ArgumentList '/S' -Wait -PassThru
    Remove-Item $tmp -ErrorAction SilentlyContinue
    if ($proc.ExitCode -ne 0) { throw "The installer stopped with code $($proc.ExitCode). Nothing else was changed." }

    # The per-user install lands under Local AppData; start what it put there.
    $installDir = Join-Path $env:LOCALAPPDATA $app
    $exe = Get-ChildItem -Path $installDir -Filter '*.exe' -ErrorAction SilentlyContinue |
        Where-Object { $_.Name -notlike 'uninstall*' } | Select-Object -First 1
    if ($exe) {
        Start-Process -FilePath $exe.FullName
        Write-Host "$app $($release.tag_name) is installed and running."
    } else {
        Write-Host "$app $($release.tag_name) is installed. Start it from the Start menu."
    }
}

if ($what -eq 'cli') { Install-Cli } else { Install-App }
