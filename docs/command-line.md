# Using the command line

`mailsave` is MailSave without the window. It is built on the same engine as the desktop app.

This page covers what works today: saving accounts, testing their connection and looking at their folders. All of it only reads from the mail server. Backup, restore and migration are not built yet; [STATUS.md](STATUS.md) says where things stand.

The examples below were run against a throwaway test server on the same computer, with a made-up user. Your host, port and names will differ.

## The short version

```sh
mailsave accounts add --name "Work" --host imap.example.com --username ada@example.com
```

```sh
mailsave accounts test "Work"
```

```sh
mailsave folders "Work" --inventory
```

## Passwords

MailSave never takes a password as an option or from an environment variable, because both end up in places other people and programs can read (your shell history, the process list). There are two ways to give one:

- **At the keyboard.** `mailsave accounts add` asks for it and does not show what you type.
- **On standard input.** Add `--password-stdin` and the first line of standard input is the password. This is for scripts and password managers:

  ```sh
  pass show mail/work | mailsave accounts add --name "Work" --host imap.example.com --username ada@example.com --password-stdin
  ```

The password is kept in your operating system's credential store: Windows Credential Manager, the macOS Keychain, or the Secret Service on Linux (GNOME Keyring, KWallet). It is never written to MailSave's own files.

If there is no credential store, or it is locked, MailSave saves the account without the password, tells you why, and asks for the password each time it connects. You can choose that yourself with `--do-not-save-password`. On a machine with nobody at the keyboard, give the password with `--password-stdin` each time:

```sh
pass show mail/work | mailsave accounts test "Work" --password-stdin
```

## Adding an account

```text
$ mailsave accounts add --name "Alice" --host 127.0.0.1 --port 11143 --username alice --security plaintext --accept-plaintext-risk --do-not-save-password
Added "Alice" (127.0.0.1:11143) [PLAINTEXT: not encrypted].
Warning: This connection is not encrypted. Your password and all of your mail cross the network in a form that anyone on the path can read. Use it only for a server with no working encryption, and change the account's password afterwards.
```

That example uses the Plaintext profile because the test server has no encryption. For a normal provider you need none of the security options:

| Option | Meaning | If you leave it out |
|---|---|---|
| `--name` | What the account is called in lists | Required |
| `--host` | The mail server | Required |
| `--username` | What you sign in as | Required |
| `--port` | The port | 993 for implicit TLS, 143 for STARTTLS and Plaintext |
| `--email` | An address shown next to the account; only a label | None |
| `--security` | `strict`, `legacy-tls` or `plaintext` | `strict` |
| `--connection` | `implicit-tls` or `starttls` | `implicit-tls` |
| `--auth` | `password` or `microsoft` | `password` |

`--auth microsoft` saves a Microsoft 365 account, but this version cannot sign in with Microsoft yet. The connection test says so when it reaches the sign-in step.

## Security profiles

Every account has a security profile, and `mailsave accounts list` shows it as a badge.

| Profile | What it allows | How to choose it |
|---|---|---|
| Strict | TLS 1.2 or 1.3 and a certificate your computer trusts | The default |
| Pinned certificate | The one certificate you looked at and accepted | `mailsave accounts pin` |
| Legacy TLS | Also TLS 1.0 and 1.1 and obsolete ciphers. Weak | `--security legacy-tls --accept-legacy-tls-risk` |
| Plaintext | No encryption at all. Weak | `--security plaintext --accept-plaintext-risk` |

MailSave never changes the profile by itself. When a connection fails because of the TLS version, the ciphers or the certificate, it tells you which profile would work and stops. The choice is yours.

The two weak profiles need their second option, the one that starts with `--accept`, so that nobody chooses them by accident. Without it, MailSave says what would be exposed and changes nothing:

```text
$ mailsave accounts edit "Old box" --security plaintext
The Plaintext security profile was not chosen, because it needs your agreement first. This connection is not encrypted. Your password and all of your mail cross the network in a form that anyone on the path can read. Use it only for a server with no working encryption, and change the account's password afterwards. To choose it anyway, add --accept-plaintext-risk. Nothing was changed.
```

To change the profile of an account you already have:

```sh
mailsave accounts edit "Old box" --security legacy-tls --accept-legacy-tls-risk
```

`accounts edit` also takes `--name`, `--host`, `--port`, `--username` and `--connection`. What you leave out stays as it is. The port does not follow the connection type by itself, so give `--port` when it changes. Choosing `strict` forgets a pinned certificate.

## Testing a connection

The test walks through the connection one step at a time and tells you which step failed. It only reads.

