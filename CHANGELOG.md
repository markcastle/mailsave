# Changelog

Everything a person using MailSave would notice, newest first. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the version numbers follow [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

Each line goes under **Unreleased** in the same commit as the change it describes, written for the person using MailSave. These lines become the release notes word for word, and the heading they sit under decides the next version number: anything under **Added** or **Removed** makes a minor release, anything else a patch. See [docs/developing.md](docs/developing.md).

## [Unreleased]

### Added

- **The MailSave desktop app opens.** It has a Dashboard, Accounts, Archives, Jobs and Settings. Backing up, restoring and migrating are not built yet, and the app says so instead of pretending. Settings has light, dark and system themes.
- **The desktop app keeps itself current.** It checks for a newer release shortly after it starts and then every hour, tells you in one line when there is one, and installs only what carries MailSave's signature. Installing automatically is off unless you turn it on, and you can turn checking off altogether.
- **`mailsave update` keeps the command line current.** It asks GitHub for the newest release only when you run it, downloads the build for your computer, and installs it only if the download matches the release's checksums and carries MailSave's signature. Anything else is thrown away and nothing changes. `mailsave update --check` only says whether something newer exists. Until MailSave's release signing key exists, `mailsave update` refuses to install and says why.
- **Every command can answer in JSON, with fixed exit codes.** Add `--json` for one JSON object instead of sentences. The exit code is always 0 when it worked, 1 when it finished with warnings, 2 when it failed and 3 when it needs you to do something.
- **One-line install on Windows, macOS and Linux.** `install.ps1` and `install.sh` download the desktop app from the latest release, check it against the release's checksums, close a running copy, install it for you alone without an administrator prompt and start it. Running the same line again updates. On Linux it installs the AppImage; a `.deb` is on the release page too. Add `--cli` (or `MAILSAVE_INSTALL=cli` in PowerShell) to install the `mailsave` command line instead.