```text
$ echo "$PASSWORD" | mailsave accounts test Alice --password-stdin
Testing "Alice" (127.0.0.1:11143, security profile: Plaintext)
Warning: This connection is not encrypted. Your password and all of your mail cross the network in a form that anyone on the path can read. Use it only for a server with no working encryption, and change the account's password afterwards.
  ok    finding the server: an address was given, so there was nothing to look up
  ok    connecting: connected to 127.0.0.1:11143
  ok    securing the connection: no encryption, as the Plaintext profile says
  ok    reading the server's greeting: Dovecot (Ubuntu) ready.
  ok    reading the server's capabilities: 38 advertised
  ok    signing in: signed in with CRAM-MD5
  ok    listing folders: 6 folders
Security: none. This connection is not encrypted.
Server capabilities: IMAP4REV1, UIDPLUS, NAMESPACE, SPECIAL-USE, LITERAL+, ID, MOVE, CONDSTORE, QRESYNC, ENABLE, IDLE
Sign-in methods offered: CRAM-MD5, LOGIN, PLAIN
Commands sent: AUTHENTICATE, NAMESPACE, LIST, LOGOUT (all read-only)
The connection test passed.
```

The last lines are worth a look: the report names the security the connection really used and every command that was sent to the server, so you can see that nothing was changed.

When a step fails, the steps after it are marked as not reached and the message says what to do:

```text
$ mailsave accounts test Alice < /dev/null
  ...
  ok    reading the server's capabilities
  FAIL  signing in
  -     listing folders (not reached)
Security: none. This connection is not encrypted.
The connection test failed.
Stopped while signing in: no password for "Alice" is saved in the system credential store; enter it again.
What you can do: Enter the password for this account, then try again.
Run the command in a terminal to be asked for the password, or pass it on standard input with --password-stdin.
```

The outcome of the last test is remembered and shown by `mailsave accounts list`.

## A certificate MailSave does not trust

Self-managed servers often have a certificate that is self-signed, expired, made for another name or issued by a private authority. The connection test then stops at "securing the connection" and shows the certificate. If you recognise it, you can pin it: MailSave will accept exactly that certificate for that account and nothing else.

```sh
mailsave accounts pin "Home server"
```

This shows the certificate's subject, issuer, dates and SHA-256 fingerprint and the reason it failed, then asks whether to accept it. Compare the fingerprint with one you got from the server's administrator, not from the same connection.

In a script there is nobody to ask, so you have to say which certificate you expect. Pinning is refused if the server presents a different one:

```sh
mailsave accounts pin "Home server" --yes --fingerprint AB:CD:...
```

If the server later presents another certificate, the connection stops again and tells you. That can be a routine renewal or someone intercepting the connection; only you can find out which. Run `mailsave accounts pin` again to look at the new certificate and accept it.

## An old server

If the test says the server only offers an old TLS version, you can ask MailSave what the server supports before deciding anything:

```sh
mailsave accounts diagnose "Old box"
```

This makes one connection with the Legacy TLS settings, reports the TLS version, the cipher and the certificate, and ends. It sends no password and does not change the account. It never runs unless you type it.

A server that is too old even for Legacy TLS (SSLv3 only) needs a local `stunnel` bridge and the Plaintext profile to `localhost`.

## Folders and how much mail there is

```text
$ echo "$PASSWORD" | mailsave folders Alice --inventory --password-stdin
Folders of "Alice" (127.0.0.1:11143, security profile: Plaintext)
Warning: This connection is not encrypted. Your password and all of your mail cross the network in a form that anyone on the path can read. Use it only for a server with no working encryption, and change the account's password afterwards.
Security: none. This connection is not encrypted.
  Junk  [junk]      0 messages, 0 bytes, UIDVALIDITY 1797711861
  Trash  [trash]    0 messages, 0 bytes, UIDVALIDITY 1797711860
  Sent  [sent]      0 messages, 0 bytes, UIDVALIDITY 1797711859
  Drafts  [drafts]  0 messages, 0 bytes, UIDVALIDITY 1797711858
  CLI-A01-Alice     2 messages, 372 bytes, UIDVALIDITY 1797711856
  INBOX             0 messages, 0 bytes, UIDVALIDITY 1797711857
6 folders counted: 2 messages, 372 bytes.
Commands sent: AUTHENTICATE, NAMESPACE, LIST, EXAMINE x6, UID FETCH x2, LOGOUT (all read-only)
```

Without `--inventory` you get the list only, which is quick. With it, MailSave opens every folder read-only and counts its messages and the size the server announces for them. Nothing is downloaded and nothing is marked as read.

- A word in square brackets is the folder's role (sent, drafts, trash, junk, archive). "guessed from the name" means the server did not say and MailSave is suggesting.
- A folder that only holds other folders cannot be opened and is not counted.
- If one folder cannot be counted, the others still are. The line for that folder says why, the command ends with exit code 1, and the totals say how many folders are missing.
- Ctrl-C stops after the folder being counted. Ctrl-C again stops at once, which is safe because nothing is ever written to the server.

## The other account commands

```sh
mailsave accounts list
```

```text
Alice  [PLAINTEXT: not encrypted]
  alice at 127.0.0.1:11143, no encryption, password asked for each time
  Last test: passed, 2026-12-19T20:29:16Z
  ID: cd96294c-9696-4de3-a506-01ee863f6a35
```

```sh
mailsave accounts remove "Alice"
```

Removing an account deletes its saved password too. It does not touch any mail on the server.

Wherever a command takes an account, you can give its name (upper and lower case do not matter) or its ID. If two accounts have the same name, use the ID.

## For scripts

Add `--json` to any command for one JSON object on standard output and nothing else. Problems are in the object's `error` field as well as on standard error.

```sh
pass show mail/work | mailsave --json accounts test "Work" --password-stdin
```

```json
{
  "command": "accounts test",
  "status": "ok",
  "report": {
    "account": { "id": "cd96294c-...", "name": "Alice", "server": "127.0.0.1:11143", "securityProfile": "plaintext", "securityProfileName": "Plaintext", "weakSecurity": true, "exposure": "This connection is not encrypted. ..." },
    "testedAt": "2026-12-19T20:29:16Z",
    "succeeded": true,
    "phases": [
      { "phase": "dns", "description": "finding the server", "outcome": "passed", "detail": "an address was given, so there was nothing to look up" },
      { "phase": "authentication", "description": "signing in", "outcome": "passed", "detail": "signed in with CRAM-MD5" }
    ],
    "failure": null,
    "security": { "profile": "plaintext", "transport": "plaintext", "encrypted": false, "tlsVersion": null, "cipherSuite": null, "tlsLibrary": null, "certificate": null },
    "address": "127.0.0.1:11143",
    "signIn": "CRAM-MD5",
    "signInMethods": ["CRAM-MD5", "LOGIN", "PLAIN"],
    "capabilities": ["IMAP4REV1", "UIDPLUS", "NAMESPACE", "SPECIAL-USE"],
    "folderCount": 6,
    "quirks": [],
    "commands": { "readOnly": true, "violations": [], "sent": [ { "command": "LIST", "count": 1 } ] }
  }
}
```

(The object is printed on one line; it is laid out here, and shortened, to be readable. `phases` always has all seven steps.)

When a test fails, `report.failure` says where and why:

| Field | Meaning |
|---|---|
| `phase` | `dns`, `tcp`, `tls`, `greeting`, `capabilities`, `authentication` or `folder_listing` |
| `code` | A fixed word for the cause, such as `connection_refused`, `certificate_rejected`, `tls_version_too_old`, `authentication_failed` |
| `message`, `remedy` | What happened and what you can do, as sentences |
| `suggestion.code` | The profile that would work, if the failure is about security: `legacy_tls`, `pin_certificate`, `review_changed_certificate`, `plaintext` or `local_tls_bridge` |
| `certificate` | The server's certificate, when the failure is about it |

`mailsave --json folders <account> --inventory` puts the same `account`, `security` and `commands` in its `report`, plus `folders` (each with `displayName`, `wireNameHex`, `delimiter`, `attributes`, `selectable`, `role`, `roleSource` and, with `--inventory`, an `inventory` of `messages`, `announcedBytes`, `uidValidity` and `state`), `totals` and `complete`.

Exit codes are the same for every command:

| Code | Meaning |
|---|---|
| 0 | It worked |
| 1 | It finished, with warnings worth reading (for example a folder that could not be counted) |
| 2 | It failed |
| 3 | It needs you: a password to enter, a certificate to look at, a security profile to choose |

## Where MailSave keeps its data

Accounts and settings are in one folder. It is the folder the desktop app is meant to share; today the desktop app's account screens are not connected yet, so only this program uses it.

| System | Folder |
|---|---|
| Windows | `%LOCALAPPDATA%\MailSave` |
| macOS | `~/Library/Application Support/MailSave` |
| Linux | `$XDG_DATA_HOME/MailSave`, usually `~/.local/share/MailSave` |

`--data-dir <folder>` uses another folder for one command, and the `MAILSAVE_DATA_DIR` environment variable does the same for everything started from that shell. The option wins when both are given. No password is ever in that folder.

## Keeping it current

```sh
mailsave update
```

`mailsave update --check` only says whether a newer release exists.
